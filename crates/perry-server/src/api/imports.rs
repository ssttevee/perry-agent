//! Session import (WI-129): `POST /workspaces/{ws}/imports`. The format is
//! `docs/import-format.md`, section 6 says what the route does with each field.
//!
//! The body is a tar file (`perry-import-v1`). The route treats it as untrusted:
//!
//! 1. It writes the body to an unnamed temporary file and stops at the size limit. The bundle
//!    is never in memory as a whole.
//! 2. It reads the file once to check it (`import::validate_bundle`).
//! 3. It matches the project of each root thread with a project of the workspace by the git
//!    remote. It refuses the whole request when one root has no match. It makes no project and
//!    no workspace.
//! 4. It reads the file a second time and sends the session files and the attachments of the
//!    roots to the runner in chunks. It never takes a path from the bundle.
//! 5. For each root it makes the worktree, lets the runner install the session file and
//!    stores the row in one step, with the pi session file, the original times and the
//!    identity of the thread. The imported session is `stopped`. The first read or prompt starts pi.
//!
//! The import is all or nothing: when a step fails, the route removes the rows, the worktrees
//! and the files that this request made. Sessions of earlier imports stay.
//!
//! The route imports all kinds of threads, in the order of the manifest, so a parent is
//! always before its children (WI-130):
//!
//! - A delegate and a side chat use the directory of the parent. They have no worktree of
//!   their own. A fork is a top-level session, so it gets its own worktree like a root.
//! - The row has the links of the Perry thread tree: `parent_session_id` and `delegate_key`
//!   for a delegate, `parent_session_id` and `fork_entry_id` for a side chat, `forked_from` for
//!   a fork.
//! - The header of a side chat file and of a fork file gets `parentSession`: the installed
//!   file of the parent. A delegate file has no `parentSession`.
//! - A delegate or a side chat of an archived parent is archived too (Perry has no active
//!   child of an archived parent), and the route adds a warning.
//!
//! The writer has flattened deeper trees before it wrote the bundle (the validator refuses a
//! delegate or a side chat as a parent).
//!
//! Imports of one workspace run one after the other. So the check for an earlier import and
//! the store of the row are one step. The unique index of `sessions.imported_from` is the last
//! guard.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

use crate::config::MAX_IMPORT_BYTES_ENV;
use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use base64::Engine;
use futures_util::StreamExt;
use perry_protocol::WorkspaceId;
use perry_protocol::import::{
    ArchivePath, DEFAULT_MAX_BUNDLE_BYTES, ImportIssue, ImportLimits, Manifest, ManifestThread,
    ThreadKind, classify_archive_path, normalize_git_remote, parse_timestamp,
};
use perry_protocol::rest::{
    ImportResponse, ImportSource, ImportedSession, SkipReason, SkippedImport,
};
use perry_protocol::runner::{GitOp, GitResult, ImportFile, ImportOp};
use tokio::io::AsyncWriteExt;

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Path};
use super::mapping;
use super::runner::RunnerError;
use super::sessions::{new_slug, remove_worktree_best_effort, undo_worktree};
use super::state::AppState;
use crate::db::{
    self, Action, ImportLink, NewImport, NewSession, NewWorktree, SessionStatus, SessionTrigger,
};

/// The bytes of one `put` (4 MiB, about 5.6 MB as base64).
const CHUNK: usize = 4 * 1024 * 1024;

/// The most branches that the route reads to find the branch of a thread.
const BRANCH_LOOKUP_LIMIT: u32 = 500;

/// How many warnings of the route and of the validator the answer holds (the manifest has
/// its own limit).
const MAX_ISSUES_IN_ERROR: usize = 10;

/// The identity of a thread in the source: the JSON text of `[source.app, thread.source_id]`.
/// A JSON array has no delimiter that two different pairs can share.
pub(crate) fn imported_from_key(app: &str, source_id: &str) -> String {
    serde_json::to_string(&[app, source_id]).expect("two strings are JSON")
}

fn issue_text(issue: &ImportIssue) -> String {
    let code = serde_json::to_value(issue.code)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{:?}", issue.code));
    format!("{code} at {}: {}", issue.location, issue.message)
}

fn invalid_bundle(issues: &[ImportIssue]) -> ApiErr {
    let mut text: Vec<String> = issues
        .iter()
        .take(MAX_ISSUES_IN_ERROR)
        .map(issue_text)
        .collect();
    if issues.len() > MAX_ISSUES_IN_ERROR {
        text.push(format!("and {} more", issues.len() - MAX_ISSUES_IN_ERROR));
    }
    ApiErr::new(
        StatusCode::BAD_REQUEST,
        "invalid_bundle",
        format!("the bundle is not valid: {}", text.join("; ")),
    )
}

/// Map the error of a runner request of the import.
fn import_err(err: RunnerError) -> ApiErr {
    match err {
        RunnerError::Rejected { code, .. } if code == "unsupported" => ApiErr::new(
            StatusCode::NOT_IMPLEMENTED,
            "runner_outdated",
            "the workspace container is too old for this feature: recreate the workspace container",
        ),
        RunnerError::Rejected { code, message } if code == "invalid_session" => ApiErr::new(
            StatusCode::BAD_REQUEST,
            "invalid_bundle",
            format!("the runner refused a session file: {message}"),
        ),
        other => other.into(),
    }
}

