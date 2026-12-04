//! Read and search across linked workspaces (WI-146, design-v9 section 9).
//!
//! # Runner requests
//!
//! `RunnerRequest::ReadLinkedThread` reads one session of a linked workspace. The runner of the
//! asking session sends it for a thread that is not in its own readable set. The checks run in
//! this order:
//!
//! 1. The asking session, the target session and both workspaces exist. Neither workspace is
//!    archived, and the target session is not archived.
//! 2. A link joins the two workspaces. A session of the own workspace needs no link, and an
//!    archived one can be read (WI-151).
//! 3. The user (the same user as for a message: the user of the last prompt of the asking
//!    session, else its owner) has the `View` right in the workspace of the target.
//! 4. The rate limit: at most 30 reads and searches in one minute for one asking session.
//!
//! `RunnerRequest::SearchThreads` is the search mode of `read_thread`. It searches the own
//! workspace and the linked workspaces (or one workspace, or one thread). A workspace where the
//! user has no `View` right is skipped, and a note says so. The server sends one request to the
//! runner of each workspace in scope, all at the same time, and waits 5 seconds for each. A
//! workspace that is too slow, too old or broken gives a note, and the hits of the other
//! workspaces stay.
//!
//! The server names the session files, from its database. The model gives no path. The runner
//! of the workspace that has the files reads them (no pi process starts), and it refuses a
//! file outside its session directory.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use perry_protocol::runner::{SearchFile, SearchNote, ThreadFileHit, ThreadRef, ThreadSearchHit};
use perry_protocol::workspace_links::LinkedWorkspace;
use perry_protocol::{SessionId, WorkspaceId};
use serde_json::{Value, json};

use super::error::{ApiErr, ApiResult};
use super::mapping;
use super::runner::RunnerError;
use super::state::AppState;
use super::workspace_links::{
    acting_user, matches_filter, private_owner, sender_of, user_label,
};
use crate::db::{self, Action};

/// The reads and searches that one session can make in one window.
pub const MAX_CALLS: usize = 30;
/// The window of the rate limit.
pub const WINDOW: Duration = Duration::from_secs(60);
/// The time that the server waits for the runner of one workspace.
pub const WORKSPACE_TIMEOUT: Duration = Duration::from_secs(5);
/// The default and the largest number of hits.
const DEFAULT_HITS: u32 = 20;
const MAX_HITS: u32 = 50;
/// The most sessions that one workspace search covers (the newest ones).
pub const MAX_FILES: usize = 300;
/// The most characters of a query.
const QUERY_MAX_CHARS: usize = 500;

/// The state of the reads and searches across workspaces: the rate limit, and the time limit
/// for a workspace (a test can make it short).
pub struct LinkedReadState {
    calls: Mutex<HashMap<String, VecDeque<Instant>>>,
    timeout: Mutex<Duration>,
}

impl Default for LinkedReadState {
    fn default() -> Self {
        Self {
            calls: Mutex::default(),
            timeout: Mutex::new(WORKSPACE_TIMEOUT),
        }
    }
}

impl LinkedReadState {
    /// Count one call of a session. `false` means that the session made [`MAX_CALLS`] calls in
    /// the last [`WINDOW`]: the call does not count and must be refused.
    pub fn admit(&self, session_id: &str) -> bool {
        self.admit_at(session_id, Instant::now())
    }

    fn admit_at(&self, session_id: &str, now: Instant) -> bool {
        let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = |t: &Instant| now.saturating_duration_since(*t) < WINDOW;
        // Forget the sessions that made no call in the window.
        if calls.len() > 256 {
            calls.retain(|_, queue| queue.back().is_some_and(fresh));
        }
        let queue = calls.entry(session_id.to_owned()).or_default();
        while queue.front().is_some_and(|t| !fresh(t)) {
            queue.pop_front();
        }
        if queue.len() >= MAX_CALLS {
            return false;
        }
        queue.push_back(now);
        true
    }