/// What the route made for one thread. `rollback` removes it.
struct Created {
    /// The index of the parent thread in the list of planned threads. `None` for a root.
    parent: Option<usize>,
    import_id: String,
    pi_session_file: Option<String>,
    row_id: Option<String>,
    place: Option<Place>,
    /// A worktree whose creation started and has no answer yet. When the answer is lost, the
    /// worktree can exist, so the rollback removes it too.
    pending_worktree: Option<PendingWorktree>,
    /// The replace of an existing session is done. The rollback never aborts this import: the
    /// new file of the session names its attachments.
    keep: bool,
}

struct PendingWorktree {
    project: db::Project,
    path: String,
    branch: String,
    base: String,
}

enum Place {
    /// The project checkout. Nothing to remove.
    Checkout,
    Worktree(Box<(db::Project, db::Worktree)>),
}

/// One thread that the route imports.
struct Root<'a> {
    thread: &'a ManifestThread,
    project: db::Project,
    /// The branch that the new worktree starts at. A delegate and a side chat have no worktree.
    base_branch: String,
    imported_from: Option<String>,
    /// The index of the parent in the planned list. `None` for a root.
    parent: Option<usize>,
    /// The session is archived: the thread is archived, or it is a delegate or a side chat of
    /// an archived parent.
    archived: bool,
    /// The keys of the ancestor threads that the copied part of the file names in references
    /// to attachments (WI-133). The route sends their import ids with the commit.
    linked_keys: Vec<String>,
    /// The session of an earlier import of this thread. Only a request with `replace=unchanged`
    /// plans a thread with such a session (WI-153).
    existing: Option<db::Session>,
}

/// What the route does with one planned thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Make a new session.
    New,
    /// Give the existing session the new file.
    Replace,
    /// Keep the existing session as it is.
    Skip(SkipReason),
    /// A new thread of a unit that the route skips. It is not imported.
    SkipNew,
}

impl Fate {
    fn is_skipped(self) -> bool {
        matches!(self, Fate::Skip(_) | Fate::SkipNew)
    }
}

/// The query of the route.
#[derive(Debug, Default, serde::Deserialize)]
pub struct ImportQuery {
    replace: Option<String>,
}

impl Root<'_> {
    /// A root and a fork are top-level sessions. They have their own worktree when they are
    /// not archived.
    fn has_worktree(&self) -> bool {
        !self.archived && matches!(self.thread.kind, ThreadKind::Root | ThreadKind::Fork)
    }
}

/// `POST /workspaces/{ws}/imports`
pub async fn import(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Query(query): Query<ImportQuery>,
    body: Body,
) -> ApiResult<(StatusCode, Json<ImportResponse>)> {
    let replace = match query.replace.as_deref() {
        None => false,
        Some("unchanged") => true,
        Some(other) => {
            return Err(ApiErr::bad_request(format!(
                "the value `{other}` of `replace` is not known; the only value is `unchanged`"
            )));
        }
    };
    let ws_id = ws.to_string();
    st.authorize_write(&user, &ws_id, Action::UseSessions)
        .await?;
    let limits = ImportLimits {
        max_bundle_bytes: st.max_import_bytes,
        ..ImportLimits::default()
    };
    let file = spool(body, limits.max_bundle_bytes).await?;

    // Pass 1: check the bundle.
    let checked = {
        let limits = limits.clone();
        tokio::task::spawn_blocking(move || {
            let mut file = file;
            file.seek(SeekFrom::Start(0))?;
            let result = crate::import::validate_bundle(std::io::BufReader::new(&file), &limits);
            Ok::<_, std::io::Error>((file, result))
        })
        .await
        .map_err(ApiErr::internal)?
        .map_err(ApiErr::internal)?
    };
    let (file, report) = checked;
    let report = report.map_err(|issues| invalid_bundle(&issues))?;

    // The rest runs in its own task. A client that disconnects cannot stop it half way, so
    // the import is finished or rolled back, never left in the middle.
    tokio::spawn(execute(st, user, ws, file, limits, report, replace))
        .await
        .map_err(ApiErr::internal)?
}

async fn execute(
    st: AppState,
    user: crate::identity::AuthenticatedUser,
    ws: WorkspaceId,
    file: std::fs::File,
    limits: ImportLimits,
    report: crate::import::BundleReport,
    replace: bool,
) -> ApiResult<(StatusCode, Json<ImportResponse>)> {
    let ws_id = ws.to_string();
    let manifest = report.manifest;

    // One import of a workspace at a time.
    let _guard = st
        .parent_lock(&format!("import:{ws_id}"))
        .lock_owned()
        .await;
    // The workspace can have changed while we waited.
    st.authorize_write(&user, &ws_id, Action::UseSessions)
        .await?;

    let mut warnings: Vec<String> = manifest.warnings.clone();
    warnings.extend(report.warnings.iter().map(issue_text));
    let mut roots = plan(&st, ws, &ws_id, &manifest, replace, &mut warnings).await?;
    for info in &report.sessions {
        if let Some(root) = roots.iter_mut().find(|r| r.thread.key == info.key) {
            root.linked_keys = info.linked_keys.clone();
        }
    }

    // A replace changes sessions that exist. Take the lock of each of them (the parent comes
    // first, as in the manifest), so that no prompt, start, archive or fork runs between the
    // checks and the replace. The locks stay until the end of the request.
    let mut _session_locks: Vec<tokio::sync::OwnedMutexGuard<()>> = Vec::new();
    let mut fates = vec![Fate::New; roots.len()];
    if replace {
        // The order of the locks follows the sessions that exist, not the manifest: a
        // session without a parent first, then the children, and the id as the last key. Other
        // routes lock the parent before the child, so no two requests wait for each other.
        let mut order: Vec<usize> = (0..roots.len())
            .filter(|i| roots[*i].existing.is_some())
            .collect();
        order.sort_by_key(|i| {
            let row = roots[*i].existing.as_ref().expect("filtered above");
            (row.parent_session_id.is_some(), row.id.clone())
        });
        for i in order {
            let id = roots[i]
                .existing
                .as_ref()
                .expect("filtered above")
                .id
                .clone();
            _session_locks.push(st.parent_lock(&id).lock_owned().await);
            // The row can have changed while we waited for the lock.
            roots[i].existing =
                Some(st.db.get_session(&id).await?.ok_or_else(|| {
                    ApiErr::conflict("a session was deleted while the import ran")
                })?);
        }
        fates = decide(&roots);
    }

    let mut created: Vec<Created> = roots
        .iter()
        .map(|root| Created {
            parent: root.parent,
            import_id: db::new_id(),
            pi_session_file: None,
            row_id: None,
            place: None,
            pending_worktree: None,
            keep: false,
        })
        .collect();
    let rows = match run(
        &st,
        ws,
        &user,
        file,
        &limits,
        &manifest,
        &roots,
        &mut created,
        &mut fates,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            rollback(&st, ws, created).await;
            return Err(err);
        }
    };
    // Read the rows again. A child insert changes the row of its parent (`child_count` and
    // `rev`), so the rows from the inserts are old. A row that is gone was deleted while the
    // import ran (a delete of a parent removes its children): roll back all.
    let mut fresh: Vec<Option<db::Session>> = Vec::with_capacity(rows.len());
    for row in &rows {
        let Some(row) = row else {
            fresh.push(None);
            continue;
        };
        match st.db.get_session(&row.id).await {
            Ok(Some(row)) => fresh.push(Some(row)),
            other => {
                rollback(&st, ws, created).await;
                return Err(match other {
                    Err(err) => err.into(),
                    _ => ApiErr::conflict("a session was deleted while the import ran"),
                });
            }
        }
    }
    let mut sessions = Vec::new();
    let mut replaced = Vec::new();
    let mut skipped = Vec::new();
    for ((root, fate), row) in roots.iter().zip(&fates).zip(&fresh) {
        let key = root.thread.key.clone();
        match (fate, row) {
            (Fate::New, Some(row)) => {
                st.publish_session_updated(row).await;
                sessions.push(ImportedSession {
                    key,
                    session_id: mapping::id(&row.id)?,
                });
            }
            (Fate::Replace, Some(row)) => {
                st.publish_session_updated(row).await;
                replaced.push(ImportedSession {
                    key,
                    session_id: mapping::id(&row.id)?,
                });
            }
            (Fate::Skip(reason), _) => {
                let old = root.existing.as_ref().expect("a skipped session exists");
                skipped.push(SkippedImport {
                    key,
                    session_id: mapping::id(&old.id)?,
                    reason: *reason,
                });
            }
            (Fate::SkipNew, _) => warnings.push(format!(
                "thread `{key}` is not imported: the thread tree of an earlier import was skipped"
            )),
            _ => return Err(ApiErr::internal("a planned thread has no session")),
        }
    }
    let status = if sessions.is_empty() && replace {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(ImportResponse {
            sessions,
            warnings,
            source: ImportSource {
                app: manifest.source.app.clone(),
                version: manifest.source.version.clone(),
                exported_at: manifest.source.exported_at.clone(),
            },
            replaced: replace.then_some(replaced),
            skipped: replace.then_some(skipped),
        }),
    ))
}

/// The kind of the thread that a session came from.
fn session_kind(row: &db::Session) -> ThreadKind {
    match row.trigger {
        SessionTrigger::Delegate => ThreadKind::Delegate,
        SessionTrigger::SideChat => ThreadKind::SideChat,
        _ if row.forked_from.is_some() => ThreadKind::Fork,
        _ => ThreadKind::Root,
    }
}