    /// Set the time that the server waits for the runner of one workspace.
    pub fn set_timeout(&self, timeout: Duration) {
        *self.timeout.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
    }

    fn timeout(&self) -> Duration {
        *self.timeout.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn rate_limited() -> ApiErr {
    ApiErr::new(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        format!(
            "this session read or searched across workspaces too often (the limit is {MAX_CALLS} in one minute)"
        ),
    )
}

fn workspace_ref(workspace: &db::Workspace) -> ApiResult<LinkedWorkspace> {
    Ok(LinkedWorkspace {
        id: mapping::id(&workspace.id)?,
        name: workspace.name.clone(),
        slug: workspace.slug.clone(),
    })
}

/// What a call to the runner of one workspace gave.
enum Reached<T> {
    Done(T),
    /// The runner or the server cannot do it: a note for the model.
    Note(&'static str, String),
    /// The runner refused the request itself (`invalid_input`).
    Invalid(String),
    /// The runner has no such file (`not_found`).
    Missing,
}

/// Call the runner of a workspace with the time limit, and sort the failures.
async fn reach<T>(
    st: &AppState,
    workspace: &db::Workspace,
    call: impl std::future::Future<Output = Result<T, RunnerError>>,
) -> Reached<T> {
    let name = &workspace.name;
    match tokio::time::timeout(st.linked_read.timeout(), call).await {
        Err(_) => Reached::Note(
            "timeout",
            format!("the runner of workspace \"{name}\" did not answer in time"),
        ),
        Ok(Ok(value)) => Reached::Done(value),
        Ok(Err(RunnerError::Rejected { code, message })) => match code.as_str() {
            "unsupported" => Reached::Note(
                "unsupported",
                format!(
                    "the runner of workspace \"{name}\" is too old for this request; that workspace must update"
                ),
            ),
            "invalid_input" => Reached::Invalid(message),
            "not_found" => Reached::Missing,
            _ => Reached::Note(
                "failed",
                format!("the runner of workspace \"{name}\" refused the request: {message}"),
            ),
        },
        Ok(Err(RunnerError::Timeout)) => Reached::Note(
            "timeout",
            format!("the runner of workspace \"{name}\" did not answer in time"),
        ),
        Ok(Err(err)) => Reached::Note(
            "failed",
            format!("the runner of workspace \"{name}\" is not available: {err}"),
        ),
    }
}

fn note_error(code: &'static str, message: String) -> ApiErr {
    match code {
        // The runner of the asking session maps this code to HTTP 501.
        "unsupported" => ApiErr::new(StatusCode::NOT_IMPLEMENTED, "unsupported", message),
        _ => ApiErr::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message),
    }
}

// ---- read ----

/// The parameters of a page.
#[derive(Debug, Clone, Copy, Default)]
pub struct PageQuery {
    pub before: Option<usize>,
    pub limit: Option<usize>,
    pub max_chars_per_item: Option<usize>,
}

/// The right of the user to view a workspace, as an error.
async fn require_view(st: &AppState, user: &db::User, workspace: &db::Workspace) -> ApiResult<()> {
    if st
        .db
        .can(&user.id, Action::View, Some(&workspace.id))
        .await?
    {
        Ok(())
    } else {
        Err(ApiErr::forbidden(format!(
            "user {} cannot view workspace {}",
            user_label(user),
            workspace.name
        )))
    }
}

/// The two workspaces of a call, checked: not archived, and joined by a link.
async fn linked_pair(st: &AppState, own: &db::Workspace, other: &db::Workspace) -> ApiResult<()> {
    if own.archived_at.is_some() || other.archived_at.is_some() {
        return Err(ApiErr::conflict("a workspace is archived"));
    }
    if st
        .db
        .find_workspace_link(&own.id, &other.id)
        .await?
        .is_none()
    {
        return Err(ApiErr::forbidden(
            "this session cannot read that thread; its workspace is not linked to this workspace",
        ));
    }
    Ok(())
}

/// `RunnerRequest::ReadLinkedThread`. Returns the page, with `thread` and its workspace.
pub(crate) async fn read_linked_thread(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
    thread_id: SessionId,
    query: PageQuery,
) -> ApiResult<Value> {
    // 1. The sessions and the workspaces.
    let sender = sender_of(st, runner_workspace, session_id).await?;
    let target = st
        .db
        .get_session(&thread_id.to_string())
        .await?
        .ok_or_else(|| ApiErr::not_found("thread"))?;
    // A private thread is "not found" for every session but a private session of the same
    // owner (design v10 section 2.2). The check comes first, so a caller learns nothing.
    if !target.open_to_session(&sender) {
        return Err(ApiErr::not_found("thread"));
    }
    let own = st
        .db
        .get_workspace(&sender.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    // A session of the own workspace needs no link, and an archived one is readable (WI-151).
    let same = target.workspace_id == sender.workspace_id;
    let other = if same {
        own.clone()
    } else {
        st.db
            .get_workspace(&target.workspace_id)
            .await?
            .ok_or_else(|| ApiErr::not_found("target workspace"))?
    };
    // 2. The link.
    if !same {
        linked_pair(st, &own, &other).await?;
        if target.archived_at.is_some() {
            return Err(ApiErr::conflict(
                "that thread is archived; the archived threads of a linked workspace cannot be read",
            ));
        }
    }
    // 3. The user.
    let user = acting_user(st, &sender).await?;
    require_view(st, &user, &other).await?;
    // 4. The rate limit.
    if !st.linked_read.admit(&sender.id) {
        return Err(rate_limited());
    }
    let status = if matches!(
        target.status,
        db::SessionStatus::Running | db::SessionStatus::WaitingUi
    ) {
        "running"
    } else {
        "idle"
    };
    let mut page = match &target.pi_session_file {
        None => no_transcript(status),
        Some(file) => {
            let reached = reach(
                st,
                &other,
                st.runner.read_thread_file(
                    mapping::id(&other.id)?,
                    file.clone(),
                    status.to_owned(),
                    query.before,
                    query.limit,
                    query.max_chars_per_item,
                ),
            )
            .await;
            match reached {
                Reached::Done(page) => page,
                // The file is gone, or the runner refused it: the thread has no transcript.
                Reached::Missing | Reached::Invalid(_) => no_transcript(status),
                Reached::Note(code, message) => return Err(note_error(code, message)),
            }
        }
    };
    let relation = if same {
        "workspace"
    } else {
        "linked_workspace"
    };
    let mut thread =
        serde_json::to_value(super::links::info(&target, relation)).map_err(ApiErr::internal)?;
    thread["session_file"] = Value::Null;
    thread["workspace"] = json!(workspace_ref(&other)?);
    page["thread"] = thread;
    Ok(page)
}

fn no_transcript(status: &str) -> Value {
    json!({
        "status": status,
        "live": false,
        "total": 0,
        "items": [],
        "next_before": null,
        "no_transcript": true,
    })
}

// ---- search ----

/// One workspace in the scope of a search.
struct Scope {
    workspace: db::Workspace,
    own: bool,
    files: Vec<SearchFile>,
    /// The workspace has more sessions than [`MAX_FILES`].
    cut: bool,
}

/// A session that a search covers, as a file for the runner. A session without a session file
/// has no transcript and is left out.
fn file_of(row: &db::Session) -> Option<SearchFile> {
    Some(SearchFile {
        thread_id: mapping::id(&row.id).ok()?,
        title: row.title.clone(),
        file: row.pi_session_file.clone()?,
    })
}

/// The sessions of a linked workspace that a search covers: the sessions that are not archived
/// and have a session file, the newest first, at most [`MAX_FILES`]. The server asks for more
/// rows than that, because a session without a file is left out. `cut` is `true` when more
/// sessions can exist.
async fn workspace_files(
    st: &AppState,
    sender: &db::Session,
    workspace: &db::Workspace,
    skip: Option<&str>,
) -> ApiResult<(Vec<SearchFile>, bool)> {
    let limit = (MAX_FILES * 4) as i64;
    let rows = st
        .db
        .list_linked_sessions(&workspace.id, limit, private_owner(sender))
        .await?;
    let mut files: Vec<SearchFile> = rows
        .iter()
        .filter(|r| Some(r.session.id.as_str()) != skip)
        // A private session is searched only from a private session of the same owner.
        .filter(|r| r.session.open_to_session(sender))
        .filter_map(|r| file_of(&r.session))
        .collect();
    let cut = files.len() > MAX_FILES || rows.len() as i64 >= limit;
    files.truncate(MAX_FILES);
    Ok((files, cut))
}

/// The thread that a search names: an id, or `parent`. Returns the row and its workspace.
async fn named_thread(
    st: &AppState,
    sender: &db::Session,
    own: &db::Workspace,
    name: &str,
) -> ApiResult<(db::Session, db::Workspace)> {
    let id: String = if name == "parent" {
        super::links::readable_threads(st, sender)
            .await?
            .iter()
            .find(|t| t.relation == "parent")
            .map(|t| t.id.to_string())
            .ok_or_else(|| ApiErr::forbidden("this thread has no parent"))?
    } else {
        name.parse::<SessionId>()
            .map_err(|_| ApiErr::bad_request("thread must be an id or \"parent\""))?
            .to_string()
    };
    let row = st
        .db
        .get_session(&id)
        .await?
        .ok_or_else(|| ApiErr::not_found("thread"))?;
    // Search by thread and the file reads of a thread both come here. A private thread is
    // "not found" like a thread that does not exist (design v10 section 2.2).
    if !row.open_to_session(sender) {
        return Err(ApiErr::not_found("thread"));
    }
    if row.workspace_id == own.id {
        // The own workspace: any session, archived too (WI-151). The caller checks `View`.
        return Ok((row, own.clone()));
    }
    let other = st
        .db
        .get_workspace(&row.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("target workspace"))?;
    linked_pair(st, own, &other).await?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict(
            "that thread is archived; the archived threads of a linked workspace cannot be searched",
        ));
    }
    Ok((row, other))
}

/// The workspaces that a search covers. The own workspace comes first.
async fn scopes_of(
    st: &AppState,
    sender: &db::Session,
    own: &db::Workspace,
    workspace: Option<&str>,
    thread: Option<&str>,
) -> ApiResult<Vec<Scope>> {
    if let Some(name) = thread {
        let (row, ws) = named_thread(st, sender, own, name).await?;
        if let Some(filter) = workspace {
            let named = if filter.eq_ignore_ascii_case("own") {
                ws.id == own.id
            } else {
                matches_filter(&ws, filter)
            };
            if !named {
                return Err(ApiErr::bad_request(
                    "that thread is not in the workspace that you named",
                ));
            }
        }
        return Ok(vec![Scope {
            own: ws.id == own.id,
            files: file_of(&row).into_iter().collect(),
            cut: false,
            workspace: ws,
        }]);
    }
    let only_own = workspace.is_some_and(|f| f.eq_ignore_ascii_case("own"));
    let mut candidates: Vec<(db::Workspace, bool)> = Vec::new();
    if only_own || workspace.is_none_or(|f| matches_filter(own, f)) {
        candidates.push((own.clone(), true));
    }
    if !only_own && own.archived_at.is_none() {
        for link in st.db.list_workspace_links(&own.id).await? {
            let Some(other_id) = link.other(&own.id) else {
                continue;
            };
            let Some(other) = st.db.get_workspace(other_id).await? else {
                continue;
            };
            if other.archived_at.is_some() {
                continue;
            }
            if workspace.is_none_or(|f| matches_filter(&other, f)) {
                candidates.push((other, false));
            }
        }
    }
    if candidates.is_empty() {
        return Err(ApiErr::not_found(&format!(
            "workspace \"{}\"",
            workspace.unwrap_or_default()
        )));
    }
    let mut scopes = Vec::new();
    for (ws, is_own) in candidates {
        scopes.push(Scope {
            own: is_own,
            files: Vec::new(),
            cut: false,
            workspace: ws,
        });
    }
    Ok(scopes)
}

/// The result of one workspace of a search.
struct Outcome {
    hits: Vec<ThreadSearchHit>,
    note: Option<SearchNote>,
}

fn note(workspace: &LinkedWorkspace, code: &str, message: impl Into<String>) -> SearchNote {
    SearchNote {
        workspace: workspace.clone(),
        code: code.to_owned(),
        message: message.into(),
    }
}

/// Search one workspace: the right of the user, then the runner.
async fn search_scope(
    st: &AppState,
    user: &db::User,
    scope: Scope,
    query: &str,
    limit: u32,
) -> ApiResult<Result<Outcome, String>> {
    let workspace = workspace_ref(&scope.workspace)?;
    if require_view(st, user, &scope.workspace).await.is_err() {
        return Ok(Ok(Outcome {
            hits: Vec::new(),
            note: Some(note(
                &workspace,
                "forbidden",
                format!(
                    "user {} cannot view workspace {}; it was skipped",
                    user_label(user),
                    scope.workspace.name
                ),
            )),
        }));
    }
    if scope.files.is_empty() {
        return Ok(Ok(Outcome {
            hits: Vec::new(),
            note: None,
        }));
    }
    let reached = reach(
        st,
        &scope.workspace,
        st.runner.search_thread_files(
            mapping::id(&scope.workspace.id)?,
            query.to_owned(),
            scope.files,
            limit,
        ),
    )
    .await;
    Ok(match reached {
        Reached::Invalid(message) => Err(message),
        Reached::Missing => Ok(Outcome {
            hits: Vec::new(),
            note: Some(note(&workspace, "failed", "a session file is missing")),
        }),
        Reached::Note(code, message) => Ok(Outcome {
            hits: Vec::new(),
            note: Some(note(&workspace, code, message)),
        }),
        Reached::Done((hits, incomplete)) => {
            let mut notes = Vec::new();
            if incomplete {
                notes.push("the runner stopped before it had searched all sessions");
            }
            if scope.cut {
                notes.push("only the newest sessions were searched");
            }
            Ok(Outcome {
                hits: hits
                    .into_iter()
                    .map(|h: ThreadFileHit| ThreadSearchHit {
                        workspace: workspace.clone(),
                        thread: ThreadRef {
                            id: h.thread_id,
                            title: h.title,
                        },
                        position: h.position,
                        role: h.role,
                        timestamp: h.timestamp,
                        snippet: h.snippet,
                    })
                    .collect(),
                note: (!notes.is_empty()).then(|| {
                    note(
                        &workspace,
                        "incomplete",
                        format!(
                            "the answer for workspace \"{}\" is not complete: {}",
                            scope.workspace.name,
                            notes.join("; ")
                        ),
                    )
                }),
            })
        }
    })
}

/// `RunnerRequest::SearchThreads`. Returns the hits (newest first) and the notes.
pub(crate) async fn search_threads(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
    query: String,
    workspace: Option<String>,
    thread: Option<String>,
    limit: Option<u32>,
) -> ApiResult<(Vec<ThreadSearchHit>, Vec<SearchNote>)> {
    if query.trim().is_empty() {
        return Err(ApiErr::bad_request("query must not be empty"));
    }
    if query.chars().count() > QUERY_MAX_CHARS {
        return Err(ApiErr::bad_request(format!(
            "the query is longer than {QUERY_MAX_CHARS} characters"
        )));
    }
    // The same parser as the runner: a bad query fails also when no file is searched.
    perry_runner::thread_search::parse_query(&query).map_err(ApiErr::bad_request)?;
    let limit = limit.unwrap_or(DEFAULT_HITS).clamp(1, MAX_HITS);
    let sender = sender_of(st, runner_workspace, session_id).await?;
    let own = st
        .db
        .get_workspace(&sender.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    let user = acting_user(st, &sender).await?;
    let workspace = workspace.filter(|w| !w.trim().is_empty());
    let thread = thread.filter(|t| !t.trim().is_empty());
    let mut scopes = scopes_of(st, &sender, &own, workspace.as_deref(), thread.as_deref()).await?;
    if thread.is_some() {
        // A named thread is a read: without the right the call fails. A search over many
        // workspaces skips such a workspace and says so.
        for scope in &scopes {
            require_view(st, &user, &scope.workspace).await?;
        }
    }
    if !st.linked_read.admit(&sender.id) {
        return Err(rate_limited());
    }
    // The files of a workspace that the user may view. A workspace without the right is skipped
    // in `search_scope`, so the database is not asked for its sessions.
    if thread.is_none() {
        for scope in &mut scopes {
            if !st
                .db
                .can(&user.id, Action::View, Some(&scope.workspace.id))
                .await?
            {
                continue;
            }
            // The asking session is not in its own search: the model has its context.
            let skip = scope.own.then_some(sender.id.as_str());
            let (files, cut) = workspace_files(st, &sender, &scope.workspace, skip).await?;
            scope.files = files;
            scope.cut = cut;
        }
    }
    let outcomes = futures_util::future::join_all(
        scopes
            .into_iter()
            .map(|scope| search_scope(st, &user, scope, &query, limit)),
    )
    .await;
    let mut hits = Vec::new();
    let mut notes = Vec::new();
    for outcome in outcomes {
        match outcome? {
            Err(message) => return Err(ApiErr::bad_request(message)),
            Ok(outcome) => {
                hits.extend(outcome.hits);
                notes.extend(outcome.note);
            }
        }
    }
    hits.sort_by(|a, b| {
        b.timestamp
            .is_some()
            .cmp(&a.timestamp.is_some())
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(|| a.thread.id.to_string().cmp(&b.thread.id.to_string()))
            .then_with(|| b.position.cmp(&a.position))
    });
    hits.truncate(limit as usize);
    Ok((hits, notes))
}

// ---- files (WI-154) ----

/// The most characters of a query of a file search.
const FILE_QUERY_MAX_CHARS: usize = QUERY_MAX_CHARS;

/// The parameters of `RunnerRequest::ReadWorkspaceFiles`.
#[derive(Debug, Clone, Default)]
pub struct FilesQuery {
    pub thread: Option<String>,
    pub project: Option<String>,
    pub workspace: Option<String>,
    pub path: String,
    pub query: Option<String>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

/// The root that a call reads, and what to tell the model about it.
struct Root {
    workspace: db::Workspace,
    path: String,
    source: Value,
}

fn no_worktree(why: &str) -> ApiErr {
    ApiErr::conflict(format!(
        "no_worktree: {why}; read_thread with path needs a thread that has a worktree. Use project to read the main checkout"
    ))
}

/// The root of a thread: the worktree of the session, or of its parent for a delegate or a side
/// chat. The checks of a read of a thread run first (existence, link, archive, `View`).
async fn thread_root(
    st: &AppState,
    sender: &db::Session,
    own: &db::Workspace,
    user: &db::User,
    name: &str,
) -> ApiResult<Root> {
    let (row, workspace) = named_thread(st, sender, own, name).await?;
    require_view(st, user, &workspace).await?;
    // A delegate or a side chat has the worktree of its parent.
    let effective = match &row.parent_session_id {
        Some(parent) => st
            .db
            .get_session(parent)
            .await?
            .ok_or_else(|| no_worktree("the parent of this thread does not exist"))?,
        None => row.clone(),
    };
    let worktree_id = effective
        .worktree_id
        .as_deref()
        .ok_or_else(|| no_worktree("this thread has no worktree"))?;
    let worktree = st
        .db
        .get_worktree(worktree_id)
        .await?
        .filter(|w| w.removed_at.is_none())
        .ok_or_else(|| no_worktree("the worktree of this thread was removed"))?;
    Ok(Root {
        path: worktree.path,
        source: json!({
            "kind": "worktree",
            "thread": {"id": row.id, "title": row.title},
            "worktree_of": effective.id,
        }),
        workspace,
    })
}

/// The project that `project` names: an id, or a name (or a slug) in the workspaces in scope.
async fn find_project(
    st: &AppState,
    sender: &db::Session,
    own: &db::Workspace,
    user: &db::User,
    project: &str,
    workspace: Option<&str>,
) -> ApiResult<(db::Project, db::Workspace)> {
    if let Some(row) = st.db.get_project(project).await? {
        let ws = if row.workspace_id == own.id {
            own.clone()
        } else {
            st.db
                .get_workspace(&row.workspace_id)
                .await?
                .ok_or_else(|| ApiErr::not_found("workspace"))?
        };
        if let Some(filter) = workspace {
            let named = if filter.eq_ignore_ascii_case("own") {
                ws.id == own.id
            } else {
                matches_filter(&ws, filter)
            };
            if !named {
                return Err(ApiErr::bad_request(
                    "that project is not in the workspace that you named",
                ));
            }
        }
        if ws.id != own.id {
            linked_pair(st, own, &ws).await?;
            if row.archived_at.is_some() {
                return Err(ApiErr::conflict(
                    "that project is archived; the archived projects of a linked workspace cannot be read",
                ));
            }
        }
        return Ok((row, ws));
    }
    let wanted = project.trim().to_lowercase();
    let scopes = scopes_of(st, sender, own, workspace, None).await?;
    let mut found: Vec<(db::Project, db::Workspace)> = Vec::new();
    for scope in scopes {
        // A workspace that the model names must be viewable, else the call fails (403). A broad
        // name search skips a workspace without the right, so it does not show its names.
        if workspace.is_some() {
            require_view(st, user, &scope.workspace).await?;
        } else if !st
            .db
            .can(&user.id, Action::View, Some(&scope.workspace.id))
            .await?
        {
            continue;
        }
        for row in st.db.list_projects(&scope.workspace.id, false).await? {
            if row.name.to_lowercase() == wanted || row.slug.to_lowercase() == wanted {
                found.push((row, scope.workspace.clone()));
            }
        }
    }
    match found.len() {
        0 => Err(ApiErr::not_found(&format!("project \"{project}\""))),
        1 => Ok(found.remove(0)),
        n => Err(ApiErr::conflict(format!(
            "{n} projects match the name \"{project}\"; give the id of the project, or the workspace"
        ))),
    }
}

async fn project_root(
    st: &AppState,
    sender: &db::Session,
    own: &db::Workspace,
    user: &db::User,
    project: &str,
    workspace: Option<&str>,
) -> ApiResult<Root> {
    let (row, ws) = find_project(st, sender, own, user, project, workspace).await?;
    require_view(st, user, &ws).await?;
    Ok(Root {
        path: row.path,
        source: json!({
            "kind": "checkout",
            "project": {"id": row.id, "name": row.name, "slug": row.slug},
        }),
        workspace: ws,
    })
}

/// `RunnerRequest::ReadWorkspaceFiles`. Returns the result of the runner of the files, with the
/// workspace and the source added. The checks run in this order: the parameters (400), the
/// sessions, the project and the workspaces exist (404), the link and the archive (403, 409),
/// the `View` right of the user (403), the worktree (409), and the rate limit (429).
pub(crate) async fn read_workspace_files(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
    params: FilesQuery,
) -> ApiResult<Value> {
    let thread = params
        .thread
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let project = params
        .project
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let workspace = params
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    match (thread, project) {
        (Some(_), Some(_)) => {
            return Err(ApiErr::bad_request("give thread or project, not both"));
        }
        (None, None) => return Err(ApiErr::bad_request("give thread or project")),
        _ => {}
    }
    if thread.is_some() && workspace.is_some() {
        return Err(ApiErr::bad_request(
            "workspace works with project, not with thread",
        ));
    }
    perry_runner::workspace_files::relative_parts(&params.path)
        .map_err(|e| ApiErr::bad_request(e.message))?;
    let query = match params.query.as_deref() {
        None => None,
        Some(q) => {
            if q.trim().is_empty() {
                return Err(ApiErr::bad_request("query must not be empty"));
            }
            if q.chars().count() > FILE_QUERY_MAX_CHARS {
                return Err(ApiErr::bad_request(format!(
                    "the query is longer than {FILE_QUERY_MAX_CHARS} characters"
                )));
            }
            perry_runner::thread_search::parse_query(q).map_err(ApiErr::bad_request)?;
            Some(q.to_owned())
        }
    };
    if query.is_some() && params.offset.is_some() {
        return Err(ApiErr::bad_request("offset does not work with query"));
    }
    let sender = sender_of(st, runner_workspace, session_id).await?;
    let own = st
        .db
        .get_workspace(&sender.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    let user = acting_user(st, &sender).await?;
    let root = match (thread, project) {
        (Some(name), _) => thread_root(st, &sender, &own, &user, name).await?,
        (_, Some(name)) => project_root(st, &sender, &own, &user, name, workspace).await?,
        _ => unreachable!("checked above"),
    };
    if !st.linked_read.admit(&sender.id) {
        return Err(rate_limited());
    }
    let reached = reach(
        st,
        &root.workspace,
        st.runner.read_workspace_files(
            mapping::id(&root.workspace.id)?,
            root.path,
            params.path,
            query,
            params.offset,
            params.limit,
        ),
    )
    .await;
    let mut result = match reached {
        Reached::Done(result) => result,
        Reached::Invalid(message) => return Err(ApiErr::bad_request(message)),
        Reached::Missing => return Err(ApiErr::not_found("path")),
        Reached::Note(code, message) => return Err(note_error(code, message)),
    };
    result["workspace"] = json!(workspace_ref(&root.workspace)?);
    result["own"] = json!(root.workspace.id == own.id);
    result["source"] = root.source;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_can_make_thirty_calls_in_one_minute() {
        let state = LinkedReadState::default();
        let start = Instant::now();
        for i in 0..MAX_CALLS {
            assert!(
                state.admit_at("s1", start + Duration::from_millis(i as u64)),
                "call {i}"
            );
        }
        assert!(!state.admit_at("s1", start + Duration::from_secs(30)));
        // Another session has its own count.
        assert!(state.admit_at("s2", start + Duration::from_secs(30)));
        // A refused call does not count: the window ends for the first call, and one call fits.
        assert!(state.admit_at("s1", start + WINDOW + Duration::from_millis(1)));
    }

    #[test]
    fn the_window_slides() {
        let state = LinkedReadState::default();
        let start = Instant::now();
        for i in 0..MAX_CALLS {
            assert!(state.admit_at("s1", start + Duration::from_secs(i as u64)));
        }
        // After 60 s the first call is out of the window. Each later second frees one place.
        let at = start + WINDOW;
        assert!(state.admit_at("s1", at));
        assert!(!state.admit_at("s1", at));
        assert!(state.admit_at("s1", at + Duration::from_secs(1)));
    }

    #[test]
    fn old_sessions_are_forgotten() {
        let state = LinkedReadState::default();
        let start = Instant::now();
        for i in 0..300 {
            assert!(state.admit_at(&format!("s{i}"), start));
        }
        assert!(state.admit_at("last", start + WINDOW * 2));
        assert!(state.calls.lock().unwrap().len() < 10);
    }
}