/// The index of the first thread of the tree of `index` (the thread that has no parent).
fn top_of(roots: &[Root<'_>], mut index: usize) -> usize {
    while let Some(parent) = roots[index].parent {
        index = parent;
    }
    index
}

/// Decide what the route does with each thread of a replace request, from the rows only (the
/// runner checks the files later). A tree is the unit: a thread that has no parent, and all
/// threads below it. When one existing session of a unit cannot be replaced, the whole unit is
/// skipped. A session that fails keeps its own reason. The other sessions of the unit get the
/// reason of the first one that fails.
fn decide(roots: &[Root<'_>]) -> Vec<Fate> {
    let own: Vec<Option<SkipReason>> = roots
        .iter()
        .map(|root| {
            let row = root.existing.as_ref()?;
            let thread = root.thread;
            if session_kind(row) != thread.kind {
                return Some(SkipReason::KindChanged);
            }
            // The parent session of the thread now, and the one of the session.
            let wanted = root
                .parent
                .and_then(|p| roots[p].existing.as_ref())
                .map(|p| p.id.as_str());
            let actual = match thread.kind {
                ThreadKind::Root => None,
                ThreadKind::Fork => row.forked_from.as_deref(),
                ThreadKind::Delegate | ThreadKind::SideChat => row.parent_session_id.as_deref(),
            };
            if wanted != actual {
                return Some(SkipReason::ParentChanged);
            }
            // `stopped` and `error` have no pi process. A prompt in flight has the status
            // `running` or `waiting_ui`.
            if !matches!(row.status, SessionStatus::Stopped | SessionStatus::Error) {
                return Some(SkipReason::SessionActive);
            }
            None
        })
        .collect();
    let mut unit_reason: HashMap<usize, SkipReason> = HashMap::new();
    for (i, reason) in own.iter().enumerate() {
        if let Some(reason) = reason {
            unit_reason.entry(top_of(roots, i)).or_insert(*reason);
        }
    }
    roots
        .iter()
        .enumerate()
        .map(
            |(i, root)| match (own[i], unit_reason.get(&top_of(roots, i))) {
                (Some(reason), _) => Fate::Skip(reason),
                (None, Some(reason)) if root.existing.is_some() => Fate::Skip(*reason),
                (None, Some(_)) => Fate::SkipNew,
                (None, None) if root.existing.is_some() => Fate::Replace,
                (None, None) => Fate::New,
            },
        )
        .collect()
}

/// Write the body to an unnamed temporary file. Stop at `limit` bytes.
async fn spool(body: Body, limit: u64) -> ApiResult<std::fs::File> {
    let file = tempfile::tempfile().map_err(ApiErr::internal)?;
    let mut out = tokio::fs::File::from_std(file);
    let mut total = 0u64;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ApiErr::bad_request(format!("cannot read the body: {e}")))?;
        total = total.saturating_add(chunk.len() as u64);
        if total > limit {
            return Err(ApiErr::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_large",
                format!(
                    "the bundle is larger than the limit of {limit} bytes; \
                     the administrator can raise the limit with the server setting \
                     `api.max_import_bytes` (environment variable `{MAX_IMPORT_BYTES_ENV}`)"
                ),
            ));
        }
        out.write_all(&chunk).await.map_err(ApiErr::internal)?;
    }
    out.flush().await.map_err(ApiErr::internal)?;
    Ok(out.into_std().await)
}

/// Choose the roots to import, find their projects and refuse what the route cannot import.
/// Nothing is changed.
async fn plan<'a>(
    st: &AppState,
    ws: WorkspaceId,
    ws_id: &str,
    manifest: &'a Manifest,
    replace: bool,
    warnings: &mut Vec<String>,
) -> ApiResult<Vec<Root<'a>>> {
    let projects = st.db.list_projects(ws_id, false).await?;
    let mut by_remote: HashMap<String, Vec<&db::Project>> = HashMap::new();
    for project in &projects {
        if let Some(remote) = project.git_url.as_deref().and_then(normalize_git_remote) {
            by_remote.entry(remote).or_default().push(project);
        }
    }
    let mut roots: Vec<Root<'a>> = Vec::new();
    let mut seen_identity: HashMap<String, &str> = HashMap::new();
    // The index of each planned thread, to find the parent of a child.
    let mut index_of: HashMap<&str, usize> = HashMap::new();
    let mut base_cache: HashMap<(String, Option<String>), (String, Option<String>)> =
        HashMap::new();
    for thread in &manifest.threads {
        let project = manifest
            .projects
            .iter()
            .find(|p| p.key == thread.project_key)
            .expect("the validator checked the project key");
        let remote = project
            .git_remote
            .as_deref()
            .and_then(normalize_git_remote)
            .ok_or_else(|| {
                ApiErr::new(
                    StatusCode::BAD_REQUEST,
                    "project_not_found",
                    format!(
                        "thread `{}`: project `{}` has no usable git remote, so Perry cannot find it in the workspace",
                        thread.key, project.key
                    ),
                )
            })?;
        let matches = by_remote.get(&remote).map(Vec::as_slice).unwrap_or(&[]);
        let target = match matches {
            [] => {
                return Err(ApiErr::new(
                    StatusCode::BAD_REQUEST,
                    "project_not_found",
                    format!(
                        "thread `{}`: the workspace has no project with the git remote of project `{}`. Add the project first",
                        thread.key, project.key
                    ),
                ));
            }
            [one] => (*one).clone(),
            _ => {
                return Err(ApiErr::new(
                    StatusCode::CONFLICT,
                    "ambiguous_project",
                    format!(
                        "thread `{}`: more than one project of the workspace has the git remote of project `{}`",
                        thread.key, project.key
                    ),
                ));
            }
        };
        let mut existing: Option<db::Session> = None;
        let imported_from = match &thread.source_id {
            Some(id) => {
                let identity = imported_from_key(&manifest.source.app, id);
                if let Some(other) = seen_identity.insert(identity.clone(), &thread.key) {
                    return Err(ApiErr::bad_request(format!(
                        "threads `{other}` and `{}` have the same source_id",
                        thread.key
                    )));
                }
                if let Some(old) = st.db.get_session_by_imported_from(ws_id, &identity).await? {
                    if !replace {
                        return Err(ApiErr::new(
                            StatusCode::CONFLICT,
                            "already_imported",
                            format!(
                                "thread `{}` was imported before, as session {}",
                                thread.key, old.id
                            ),
                        ));
                    }
                    existing = Some(old);
                }
                Some(identity)
            }
            None => {
                warnings.push(format!(
                    "thread `{}` has no source_id: Perry cannot tell if it is imported again",
                    thread.key
                ));
                None
            }
        };
        let parent = thread.parent_key.as_ref().map(|key| {
            *index_of
                .get(key.as_str())
                .expect("the validator checked that the parent comes first")
        });
        // An existing session keeps its archive state (archive is final in Perry).
        let mut archived = match &existing {
            Some(row) => row.archived_at.is_some(),
            None => thread.archived,
        };
        if let Some(p) = parent
            && existing.is_none()
            && roots[p].archived
            && matches!(thread.kind, ThreadKind::Delegate | ThreadKind::SideChat)
            && !archived
        {
            archived = true;
            warnings.push(format!(
                "thread `{}` is archived: its parent `{}` is archived",
                thread.key, roots[p].thread.key
            ));
        }
        let wants_worktree = existing.is_none()
            && !archived
            && matches!(thread.kind, ThreadKind::Root | ThreadKind::Fork);
        // A thread without a worktree needs no branch.
        let base_branch = if !wants_worktree {
            target
                .default_branch
                .clone()
                .unwrap_or_else(|| mapping::FALLBACK_BRANCH.to_owned())
        } else {
            let cache_key = (target.id.clone(), thread.branch.clone());
            if !base_cache.contains_key(&cache_key) {
                let found = resolve_base(st, ws, &target, thread.branch.as_deref()).await?;
                base_cache.insert(cache_key.clone(), found);
            }
            let (base, warning) = base_cache[&cache_key].clone();
            if let Some(w) = warning {
                warnings.push(format!("thread `{}`: {w}", thread.key));
            }
            base
        };
        index_of.insert(thread.key.as_str(), roots.len());
        roots.push(Root {
            thread,
            project: target,
            base_branch,
            imported_from,
            parent,
            archived,
            linked_keys: Vec::new(),
            existing,
        });
    }
    Ok(roots)
}

/// The branch that the worktree of a thread starts at: the branch of the thread when the
/// project has it, else the default branch (with a warning). An error of git is an error of
/// the request: it does not show that the branch is missing.
async fn resolve_base(
    st: &AppState,
    ws: WorkspaceId,
    project: &db::Project,
    branch: Option<&str>,
) -> ApiResult<(String, Option<String>)> {
    let default = project
        .default_branch
        .clone()
        .unwrap_or_else(|| mapping::FALLBACK_BRANCH.to_owned());
    let Some(branch) = branch else {
        return Ok((default, None));
    };
    if super::validate_ref("branch", branch).is_err() {
        return Ok((
            default,
            Some("the branch name is not valid; the worktree starts at the default branch".into()),
        ));
    }
    let items = match st
        .runner
        .git(
            ws,
            GitOp::ListBranches {
                repo_path: project.path.clone(),
                query: Some(branch.to_owned()),
                limit: BRANCH_LOOKUP_LIMIT,
            },
        )
        .await?
    {
        GitResult::Branches { items } => items,
        other => return Err(ApiErr::internal(format!("unexpected git result {other:?}"))),
    };
    let local = items.iter().find(|b| !b.remote && b.name == branch);
    // A remote-tracking branch is `<remote>/<branch>`.
    let remote = items.iter().find(|b| {
        b.remote
            && b.name
                .split_once('/')
                .is_some_and(|(_, rest)| rest == branch)
    });
    match local.or(remote) {
        Some(found) => Ok((found.name.clone(), None)),
        None => Ok((
            default,
            Some(format!(
                "the project has no branch `{branch}`; the worktree starts at the default branch"
            )),
        )),
    }
}

/// One chunk of a file of the bundle, read by the blocking reader.
struct Chunk {
    import_id: String,
    file: ImportFile,
    offset: u64,
    /// The bytes in base64.
    data: String,
    last: bool,
}

/// Pass 2: read the tar file again and send the chunks of the files of the roots.
fn read_chunks(
    mut file: std::fs::File,
    targets: &HashMap<String, String>,
    limits: &ImportLimits,
    tx: &tokio::sync::mpsc::Sender<Chunk>,
) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let mut archive = tar::Archive::new(std::io::BufReader::new(file));
    let engine = base64::engine::general_purpose::STANDARD;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| std::io::Error::other("a path is not UTF-8"))?;
        let is_dir = entry.header().entry_type().is_dir();
        let (key, file) = match classify_archive_path(&path, is_dir, limits) {
            Ok(ArchivePath::Session { key }) => (key, ImportFile::Session),
            Ok(ArchivePath::Attachment { key, name }) => (key, ImportFile::Attachment { name }),
            _ => continue,
        };
        let Some(import_id) = targets.get(&key) else {
            continue;
        };
        let size = entry.size();
        let mut offset = 0u64;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let want = CHUNK.min((size - offset) as usize);
            entry.read_exact(&mut buf[..want])?;
            let last = offset + want as u64 == size;
            let chunk = Chunk {
                import_id: import_id.clone(),
                file: file.clone(),
                offset,
                data: engine.encode(&buf[..want]),
                last,
            };
            if tx.blocking_send(chunk).is_err() {
                // The receiver stopped after an error.
                return Ok(());
            }
            offset += want as u64;
            if last {
                break;
            }
        }
    }
    Ok(())
}

/// Stage, place, install and store. `created` shows what exists when it fails. The answer has
/// the row of each thread that is imported or replaced, at the index of the thread.
#[allow(clippy::too_many_arguments)]
async fn run(
    st: &AppState,
    ws: WorkspaceId,
    user: &crate::identity::AuthenticatedUser,
    file: std::fs::File,
    limits: &ImportLimits,
    manifest: &Manifest,
    roots: &[Root<'_>],
    created: &mut [Created],
    fates: &mut [Fate],
) -> ApiResult<Vec<Option<db::Session>>> {
    let ws_id = ws.to_string();
    // Stage the files in the runner. A thread of a skipped unit has no files.
    let targets: HashMap<String, String> = roots
        .iter()
        .zip(created.iter())
        .zip(fates.iter())
        .filter(|(_, fate)| !fate.is_skipped())
        .map(|((r, c), _)| (r.thread.key.clone(), c.import_id.clone()))
        .collect();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Chunk>(2);
    let reader = {
        let limits = limits.clone();
        tokio::task::spawn_blocking(move || read_chunks(file, &targets, &limits, &tx))
    };
    let mut failure: Option<ApiErr> = None;
    while let Some(chunk) = rx.recv().await {
        // A session file can be as large as the bundle. An older runner ignores this field
        // and keeps its own limit of 256 MiB. The field is not sent for the default limit.
        let max_session_bytes = (chunk.file == ImportFile::Session
            && limits.max_bundle_bytes > DEFAULT_MAX_BUNDLE_BYTES)
            .then_some(limits.max_bundle_bytes);
        let op = ImportOp::Put {
            import_id: chunk.import_id,
            file: chunk.file,
            offset: chunk.offset,
            data: chunk.data,
            last: chunk.last,
            max_session_bytes,
        };
        if let Err(err) = st.runner.import_session(ws, op).await {
            failure = Some(import_err(err));
            break;
        }
    }
    // Stop the reader when we stopped early.
    drop(rx);
    let read = reader.await.map_err(ApiErr::internal)?;
    if let Some(err) = failure {
        return Err(err);
    }
    read.map_err(|e| ApiErr::internal(format!("cannot read the spooled bundle: {e}")))?;

    check_unchanged(st, ws, roots, created, fates).await?;

    // Place, install and store each thread. A parent comes before its children, so the row,
    // the directory and the installed file of a parent are known when a child needs them.
    let mut rows: Vec<Option<db::Session>> = vec![None; roots.len()];
    let import_ids: Vec<String> = created.iter().map(|c| c.import_id.clone()).collect();
    // For each stored thread: the cwd and the installed file.
    let mut parents: Vec<Option<(String, String)>> = vec![None; roots.len()];
    for (i, (root, made)) in roots.iter().zip(created.iter_mut()).enumerate() {
        let fate = fates[i];
        if fate.is_skipped() {
            continue;
        }
        let thread = root.thread;
        let parent = root
            .parent
            .and_then(|p| rows[p].as_ref().zip(parents[p].as_ref()));
        // Only a side chat and a fork are a copy of the file of the parent.
        let parent_file = match thread.kind {
            ThreadKind::SideChat | ThreadKind::Fork => parent.map(|(_, (_, file))| file.clone()),
            _ => None,
        };
        if fate == Fate::Replace {
            let old = root.existing.as_ref().expect("a replaced session exists");
            let old_file = old
                .pi_session_file
                .clone()
                .ok_or_else(|| ApiErr::internal("an imported session has no session file"))?;
            let linked = if root.linked_keys.is_empty() {
                Default::default()
            } else {
                linked_imports(roots, &import_ids, root)?
            };
            st.runner
                .import_session(
                    ws,
                    ImportOp::Replace {
                        import_id: made.import_id.clone(),
                        cwd: old.cwd.clone(),
                        pi_session_file: old_file.clone(),
                        parent_session_file: parent_file,
                        linked,
                    },
                )
                .await
                .map_err(import_err)?
                .ok_or_else(|| ApiErr::internal("the runner did not answer the replace"))?;
            // The new file is in place. Its attachments belong to it now.
            made.keep = true;
            let row = st
                .db
                .replace_imported_session(
                    &old.id,
                    &thread.title,
                    &serde_json::to_string(&manifest.source).map_err(ApiErr::internal)?,
                    &storage_time(&thread.created_at)?,
                    &storage_time(&thread.updated_at)?,
                )
                .await?;
            parents[i] = Some((row.cwd.clone(), old_file));
            rows[i] = Some(row);
            continue;
        }
        let (cwd, worktree_id) = if root.has_worktree() {
            let (project, worktree) = make_worktree(st, ws, root, made).await?;
            let cwd = worktree.path.clone();
            let id = worktree.id.clone();
            made.place = Some(Place::Worktree(Box::new((project, worktree))));
            (cwd, Some(id))
        } else if let Some((_, (parent_cwd, _))) = parent
            && matches!(thread.kind, ThreadKind::Delegate | ThreadKind::SideChat)
        {
            // A delegate and a side chat work in the directory of the parent.
            made.place = Some(Place::Checkout);
            (parent_cwd.clone(), None)
        } else {
            made.place = Some(Place::Checkout);
            (root.project.path.clone(), None)
        };
        let op = if root.linked_keys.is_empty() {
            ImportOp::Commit {
                import_id: made.import_id.clone(),
                cwd: cwd.clone(),
                parent_session_file: parent_file,
            }
        } else {
            ImportOp::CommitLinked {
                import_id: made.import_id.clone(),
                cwd: cwd.clone(),
                parent_session_file: parent_file,
                linked: linked_imports(roots, &import_ids, root)?,
            }
        };
        let installed = st
            .runner
            .import_session(ws, op)
            .await
            .map_err(import_err)?
            .ok_or_else(|| ApiErr::internal("the runner did not answer the commit"))?;
        made.pi_session_file = Some(installed.pi_session_file.clone());
        let installed_file = installed.pi_session_file.clone();
        let (trigger, link) = child_link(thread, parent.map(|(row, _)| row.id.as_str()))?;
        let new = NewSession {
            workspace_id: ws_id.clone(),
            project_id: Some(root.project.id.clone()),
            title: Some(thread.title.clone()),
            cwd,
            worktree_id,
            model: None,
            trigger,
            schedule_run_id: None,
            created_by: user.user_id.clone(),
            client_request_id: None,
            private: false,
        };
        let import = NewImport {
            imported_from: root.imported_from.clone(),
            imported_source: serde_json::to_string(&manifest.source).map_err(ApiErr::internal)?,
            pi_session_id: installed.pi_session_id,
            pi_session_file: installed.pi_session_file,
            created_at: storage_time(&thread.created_at)?,
            last_activity_at: storage_time(&thread.updated_at)?,
            archived: root.archived,
            link,
        };
        let row = match st.db.create_imported_session(new, import).await {
            Ok(row) => row,
            Err(db::DbError::Conflict(_)) if root.imported_from.is_some() => {
                return Err(ApiErr::new(
                    StatusCode::CONFLICT,
                    "already_imported",
                    format!("thread `{}` was imported before", thread.key),
                ));
            }
            Err(err) => return Err(err.into()),
        };
        made.row_id = Some(row.id.clone());
        parents[i] = Some((row.cwd.clone(), installed_file));
        rows[i] = Some(row);
    }
    Ok(rows)
}

/// Replace mode: ask the runner if each session that the route can replace is unchanged. The
/// first request also shows an old runner (409 `runner_too_old`), before the route changes
/// anything. A session that changed skips its whole unit, and the route removes the staged
/// files of the unit.
async fn check_unchanged(
    st: &AppState,
    ws: WorkspaceId,
    roots: &[Root<'_>],
    created: &[Created],
    fates: &mut [Fate],
) -> ApiResult<()> {
    let mut changed: Vec<usize> = Vec::new();
    for (i, root) in roots.iter().enumerate() {
        if fates[i] != Fate::Replace {
            continue;
        }
        let old = root.existing.as_ref().expect("a replaced session exists");
        let Some(file) = old.pi_session_file.clone() else {
            changed.push(i);
            continue;
        };
        let op = ImportOp::CheckUnchanged {
            import_id: created[i].import_id.clone(),
            pi_session_file: file,
        };
        match st.runner.import_session(ws, op).await {
            Ok(_) => {}
            Err(RunnerError::Rejected { code, .. }) if code == "unsupported" => {
                return Err(ApiErr::new(
                    StatusCode::CONFLICT,
                    "runner_too_old",
                    "the workspace container is too old for the replace mode: recreate the workspace container",
                ));
            }
            Err(RunnerError::Rejected { code, .. }) if code == "changed" => changed.push(i),
            Err(err) => return Err(import_err(err)),
        }
    }
    if changed.is_empty() {
        return Ok(());
    }
    let units: std::collections::HashSet<usize> =
        changed.iter().map(|i| top_of(roots, *i)).collect();
    for i in 0..roots.len() {
        if !units.contains(&top_of(roots, i)) || fates[i].is_skipped() {
            continue;
        }
        fates[i] = match (changed.contains(&i), roots[i].existing.is_some()) {
            (true, _) | (false, true) => Fate::Skip(SkipReason::ChangedSinceImport),
            (false, false) => Fate::SkipNew,
        };
        // The files of the thread are staged, and nothing uses them now.
        let abort = ImportOp::Abort {
            import_id: created[i].import_id.clone(),
            pi_session_file: None,
        };
        if let Err(err) = st.runner.import_session(ws, abort).await {
            tracing::warn!(%err, "cannot remove the staged files of a skipped thread");
        }
    }
    Ok(())
}

/// The import ids of the ancestors that the references of a copied part name. The validator
/// allowed only keys of the parent chain, so a key that is not in it is a bug.
fn linked_imports(
    roots: &[Root<'_>],
    import_ids: &[String],
    root: &Root<'_>,
) -> ApiResult<std::collections::BTreeMap<String, String>> {
    let mut chain: HashMap<&str, &str> = HashMap::new();
    let mut next = root.parent;
    while let Some(p) = next {
        chain.insert(roots[p].thread.key.as_str(), import_ids[p].as_str());
        next = roots[p].parent;
    }
    root.linked_keys
        .iter()
        .map(|key| {
            chain
                .get(key.as_str())
                .map(|id| (key.clone(), (*id).to_owned()))
                .ok_or_else(|| {
                    ApiErr::internal("a reference names a thread that is not an ancestor")
                })
        })
        .collect()
}

/// The trigger and the link of the row of a thread. `parent` is the id of the row of its
/// parent. A child always has one: the validator checked it.
fn child_link(
    thread: &ManifestThread,
    parent: Option<&str>,
) -> ApiResult<(SessionTrigger, Option<ImportLink>)> {
    let missing = |what: &str| ApiErr::internal(format!("thread `{}` has no {what}", thread.key));
    Ok(match thread.kind {
        ThreadKind::Root => (SessionTrigger::Manual, None),
        ThreadKind::Delegate => {
            let parent = parent.ok_or_else(|| missing("parent"))?;
            let call = thread
                .parent_tool_call_id
                .as_deref()
                .ok_or_else(|| missing("parent_tool_call_id"))?;
            (
                SessionTrigger::Delegate,
                Some(ImportLink::Delegate {
                    parent_session_id: parent.to_owned(),
                    delegate_key: format!("{parent}/{call}"),
                }),
            )
        }
        ThreadKind::SideChat => {
            let parent = parent.ok_or_else(|| missing("parent"))?;
            let entry = thread
                .fork_entry_id
                .as_deref()
                .ok_or_else(|| missing("fork_entry_id"))?;
            (
                SessionTrigger::SideChat,
                Some(ImportLink::SideChat {
                    parent_session_id: parent.to_owned(),
                    fork_entry_id: entry.to_owned(),
                }),
            )
        }
        ThreadKind::Fork => {
            let parent = parent.ok_or_else(|| missing("parent"))?;
            (
                SessionTrigger::Manual,
                Some(ImportLink::Fork {
                    forked_from: parent.to_owned(),
                }),
            )
        }
    })
}

/// Convert a time of the manifest to the storage format (UTC, milliseconds).
fn storage_time(text: &str) -> ApiResult<String> {
    let (secs, nanos) = parse_timestamp(text)
        .ok_or_else(|| ApiErr::bad_request("a time of the manifest is not valid"))?;
    let time = chrono::DateTime::from_timestamp(secs, nanos)
        .ok_or_else(|| ApiErr::bad_request("a time of the manifest is out of range"))?;
    Ok(db::format_time(time))
}

/// Make the worktree of a root, on a new branch that starts at the base branch.
async fn make_worktree(
    st: &AppState,
    ws: WorkspaceId,
    root: &Root<'_>,
    made: &mut Created,
) -> ApiResult<(db::Project, db::Worktree)> {
    let project = &root.project;
    let slug = new_slug();
    let path = format!("{}/worktrees/{}/{slug}", st.ws_root, project.slug);
    let branch = format!("perry/{slug}");
    made.pending_worktree = Some(PendingWorktree {
        project: project.clone(),
        path: path.clone(),
        branch: branch.clone(),
        base: root.base_branch.clone(),
    });
    let added = st
        .runner
        .git(
            ws,
            GitOp::WorktreeAdd {
                repo_path: project.path.clone(),
                worktree_path: path.clone(),
                branch: branch.clone(),
                base_branch: root.base_branch.clone(),
            },
        )
        .await?;
    let base_commit = match added {
        GitResult::WorktreeAdd { base_commit } => base_commit,
        _ => None,
    };
    let created = st
        .db
        .create_worktree(NewWorktree {
            project_id: project.id.clone(),
            path: path.clone(),
            branch: branch.clone(),
            base_branch: root.base_branch.clone(),
            base_commit,
        })
        .await;
    match created {
        Ok(worktree) => {
            made.pending_worktree = None;
            Ok((project.clone(), worktree))
        }
        Err(err) => {
            made.pending_worktree = None;
            remove_worktree_best_effort(st, ws, project, &path, &branch, &root.base_branch).await;
            Err(err.into())
        }
    }
}

/// Remove what the request made: the rows, the files of the runner and the worktrees. A step
/// that fails is logged, and the next steps still run.
///
/// The threads go in reverse order, so a child goes before its parent. A row that exists no
/// more counts as removed (the delete of a parent row removes its children rows too). When a
/// row cannot be removed, the route keeps it with its files and its worktree. It keeps the
/// parent chain of that row too, so no row points to nothing.
async fn rollback(st: &AppState, ws: WorkspaceId, created: Vec<Created>) {
    let mut kept: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for (i, made) in created.iter().enumerate().rev() {
        if kept.contains(&i) {
            if let Some(parent) = made.parent {
                kept.insert(parent);
            }
            continue;
        }
        if let Some(row_id) = &made.row_id {
            match st.db.delete_session(row_id).await {
                Ok(()) | Err(db::DbError::NotFound) => {}
                Err(err) => {
                    tracing::error!(%err, session = %row_id, "cannot roll back an imported session");
                    // The row stays with its files and its worktree. Do not remove them: the
                    // row would point to nothing. Its parents stay too.
                    if let Some(parent) = made.parent {
                        kept.insert(parent);
                    }
                    continue;
                }
            }
        }
        // The replace of this session is done: its new file names the attachments.
        if made.keep {
            continue;
        }
        if let Err(err) = st
            .runner
            .import_session(
                ws,
                ImportOp::Abort {
                    import_id: made.import_id.clone(),
                    pi_session_file: made.pi_session_file.clone(),
                },
            )
            .await
        {
            tracing::warn!(%err, import = %made.import_id, "cannot remove the files of a failed import");
        }
        if let Some(Place::Worktree(parts)) = &made.place {
            undo_worktree(st, ws, &parts.0, Some(&parts.1)).await;
        }
        if let Some(p) = &made.pending_worktree {
            remove_worktree_best_effort(st, ws, &p.project, &p.path, &p.branch, &p.base).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_has_no_delimiter_problem() {
        assert_eq!(imported_from_key("a", "b"), r#"["a","b"]"#);
        assert_ne!(imported_from_key("a:b", "c"), imported_from_key("a", "b:c"));
        assert_ne!(
            imported_from_key("a\",\"b", "c"),
            imported_from_key("a", "b\",\"c")
        );
    }
}
