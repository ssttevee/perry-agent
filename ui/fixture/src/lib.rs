//! A fake Perry server. It has the REST routes and the client WebSocket that the desktop app
//! uses, with deterministic data and a scripted agent. It needs no pi, no keys and no network
//! other than 127.0.0.1.
//!
//! The scripted agent answers each prompt with a streamed markdown reply. A prompt with the
//! word `tool` also runs a fake tool call. A prompt with the word `ask` also sends an extension
//! UI `confirm` request and waits for the answer. A prompt with the word `delegate` also runs a
//! fake `delegate` tool call and a child session (see `delegates.rs`). An abort ends the turn.
//!
//! Both servers of the CLI use the same IDs on purpose: the client must keep them apart.

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use perry_protocol::client_ws::{ClientMsg, ResyncStatus, ServerMsg};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};

/// The token that the sign-in flow hands out.
/// The fixture has one event stream for each session, so it uses one fixed epoch.
const FIXTURE_EPOCH: &str = "fixture-1";
pub const TOKEN: &str = "fixture-token";
/// The token of a second user. The fixture has private sessions (design v10): a private
/// session of the user of `TOKEN` is not visible to this user.
pub const TOKEN_SECOND: &str = "fixture-token-second";
const RING: usize = 500;

fn id(n: u64) -> String {
    format!("0190b000-0000-7000-8000-{n:012}")
}

fn clock() -> f64 {
    static T: AtomicU64 = AtomicU64::new(1_800_000_000_000);
    T.fetch_add(1000, Ordering::SeqCst) as f64
}

/// A failure of the next `POST /projects/{p}/sessions` call (for tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailCreate {
    /// Answer `500` before the server makes a session.
    Before,
    /// Make the session, then close the answer with `500` (a lost answer).
    LostAnswer,
    /// Make the session and answer with a `prompt_error`. The prompt does not run.
    PromptError,
}

#[derive(Default)]
struct State_ {
    workspaces: Vec<Value>,
    projects: Vec<Value>,
    sessions: Vec<Value>,
    entries: HashMap<String, Vec<Value>>,
    /// Page `GET /sessions/{s}/entries` by this count of entries, newest first (WI-136).
    /// `None`: all entries in one answer.
    entries_page_size: Option<usize>,
    /// The number of requests of the entries, and the `before` cursors of them.
    entries_requests: Vec<Option<String>>,
    events: HashMap<String, Vec<(u64, Value)>>,
    aborted: HashSet<String>,
    /// The IDs of the sessions that got a continue call (WI-112).
    continued: Vec<String>,
    pending: HashMap<String, oneshot::Sender<Value>>,
    next: u64,
    prompts: Vec<(String, String)>,
    /// The full bodies of the prompt calls, with the session ID as `session` (WI-062).
    prompt_bodies: Vec<Value>,
    /// The files that `POST /workspaces/{ws}/attachments` stored (the answer objects).
    attachments: Vec<Value>,
    /// The files of the prompts: the session, the text and the files (WI-071).
    prompt_files: Vec<(String, String, Vec<Value>)>,
    /// IDs of projects without a first commit. A worktree session there gets `409`.
    unborn: HashSet<String>,
    /// The bodies of the create calls that made or found a session, in order.
    creates: Vec<Value>,
    /// `client_request_id` to session ID.
    request_ids: HashMap<String, String>,
    /// How the next create call fails.
    fail_create: Option<FailCreate>,
    settings: settings::Settings,
    /// The session marks of the fixture user, by session ID.
    marks: marks::Marks,
    /// The shared panel tabs of the sessions.
    panel_tabs: panel_tabs::PanelTabsState,
    models: models::Models,
    parity: parity::Parity,
    pi_settings: pi_settings::PiSettings,
    extensions: extensions::Extensions,
    executors: executors::Executors,
    updates: updates::Updates,
    links: workspace_links::Links,
    env: env_settings::EnvSettings,
    ssh_keys: ssh_keys::SshKeys,
    dotfiles: dotfiles::Dotfiles,
    terminals: terminal::Terminals,
    /// The `restored_from` value that a restore (`archived: false`) answers with.
    restored_from: Option<String>,
    /// The answer of `GET /sessions/{s}/worktree-status`: ahead, behind and changed files.
    worktree_counts: (u32, u32, u32),
    /// Makes the status endpoint answer `409 status_unavailable`.
    worktree_status_fails: bool,
    /// How many status requests arrived.
    worktree_status_requests: usize,
    /// Plays an old server: no `private_sessions` in the version answer, and `private` on a
    /// create call is ignored.
    no_private_sessions: bool,
}

struct Shared {
    name: String,
    state: Mutex<State_>,
    tx: broadcast::Sender<ServerMsg>,
}

type St = State<Arc<Shared>>;

impl Shared {
    /// False when the session is private and `user` is not its owner.
    fn session_visible(&self, sid: &str, user: u64) -> bool {
        self.state
            .lock()
            .unwrap()
            .sessions
            .iter()
            .find(|x| x["id"] == sid)
            .is_none_or(|x| can_see(x, user))
    }
}

pub struct FixtureServer {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn session_json(n: u64, project: u64, title: &str, status: &str, activity: &str) -> Value {
    json!({"id": id(n), "workspace_id": id(1), "project_id": id(project), "pi_session_id": null,
           "title": title, "cwd": "/ws/projects/app", "worktree": null, "model": "fixture-model",
           "status": status, "trigger": "manual", "schedule_run_id": null, "created_by": null,
           "created_at": "2026-01-01T00:00:00Z", "last_activity_at": activity, "archived_at": null,
           "cost_usd": 0.0123, "tokens_in": 1200, "tokens_out": 340})
}

/// The content of a user message: a string, or blocks when the prompt has images.
fn user_content(text: &str, images: &[Value]) -> Value {
    if images.is_empty() {
        return json!(text);
    }
    let mut blocks = Vec::new();
    if !text.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    blocks.extend(images.iter().cloned());
    json!(blocks)
}

fn user_entry(text: &str) -> Value {
    json!({"type": "message", "message": {"role": "user", "content": text, "timestamp": clock()}})
}

/// Append an entry with an `id` and a `parentId`, like pi does. The id is the position, so a
/// fork (a prefix of the entries) keeps the ids of the source.
fn push_entry(log: &mut Vec<Value>, mut entry: Value) {
    let parent = log.last().map(|e| e["id"].clone());
    entry["id"] = json!(format!("e{}", log.len() + 1));
    entry["parentId"] = parent.unwrap_or(Value::Null);
    log.push(entry);
}

fn assistant_entry(text: &str) -> Value {
    json!({"type": "message", "message": assistant_message(text)})
}

fn assistant_message(text: &str) -> Value {
    json!({"role": "assistant", "content": [{"type": "text", "text": text}],
           "model": "fixture-model", "stopReason": "stop", "timestamp": clock()})
}

const REPLY: &str = "Here is a short plan.\n\n## Steps\n\n- Read the **config** file\n- Run `cargo test`\n- Fix the failing case\n\n```rust\nfn main() {\n    println!(\"hello from the fixture\");\n}\n```\n\nSee [the docs](https://example.invalid/docs) for more. 日本語 and 😀 work too.";

impl FixtureServer {
    /// Start a server on 127.0.0.1. Port 0 picks a free port.
    pub async fn start(name: &str, port: u16) -> Self {
        let (tx, _) = broadcast::channel(1024);
        let mut st = State_ {
            next: 100,
            settings: settings::Settings::new(),
            executors: executors::Executors::seeded(),
            updates: updates::Updates::seeded(),
            ..Default::default()
        };
        st.workspaces = vec![
            json!({"id": id(1), "slug": "demo", "name": format!("{name} workspace"),
            "owner_id": id(900), "runner_state": "running", "runner_image": null,
            "created_at": "2026-01-01T00:00:00Z", "archived_at": null, "my_role": "owner"}),
        ];
        let project = |n: u64, slug: &str| {
            json!({"id": id(n), "workspace_id": id(1), "slug": slug, "name": slug, "git_url": null,
                   "default_branch": "main", "path": format!("/ws/projects/{slug}"),
                   "created_at": "2026-01-01T00:00:00Z", "archived_at": null})
        };
        st.projects = vec![project(1, "app"), project(2, "docs")];
        st.sessions = vec![
            session_json(10, 1, "Fix the build", "idle", "2026-03-01T10:00:00Z"),
            session_json(11, 1, "Long session", "idle", "2026-03-02T10:00:00Z"),
            session_json(12, 2, "Write the guide", "idle", "2026-03-03T10:00:00Z"),
        ];
        // The entries of session 10 have ids, so a side chat of it has a fork point.
        let mut first = Vec::new();
        push_entry(&mut first, user_entry("The build fails. Please look."));
        push_entry(&mut first, assistant_entry(REPLY));
        st.entries.insert(id(10), first);
        let mut long = Vec::new();
        for i in 0..400 {
            push_entry(&mut long, user_entry(&format!("Question {i}")));
            push_entry(
                &mut long,
                assistant_entry(&format!(
                    "Answer {i}. This text is a bit longer, so that the row has more than one line when the window is narrow. `code {i}`"
                )),
            );
        }
        st.entries.insert(id(11), long);
        let shared = Arc::new(Shared {
            name: name.to_owned(),
            state: Mutex::new(st),
            tx,
        });
        let app = Router::new()
            .route("/api/v1/version", get(version))
            .route(
                "/api/v1/workspaces",
                get(workspaces).post(settings::create_workspace),
            )
            .route("/api/v1/workspaces/{ws}", patch(settings::update_workspace))
            .route("/api/v1/workspaces/{ws}/projects", get(projects))
            .route(
                "/api/v1/workspaces/{ws}/sessions",
                get(sessions).post(create_chat),
            )
            .route("/api/v1/projects/{p}/sessions", post(create_session))
            .route("/api/v1/projects/{p}/initial-commit", post(initial_commit))
            .route("/api/v1/projects/{p}/branches", get(branches))
            .route(
                "/api/v1/workspaces/{ws}/attachments",
                post(upload_attachment),
            )
            .route("/api/v1/sessions/{s}/delegates", get(delegates::delegates))
            .route("/api/v1/sessions/{s}/children", get(children::children))
            .route(
                "/api/v1/sessions/{s}/side-chats",
                post(children::create_side_chat),
            )
            .route("/api/v1/sessions/{s}/fork", post(fork::fork_session))
            .route("/api/v1/sessions/{s}/entries", get(entries))
            .route("/api/v1/sessions/{s}/prompt", post(prompt))
            .route("/api/v1/sessions/{s}/prompts", get(session_prompts))
            .route("/api/v1/sessions/{s}/ui-response", post(ui_response))
            .route("/api/v1/sessions/{s}/abort", post(abort))
            .route("/api/v1/sessions/{s}/continue", post(continue_turn))
            .route("/api/v1/sessions/{s}/model", post(set_model))
            .route(
                "/api/v1/sessions/{s}",
                patch(update_session).delete(delete_session),
            )
            .route("/api/v1/auth/login", get(login))
            .route("/api/v1/auth/token", post(token))
            .merge(settings_routes())
            .merge(files_routes())
            .merge(marks::routes())
            .merge(panel_tabs::routes())
            .merge(models::routes())
            .merge(parity::routes())
            .merge(pi_settings::routes())
            .merge(extensions::routes())
            .merge(executors::routes())
            .merge(updates::routes())
            .merge(workspace_links::routes())
            .merge(env_settings::routes())
            .merge(ssh_keys::routes())
            .merge(dotfiles::routes())
            .merge(terminal::routes())
            .route("/api/v1/ws", get(ws_handler))
            .layer(axum::middleware::from_fn_with_state(
                shared.clone(),
                privacy_guard,
            ))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("cannot listen");
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        FixtureServer { addr, shared, task }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The prompts that the server got: `(session ID, text)`.
    pub fn prompts(&self) -> Vec<(String, String)> {
        self.shared.state.lock().unwrap().prompts.clone()
    }

    /// The bodies of the `POST /sessions/{s}/prompt` calls (with `images`), in order. The
    /// session ID is in `session`.
    pub fn prompt_bodies(&self) -> Vec<Value> {
        self.shared.state.lock().unwrap().prompt_bodies.clone()
    }

    /// Set a key of the `settings.json` of the workspace layer (for example `images`).
    pub fn set_workspace_pi_setting(&self, key: &str, value: Value) {
        let mut st = self.shared.state.lock().unwrap();
        let file = st
            .settings
            .files
            .iter_mut()
            .find(|(s, p, _, _)| s == "workspace" && p == "settings.json");
        let mut obj: serde_json::Map<String, Value> = file
            .as_ref()
            .and_then(|(_, _, c, _)| serde_json::from_str(c).ok())
            .unwrap_or_default();
        obj.insert(key.to_owned(), value);
        let content = serde_json::to_string(&obj).unwrap();
        match file {
            Some(f) => {
                f.2 = content;
                f.3 += 1;
            }
            None => {
                st.settings
                    .files
                    .push(("workspace".into(), "settings.json".into(), content, 1))
            }
        }
    }

    /// The open terminals of the fixture: `(terminal ID, cols, rows)` of the last size that a
    /// client sent (or the size at creation).
    pub fn terminals(&self) -> Vec<(String, u16, u16)> {
        self.shared.state.lock().unwrap().terminals.sizes()
    }

    /// Remove all terminals without an exit event (a client that is away misses the end).
    pub fn forget_terminals(&self) {
        self.shared.state.lock().unwrap().terminals.clear();
    }

    /// The shared panel tabs of a session, as the fixture has them.
    pub fn panel_tabs(&self, session: &str) -> perry_protocol::PanelTabs {
        self.shared.state.lock().unwrap().panel_tabs.get(session)
    }

    /// Replace the shared panel tabs of a session, like another user did, and send the event.
    pub fn set_panel_tabs(&self, session: &str, tabs: Vec<perry_protocol::PanelTab>) {
        let event = self
            .shared
            .state
            .lock()
            .unwrap()
            .panel_tabs
            .set(session, tabs);
        if let Some(event) = event {
            let _ = self.shared.tx.send(event);
        }
    }

    /// Like [`FixtureServer::set_panel_tabs`], but no event goes out. A client that does not
    /// know the new revision gets a conflict at its next write.
    pub fn set_panel_tabs_quiet(&self, session: &str, tabs: Vec<perry_protocol::PanelTab>) {
        let _ = self
            .shared
            .state
            .lock()
            .unwrap()
            .panel_tabs
            .set(session, tabs);
    }

    /// The writes of the panel tabs that the fixture took: the session ID and the body.
    pub fn panel_tab_puts(&self) -> Vec<(String, perry_protocol::rest::PutPanelTabs)> {
        self.shared.state.lock().unwrap().panel_tabs.puts.clone()
    }

    /// The bodies of the create calls that reached the fixture, in order.
    pub fn creates(&self) -> Vec<Value> {
        self.shared.state.lock().unwrap().creates.clone()
    }

    /// Make the next create call fail in the given way.
    pub fn fail_next_create(&self, how: FailCreate) {
        self.shared.state.lock().unwrap().fail_create = Some(how);
    }

    /// The bodies of the `POST /sessions/{s}/model` calls, with the session ID as `session`.
    pub fn model_sets(&self) -> Vec<Value> {
        self.shared.state.lock().unwrap().models.sets.clone()
    }

    /// The number of `GET /workspaces/{ws}/pi/settings-schema` calls.
    pub fn pi_schema_requests(&self) -> u32 {
        self.shared
            .state
            .lock()
            .unwrap()
            .pi_settings
            .schema_requests
    }

    /// Make the pi settings schema call answer `501` (an old runner), or work again.
    pub fn set_pi_schema_unsupported(&self, on: bool) {
        self.shared.state.lock().unwrap().pi_settings.unsupported = on;
    }

    /// The number of extension discovery calls.
    pub fn extension_requests(&self) -> u32 {
        self.shared.state.lock().unwrap().extensions.requests
    }

    /// Make the extension discovery answer `501` (an old runner), or work again.
    pub fn set_extensions_unsupported(&self, on: bool) {
        self.shared.state.lock().unwrap().extensions.unsupported = on;
    }

    /// Make the extension discovery answer with this error text (or work again with `None`).
    pub fn set_extensions_failure(&self, text: Option<&str>) {
        self.shared.state.lock().unwrap().extensions.failure = text.map(str::to_owned);
    }

    /// The number of `GET /workspaces/{ws}/models` calls.
    pub fn models_requests(&self) -> u32 {
        self.shared.state.lock().unwrap().models.requests
    }

    /// Make the model list call fail with `502` (or work again).
    pub fn set_models_fail(&self, fail: bool) {
        self.shared.state.lock().unwrap().models.fail = fail;
    }

    /// Name a default model that is not in the list.
    pub fn set_models_missing_default(&self, missing: bool) {
        self.shared.state.lock().unwrap().models.missing_default = missing;
    }

    /// The pi parity calls that reached the fixture: `(call, body)`, for example
    /// `("POST compact", {"instructions": "x"})`.
    pub fn parity_calls(&self) -> Vec<(String, Value)> {
        self.shared.state.lock().unwrap().parity.calls.clone()
    }

    /// Page the entries by `size` (newest first, with `before` as the id of an entry), like a
    /// server with paging. `None`: all entries in one answer.
    pub fn set_entries_page_size(&self, size: Option<usize>) {
        self.shared.state.lock().unwrap().entries_page_size = size;
    }

    /// The `before` cursors of the paged entry requests so far (`None`: the newest page).
    pub fn entries_requests(&self) -> Vec<Option<String>> {
        self.shared.state.lock().unwrap().entries_requests.clone()
    }

    /// The number of transcript entries of a session.
    pub fn entry_count(&self, session: &str) -> usize {
        self.shared
            .state
            .lock()
            .unwrap()
            .entries
            .get(session)
            .map_or(0, Vec::len)
    }

    /// Make `POST /sessions/{s}/reload` answer `409 busy` (or work again).
    pub fn set_reload_busy(&self, busy: bool) {
        self.shared.state.lock().unwrap().parity.reload_busy = busy;
    }

    /// Hold the compaction (the `compaction_end` event waits) or let it end.
    pub fn set_compact_hold(&self, hold: bool) {
        self.shared.state.lock().unwrap().parity.compact_hold = hold;
    }

    /// Stop a session with a turn that a restart stopped (WI-112). `interruption` is the JSON
    /// of the field (`at`, `reason`, `waiting_ui`, `continue_state`).
    pub fn interrupt_session(&self, session: &str, interruption: Value) {
        let mut st = self.shared.state.lock().unwrap();
        if let Some(item) = st.sessions.iter_mut().find(|s| s["id"] == session) {
            item["status"] = json!("stopped");
            item["interruption"] = interruption;
            item["rev"] = json!(item["rev"].as_u64().unwrap_or(0) + 1);
            publish_session(&self.shared, &item.clone());
        }
    }

    /// The IDs of the sessions that got a continue call, in order.
    pub fn continued(&self) -> Vec<String> {
        self.shared.state.lock().unwrap().continued.clone()
    }

    /// The IDs of the sessions that got an abort call.
    pub fn aborted(&self) -> Vec<String> {
        self.shared
            .state
            .lock()
            .unwrap()
            .aborted
            .iter()
            .cloned()
            .collect()
    }

    /// The number of sessions in the fixture.
    /// Play an old server: no private sessions (for tests).
    pub fn set_no_private_sessions(&self, on: bool) {
        self.shared.state.lock().unwrap().no_private_sessions = on;
    }

    pub fn session_count(&self) -> usize {
        self.shared.state.lock().unwrap().sessions.len()
    }

    /// Make project number `n` a project without a first commit (or repair it).
    ///
    /// A worktree session there answers `409 base_not_commit`.
    /// `POST /projects/{p}/initial-commit` repairs it.
    pub fn set_project_unborn(&self, n: u64, unborn: bool) {
        let mut st = self.shared.state.lock().unwrap();
        if unborn {
            st.unborn.insert(id(n));
        } else {
            st.unborn.remove(&id(n));
        }
    }

    /// Set the counts that the worktree status endpoint answers with.
    pub fn set_worktree_counts(&self, ahead: u32, behind: u32, changed_files: u32) {
        self.shared.state.lock().unwrap().worktree_counts = (ahead, behind, changed_files);
    }

    /// Make the worktree status endpoint fail (or answer again).
    pub fn set_worktree_status_fails(&self, fails: bool) {
        self.shared.state.lock().unwrap().worktree_status_fails = fails;
    }

    /// The number of worktree status requests so far.
    pub fn worktree_status_requests(&self) -> usize {
        self.shared.state.lock().unwrap().worktree_status_requests
    }

    /// Make a restore of an archived session answer with this `restored_from` value.
    pub fn set_restored_from(&self, value: Option<&str>) {
        self.shared.state.lock().unwrap().restored_from = value.map(str::to_owned);
    }

    /// True if project number `n` has no first commit.
    pub fn project_is_unborn(&self, n: u64) -> bool {
        self.shared.state.lock().unwrap().unborn.contains(&id(n))
    }

    /// Change the role of the signed-in user in the fixture workspace: `owner`, `editor`,
    /// `viewer`, or `None` for an admin who is not a member.
    pub fn set_role(&self, role: Option<&str>) {
        let mut st = self.shared.state.lock().unwrap();
        st.settings.role = role.map(str::to_owned);
        settings::apply_role(&mut st);
    }

    /// Make the signed-in user an instance admin, or not.
    pub fn set_admin(&self, admin: bool) {
        self.shared.state.lock().unwrap().settings.is_admin = admin;
    }

    /// How many times the runner was recreated through the API.
    pub fn recreate_count(&self) -> u32 {
        self.shared.state.lock().unwrap().settings.recreated
    }

    /// Make config and secret writes answer `x-perry-sync: pending`.
    pub fn set_sync_pending(&self, pending: bool) {
        self.shared.state.lock().unwrap().settings.sync_pending = pending;
    }

    /// The content of a config file. `scope` is `global` or `workspace`.
    pub fn config_file(&self, scope: &str, path: &str) -> Option<String> {
        let st = self.shared.state.lock().unwrap();
        st.settings
            .files
            .iter()
            .find(|(s, p, _, _)| s == scope && p == path)
            .map(|(_, _, c, _)| c.clone())
    }

    /// Change a config file as another user would: new content, revision plus 1. A new path
    /// creates the file.
    pub fn change_config_file(&self, scope: &str, path: &str, content: &str) {
        let mut st = self.shared.state.lock().unwrap();
        let files = &mut st.settings.files;
        match files
            .iter_mut()
            .find(|(s, p, _, _)| s == scope && p == path)
        {
            Some(f) => {
                f.2 = content.to_owned();
                f.3 += 1;
            }
            None => files.push((scope.to_owned(), path.to_owned(), content.to_owned(), 1)),
        }
    }

    /// Change a schedule as another user would: revision plus 1 and a new name.
    /// `n` is the number of the schedule (the fixture has schedule 1).
    pub fn change_schedule(&self, n: u64, name: &str) {
        let sid = id(5000 + n);
        let mut st = self.shared.state.lock().unwrap();
        if let Some(s) = st
            .settings
            .schedules
            .iter_mut()
            .find(|x| x["id"] == sid.as_str())
        {
            s["name"] = json!(name);
            s["revision"] = json!(s["revision"].as_u64().unwrap_or(0) + 1);
        }
    }

    /// Add or update a run of schedule `schedule` and send `schedule_run` to the clients.
    /// A run with `outcome` set is finished.
    pub fn push_run(&self, schedule: u64, run: u64, outcome: Option<&str>) {
        let value = json!({"id": id(7000 + run), "schedule_id": id(5000 + schedule),
            "session_id": null, "planned_at": format!("2026-03-1{run}T03:00:00Z"),
            "started_at": format!("2026-03-1{run}T03:00:01Z"),
            "finished_at": outcome.map(|_| format!("2026-03-1{run}T03:05:00Z")),
            "outcome": outcome});
        {
            let mut st = self.shared.state.lock().unwrap();
            let runs = &mut st.settings.runs;
            match runs.iter_mut().find(|r| r["id"] == value["id"]) {
                Some(r) => *r = value.clone(),
                None => runs.push(value.clone()),
            }
        }
        if let Ok(parsed) = serde_json::from_value(value) {
            let _ = self
                .shared
                .tx
                .send(perry_protocol::client_ws::ServerMsg::ScheduleRun { run: parsed });
        }
    }

    /// The visible names of the workspace secrets. A name that starts with `perry.` is hidden.
    /// The fixture has no accessor that returns a value.
    pub fn secret_names(&self) -> Vec<String> {
        let st = self.shared.state.lock().unwrap();
        st.settings
            .secrets
            .iter()
            .map(|(n, _)| n.clone())
            .filter(|n| !n.starts_with("perry."))
            .collect()
    }

    /// The names of the global secrets.
    pub fn global_secret_names(&self) -> Vec<String> {
        let st = self.shared.state.lock().unwrap();
        st.settings
            .global_secrets
            .iter()
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// `true` if the stored value of a global secret is `value`.
    pub fn global_secret_equals(&self, name: &str, value: &str) -> bool {
        let st = self.shared.state.lock().unwrap();
        st.settings
            .global_secrets
            .iter()
            .any(|(n, v)| n == name && v == value)
    }

    /// Set the ids that the provider models call answers.
    pub fn set_provider_models(&self, ids: &[&str]) {
        self.shared.state.lock().unwrap().settings.provider_models =
            ids.iter().map(|s| (*s).to_owned()).collect();
    }

    /// Make the next provider models call answer `502` with this text.
    pub fn fail_next_provider_models(&self, message: &str) {
        self.shared
            .state
            .lock()
            .unwrap()
            .settings
            .provider_models_error = Some(message.to_owned());
    }

    /// The provider models calls so far: `(base_url, api_key)`.
    pub fn provider_model_calls(&self) -> Vec<(String, Option<String>)> {
        self.shared
            .state
            .lock()
            .unwrap()
            .settings
            .provider_model_calls
            .clone()
    }

    /// `true` if the stored value of a secret is `value`. It does not reveal the value.
    pub fn secret_equals(&self, name: &str, value: &str) -> bool {
        let st = self.shared.state.lock().unwrap();
        st.settings
            .secrets
            .iter()
            .any(|(n, v)| n == name && v == value)
    }

    /// The ID of a fixture session by its number (10, 11 or 12).
    pub fn session_id(n: u64) -> String {
        id(n)
    }

    /// The ID of a fixture workspace by its number (1, or 2 to 20 for `add_other_workspace`).
    pub fn workspace_id(n: u64) -> String {
        id(n)
    }
}

fn settings_routes() -> Router<Arc<Shared>> {
    use settings::*;
    Router::new()
        .route("/api/v1/me", get(me))
        .route("/api/v1/users", get(search_users))
        .route("/api/v1/workspaces/{ws}/recreate", post(recreate))
        .route(
            "/api/v1/workspaces/{ws}/members",
            get(list_members).post(add_member),
        )
        .route(
            "/api/v1/workspaces/{ws}/members/{user}",
            patch(update_member).delete(remove_member),
        )
        .route("/api/v1/workspaces/{ws}/projects", post(create_project))
        .route(
            "/api/v1/projects/{p}",
            patch(update_project).delete(archive_project),
        )
        .route(
            "/api/v1/workspaces/{ws}/schedules",
            get(list_schedules).post(create_schedule),
        )
        .route(
            "/api/v1/schedules/{id}",
            patch(update_schedule).delete(delete_schedule),
        )
        .route("/api/v1/schedules/{id}/run", post(run_now))
        .route("/api/v1/schedules/{id}/runs", get(list_runs))
        .route("/api/v1/config/global/files", get(list_global_files))
        .route(
            "/api/v1/config/global/files/{*path}",
            axum::routing::put(put_global_file).delete(delete_global_file),
        )
        .route(
            "/api/v1/workspaces/{ws}/config/files",
            get(list_workspace_files),
        )
        .route(
            "/api/v1/workspaces/{ws}/config/files/{*path}",
            axum::routing::put(put_workspace_file).delete(delete_workspace_file),
        )
        .route("/api/v1/config/global/secrets", get(list_global_secrets))
        .route(
            "/api/v1/config/global/secrets/{name}",
            axum::routing::put(put_global_secret).delete(delete_global_secret),
        )
        .route(
            "/api/v1/workspaces/{ws}/pi/provider-models",
            post(provider_models),
        )
        .route("/api/v1/workspaces/{ws}/secrets", get(list_secrets))
        .route(
            "/api/v1/workspaces/{ws}/secrets/{name}",
            axum::routing::put(put_secret).delete(delete_secret),
        )
}

fn files_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/sessions/{s}/files", get(files::list))
        .route("/api/v1/sessions/{s}/files/content", get(files::content))
        .route("/api/v1/sessions/{s}/changes", get(files::changes))
        .route("/api/v1/sessions/{s}/changes/diff", get(files::diff))
        .route(
            "/api/v1/sessions/{s}/worktree-status",
            get(files::worktree_status),
        )
}

fn authorized(headers: &HeaderMap) -> bool {
    viewer(headers).is_some()
}

/// The user number of the caller: `ME` for `TOKEN`, 902 for `TOKEN_SECOND`.
fn viewer(headers: &HeaderMap) -> Option<u64> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())?;
    if value == format!("Bearer {TOKEN}") {
        Some(settings::ME)
    } else if value == format!("Bearer {TOKEN_SECOND}") {
        Some(902)
    } else {
        None
    }
}

/// Can this user see the session? A private session is visible to its owner only.
fn can_see(session: &Value, user: u64) -> bool {
    !session["private"].as_bool().unwrap_or(false)
        || session["created_by"].as_str() == Some(id(user).as_str())
}

/// A private session of another user answers 404 on each route of the session, like a
/// session that does not exist (design v10 section 2.2).
async fn privacy_guard(
    State(sh): St,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path().to_owned();
    if let Some(rest) = path.strip_prefix("/api/v1/sessions/") {
        let sid = rest.split('/').next().unwrap_or_default();
        let user = viewer(req.headers());
        let hidden = user.is_some_and(|user| {
            sh.state
                .lock()
                .unwrap()
                .sessions
                .iter()
                .any(|x| x["id"] == sid && !can_see(x, user))
        });
        if hidden {
            return not_found();
        }
    }
    next.run(req).await
}

async fn version(State(sh): St) -> Response {
    let mut body = json!({"service": "perry", "version": "0.1.0", "protocol": 6,
                          "build": "0.1.0+fixture"});
    if !sh.state.lock().unwrap().no_private_sessions {
        body["private_sessions"] = json!(true);
    }
    axum::Json(body).into_response()
}

macro_rules! auth {
    ($headers:expr) => {
        if !authorized(&$headers) {
            return (
                StatusCode::UNAUTHORIZED,
                r#"{"code":"unauthorized","message":"sign in first"}"#,
            )
                .into_response();
        }
    };
}

mod children;
mod delegates;
mod dotfiles;
mod env_settings;
mod executors;
mod extensions;
mod files;
mod fork;
mod links;
mod marks;
mod models;
mod panel_tabs;
mod parity;
mod pi_settings;
mod settings;
mod ssh_keys;
mod terminal;
mod updates;
mod workspace_links;

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        r#"{"code":"not_found","message":"no such session"}"#,
    )
        .into_response()
}

fn list(items: Vec<Value>) -> Response {
    axum::Json(json!({ "items": items })).into_response()
}

async fn workspaces(State(sh): St, h: HeaderMap) -> Response {
    auth!(h);
    list(sh.state.lock().unwrap().workspaces.clone())
}

async fn projects(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    auth!(h);
    let items = sh
        .state
        .lock()
        .unwrap()
        .projects
        .iter()
        .filter(|p| p["workspace_id"] == ws.as_str())
        .cloned()
        .collect();
    list(items)
}

async fn sessions(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    auth!(h);
    if (2..=20).any(|n| ws == id(n) && sh.state.lock().unwrap().links.forbidden.contains(&n)) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({"code": "forbidden", "message": "you cannot view this workspace"})),
        )
            .into_response();
    }
    let user = viewer(&h).unwrap_or_default();
    let items = sh
        .state
        .lock()
        .unwrap()
        .sessions
        .iter()
        .filter(|p| p["workspace_id"] == ws.as_str())
        .filter(|p| can_see(p, user))
        .filter(|p| delegates::in_list(p, &query))
        .cloned()
        .collect();
    list(items)
}

async fn entries(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    let entries = st.entries.get(&s).cloned().unwrap_or_default();
    let mut body = json!({"entries": entries, "cursor": "c"});
    let paged = q.get("paged").is_some_and(|v| v == "true") || q.contains_key("before");
    if let (Some(size), true, false) = (st.entries_page_size, paged, q.contains_key("since")) {
        st.entries_requests.push(q.get("before").cloned());
        let end = match q.get("before") {
            None => entries.len(),
            Some(before) => entries
                .iter()
                .position(|e| e["id"] == before.as_str())
                .unwrap_or(0),
        };
        let start = end.saturating_sub(size);
        body["entries"] = json!(entries[start..end]);
        body["paged"] = json!(true);
        body["next_before"] = if start > 0 {
            entries[start]["id"].clone()
        } else {
            Value::Null
        };
    }
    axum::Json(body).into_response()
}

fn publish_session(sh: &Shared, session: &Value) {
    if let Ok(session) = serde_json::from_value(session.clone()) {
        let _ = sh.tx.send(ServerMsg::SessionUpdated { session });
    }
}

fn set_status(sh: &Shared, sid: &str, status: &str) {
    let updated = {
        let mut st = sh.state.lock().unwrap();
        st.sessions.iter_mut().find(|x| x["id"] == sid).map(|s| {
            s["status"] = json!(status);
            s.clone()
        })
    };
    if let Some(s) = updated {
        publish_session(sh, &s);
    }
}

fn emit(sh: &Shared, sid: &str, event: Value) {
    let seq = {
        let mut st = sh.state.lock().unwrap();
        let log = st.events.entry(sid.to_owned()).or_default();
        let seq = log.last().map_or(1, |(s, _)| s + 1);
        log.push((seq, event.clone()));
        if log.len() > RING {
            log.remove(0);
        }
        seq
    };
    if let Ok(session_id) = sid.parse() {
        let _ = sh.tx.send(ServerMsg::SessionEvent {
            session_id,
            epoch: Some(FIXTURE_EPOCH.to_owned()),
            seq,
            event,
        });
    }
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn is_aborted(sh: &Shared, sid: &str) -> bool {
    sh.state.lock().unwrap().aborted.contains(sid)
}

/// The scripted agent turn.
async fn run_turn(sh: Arc<Shared>, sid: String, text: String) {
    run_turn_with(sh, sid, text, Vec::new()).await;
}

/// A turn whose user message has images (`{"type": "image", "data", "mimeType"}` blocks, as
/// pi stores them).
async fn run_turn_with(sh: Arc<Shared>, sid: String, text: String, images: Vec<Value>) {
    sh.state.lock().unwrap().aborted.remove(&sid);
    marks::bump(&sh, &sid, marks::Activity::Prompt);
    set_status(&sh, &sid, "running");
    emit(&sh, &sid, json!({"type": "agent_start"}));
    emit(
        &sh,
        &sid,
        json!({"type": "message_end",
        "message": {"role": "user", "content": user_content(&text, &images), "timestamp": clock()}}),
    );
    // Real pi lists the custom messages of the run in `agent_end`.
    let customs = links::after_user_message(&sh, &sid);
    let wants_tool = text.contains("tool");
    let wants_ask = text.contains("ask");
    let wants_password = text.contains("passphrase");
    let wants_delegate = text.contains("delegate");
    let mut reply = format!("You said: {text}\n\n");
    if !images.is_empty() {
        reply.push_str(&format!("I got {} image(s).\n\n", images.len()));
    }
    stream_text(&sh, &sid, &mut reply, REPLY).await;
    if wants_tool && !is_aborted(&sh, &sid) {
        emit(
            &sh,
            &sid,
            json!({"type": "message_end", "message": {"role": "assistant",
            "content": [{"type": "text", "text": reply},
                {"type": "toolCall", "id": "call-1", "name": "bash", "arguments": {"command": "ls -la"}}],
            "model": "fixture-model", "stopReason": "toolUse", "timestamp": clock()}}),
        );
        emit(
            &sh,
            &sid,
            json!({"type": "tool_execution_start", "toolCallId": "call-1",
            "toolName": "bash", "args": {"command": "ls -la"}}),
        );
        pause(400).await;
        emit(
            &sh,
            &sid,
            json!({"type": "tool_execution_update", "toolCallId": "call-1",
            "toolName": "bash", "args": {"command": "ls -la"}, "partialResult": "total 8\n"}),
        );
        pause(400).await;
        emit(
            &sh,
            &sid,
            json!({"type": "tool_execution_end", "toolCallId": "call-1",
            "toolName": "bash", "result": "total 8\ndrwxr-xr-x  3 user  staff  96 Mar  1 build\n-rw-r--r--  1 user  staff  12 Mar  1 Cargo.toml\n",
            "isError": false}),
        );
        emit(
            &sh,
            &sid,
            json!({"type": "message_end", "message": {"role": "toolResult",
            "toolCallId": "call-1", "toolName": "bash",
            "content": [{"type": "text", "text": "total 8\ndrwxr-xr-x  3 user  staff  96 Mar  1 build\n-rw-r--r--  1 user  staff  12 Mar  1 Cargo.toml\n"}],
            "isError": false, "timestamp": clock()}}),
        );
        reply = String::new();
    }
    if text.contains("run_on") && !is_aborted(&sh, &sid) {
        executors::run_tool_calls(&sh, &sid).await;
        reply = String::new();
    }
    if wants_delegate && !is_aborted(&sh, &sid) {
        delegates::run_tool_call(&sh, &sid, "Check the build logs and report.").await;
        reply = String::new();
    }
    let mut ask_result = None;
    if wants_ask && !is_aborted(&sh, &sid) {
        let (tx, rx) = oneshot::channel();
        let req_id = format!("req-{}", clock() as u64);
        sh.state.lock().unwrap().pending.insert(sid.clone(), tx);
        marks::bump(&sh, &sid, marks::Activity::UiRequest);
        set_status(&sh, &sid, "waiting_ui");
        if let Ok(session_id) = sid.parse() {
            let _ = sh.tx.send(ServerMsg::UiRequest {
                session_id,
                request: json!({"type": "extension_ui_request", "id": req_id, "method": "confirm",
                    "title": "Run the build?", "message": "The agent wants to run `rm -rf build`."}),
            });
        }
        // Wait for the answer, or for an abort.
        let answer = tokio::select! {
            a = rx => a.ok(),
            _ = async { while !is_aborted(&sh, &sid) { pause(50).await } } => None,
        };
        sh.state.lock().unwrap().pending.remove(&sid);
        if let Ok(session_id) = sid.parse() {
            let _ = sh.tx.send(ServerMsg::UiResolved {
                session_id,
                request_id: req_id,
            });
        }
        set_status(&sh, &sid, "running");
        ask_result = answer;
    }
    // A password dialog (design v11 section 3.3). The answer is never echoed.
    let mut password_result = None;
    if wants_password && !is_aborted(&sh, &sid) {
        let (tx, rx) = oneshot::channel();
        let req_id = format!("perry-confirm-{}", clock() as u64);
        sh.state.lock().unwrap().pending.insert(sid.clone(), tx);
        marks::bump(&sh, &sid, marks::Activity::UiRequest);
        set_status(&sh, &sid, "waiting_ui");
        if let Ok(session_id) = sid.parse() {
            let _ = sh.tx.send(ServerMsg::UiRequest {
                session_id,
                request: json!({"type": "extension_ui_request", "id": req_id, "method": "input",
                    "title": "Passphrase for SSH key \"deploy\"",
                    "message": "ssh needs the passphrase of this key.",
                    "placeholder": "", "password": true}),
            });
        }
        let answer = tokio::select! {
            a = rx => a.ok(),
            _ = async { while !is_aborted(&sh, &sid) { pause(50).await } } => None,
        };
        sh.state.lock().unwrap().pending.remove(&sid);
        if let Ok(session_id) = sid.parse() {
            let _ = sh.tx.send(ServerMsg::UiResolved {
                session_id,
                request_id: req_id,
            });
        }
        set_status(&sh, &sid, "running");
        if let Some(a) = &answer {
            ssh_keys::keep_unlock_answer(&sh, a);
        }
        password_result = answer;
    }
    if let Some(a) = password_result {
        let text = if a["value"].is_string() {
            "The passphrase arrived."
        } else {
            "The passphrase dialog was cancelled."
        };
        stream_text(&sh, &sid, &mut reply, text).await;
    }
    if let Some(a) = ask_result {
        let yes = a["confirmed"] == json!(true);
        stream_text(
            &sh,
            &sid,
            &mut reply,
            if yes {
                "You said yes."
            } else {
                "You said no or cancelled."
            },
        )
        .await;
    }
    if is_aborted(&sh, &sid) {
        reply.push_str("\n\n(aborted)");
    }
    if !reply.is_empty() {
        emit(
            &sh,
            &sid,
            json!({"type": "message_end", "message": assistant_message(&reply)}),
        );
    }
    emit(&sh, &sid, json!({"type": "agent_end", "messages": customs}));
    marks::bump(&sh, &sid, marks::Activity::RunEnd);
    // Keep the transcript for a later open.
    {
        let mut st = sh.state.lock().unwrap();
        let log = st.entries.entry(sid.clone()).or_default();
        push_entry(log, user_entry(&text));
        if !reply.is_empty() {
            push_entry(log, assistant_entry(&reply));
        }
    }
    parity::after_turn(&sh, &sid, &text);
    set_status(&sh, &sid, "idle");
}

/// Stream `text` word by word, and append it to `into`.
async fn stream_text(sh: &Arc<Shared>, sid: &str, into: &mut String, text: &str) {
    emit(
        sh,
        sid,
        json!({"type": "message_start", "message": {"role": "assistant", "content": [],
        "model": "fixture-model", "stopReason": "stop", "timestamp": clock()}}),
    );
    let mut first = true;
    for word in text.split_inclusive(' ') {
        if is_aborted(sh, sid) {
            break;
        }
        emit(
            sh,
            sid,
            json!({"type": "message_update",
            "assistantMessageEvent": {"type": if first { "text_start" } else { "text_delta" }, "delta": ""}}),
        );
        first = false;
        emit(
            sh,
            sid,
            json!({"type": "message_update",
            "assistantMessageEvent": {"type": "text_delta", "delta": word}}),
        );
        into.push_str(word);
        pause(30).await;
    }
}

async fn prompt(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut text = req["text"].as_str().unwrap_or("").to_owned();
    if let Some(refused) = links::before_prompt(&sh, &s, &req) {
        return refused;
    }
    // The files of the prompt: the text gets the block of the server.
    let files: Vec<Value> = {
        let st = sh.state.lock().unwrap();
        req["attachments"]
            .as_array()
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| st.attachments.iter().find(|a| a["id"] == *id).cloned())
                    .collect()
            })
            .unwrap_or_default()
    };
    if !files.is_empty() {
        let mut out = String::new();
        if !text.trim().is_empty() {
            out = format!("{}\n\n", text.trim_end());
        }
        out.push_str("Attached files:");
        for f in &files {
            out.push_str(&format!(
                "\n- {} (name: {}, {} bytes, {})",
                f["path"].as_str().unwrap_or(""),
                f["name"].as_str().unwrap_or(""),
                f["size"],
                f["mime"].as_str().unwrap_or("")
            ));
        }
        text = out;
        sh.state
            .lock()
            .unwrap()
            .prompt_files
            .push((s.clone(), text.clone(), files));
    }
    children::name_side_chat(&sh, &s, &text);
    let running = {
        let mut st = sh.state.lock().unwrap();
        st.prompts.push((s.clone(), text.clone()));
        let mut body = req.clone();
        body["session"] = json!(s);
        st.prompt_bodies.push(body);
        st.sessions
            .iter()
            .find(|x| x["id"] == s.as_str())
            .map(|x| x["status"] != "idle")
    };
    match running {
        None => return not_found(),
        Some(false) => {
            let images = prompt_images(&req);
            tokio::spawn(run_turn_with(sh.clone(), s, text, images));
        }
        // A busy session takes the text as a queued message (the parity module keeps the queue).
        Some(true) => parity::queue_prompt(&sh, &s, &req),
    }
    axum::Json(json!({})).into_response()
}

/// The `images` of a prompt body as pi image blocks.
fn prompt_images(req: &Value) -> Vec<Value> {
    req["images"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|i| json!({"type": "image", "data": i["data"], "mimeType": i["mime_type"]}))
                .collect()
        })
        .unwrap_or_default()
}

/// `GET /sessions/{s}/prompts`: the prompts that this session got through `POST .../prompt`,
/// all from the fixture user.
async fn session_prompts(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    let items = st
        .prompts
        .iter()
        .filter(|(sid, _)| *sid == s)
        .map(|(_, text)| {
            let files: Vec<Value> = st
                .prompt_files
                .iter()
                .filter(|(sid, t, _)| *sid == s && t == text)
                .flat_map(|(_, _, f)| f.clone())
                .collect();
            let mut item = json!({"user_id": id(900), "display_name": "Fixture user",
                   "kind": "prompt", "sent_at": "2026-01-01T00:00:00Z", "text": text});
            if !files.is_empty() {
                item["attachments"] = json!(files);
            }
            item
        })
        .collect();
    list(items)
}

/// `POST /sessions/{s}/continue`: the session runs again and the record of the loss goes away.
async fn continue_turn(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    st.continued.push(s.clone());
    if let Some(item) = st.sessions.iter_mut().find(|x| x["id"] == s.as_str()) {
        item["status"] = json!("idle");
        item.as_object_mut().unwrap().remove("interruption");
        item["rev"] = json!(item["rev"].as_u64().unwrap_or(0) + 1);
        publish_session(&sh, &item.clone());
    }
    axum::Json(json!({})).into_response()
}

async fn abort(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(h);
    sh.state.lock().unwrap().aborted.insert(s);
    axum::Json(json!({})).into_response()
}

async fn ui_response(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let sender = sh.state.lock().unwrap().pending.remove(&s);
    match sender {
        Some(tx) => {
            let _ = tx.send(req);
            axum::Json(json!({})).into_response()
        }
        None => (
            StatusCode::CONFLICT,
            r#"{"code":"conflict","message":"no request waits for an answer"}"#,
        )
            .into_response(),
    }
}

async fn set_model(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let updated = {
        let mut st = sh.state.lock().unwrap();
        let mut body = req.clone();
        body["session"] = json!(s);
        st.models.sets.push(body);
        st.sessions
            .iter_mut()
            .find(|x| x["id"] == s.as_str())
            .map(|x| {
                x["model"] = req["model_id"].clone();
                x.clone()
            })
    };
    match updated {
        Some(session) => {
            publish_session(&sh, &session);
            axum::Json(session).into_response()
        }
        None => not_found(),
    }
}

/// `DELETE /sessions/{s}`: remove an archived session and its children. A session that is not
/// archived answers 409, as the server does.
async fn delete_session(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    let Some(row) = st.sessions.iter().find(|x| x["id"] == s.as_str()) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"error": "not_found"})),
        )
            .into_response();
    };
    if row["archived_at"].is_null() {
        return children::conflict("archive the session before you delete it");
    }
    st.sessions
        .retain(|x| x["id"] != s.as_str() && x["parent_session_id"] != s.as_str());
    axum::Json(json!({})).into_response()
}

async fn update_session(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    // An archive is final (the rule of the server).
    if req["archived"] == json!(false) {
        return children::archived_final_response();
    }
    let user = viewer(&h).unwrap_or_default();
    let (updated, restored_from) = {
        let mut st = sh.state.lock().unwrap();
        let restored_from = st.restored_from.clone();
        // `private: false` makes a private session shared. Only the owner can do it, and the
        // children follow (design v10 section 2.2).
        if req["private"] == json!(false) {
            let owner = st.sessions.iter().find(|x| x["id"] == s.as_str()).map(|x| {
                (
                    x["private"].as_bool().unwrap_or(false),
                    x["created_by"] == id(user).as_str(),
                )
            });
            match owner {
                Some((true, false)) => {
                    return (
                        StatusCode::FORBIDDEN,
                        axum::Json(
                            json!({"code": "forbidden", "message": "only the owner can do this"}),
                        ),
                    )
                        .into_response();
                }
                Some((true, true)) => {
                    let mut changed = Vec::new();
                    for x in st.sessions.iter_mut() {
                        if x["id"] == s.as_str() || x["parent_session_id"] == s.as_str() {
                            x["private"] = json!(false);
                            x["rev"] = json!(x["rev"].as_u64().unwrap_or(0) + 1);
                            changed.push(x.clone());
                        }
                    }
                    drop(st);
                    for x in changed.iter().filter(|x| x["id"] != s.as_str()) {
                        publish_session(&sh, x);
                    }
                    st = sh.state.lock().unwrap();
                }
                _ => {}
            }
        }
        let updated = st
            .sessions
            .iter_mut()
            .find(|x| x["id"] == s.as_str())
            .map(|x| {
                if let Some(t) = req["title"].as_str() {
                    x["title"] = if t.is_empty() { Value::Null } else { json!(t) };
                }
                match req["archived"].as_bool() {
                    Some(true) => x["archived_at"] = json!("2026-07-01T00:00:00Z"),
                    Some(false) => x["archived_at"] = Value::Null,
                    None => {}
                }
                x.clone()
            });
        (updated, restored_from)
    };
    match updated {
        Some(session) => {
            let mut session = session;
            if req["archived"] == json!(true) && session["parent_session_id"].is_null() {
                // The archive of a parent archives its children, so its count goes to 0.
                children::archive_children(&sh, &s);
                children::refresh_parent(&sh, &s);
                let st = sh.state.lock().unwrap();
                if let Some(now) = st.sessions.iter().find(|x| x["id"] == s.as_str()) {
                    session = now.clone();
                }
            }
            publish_session(&sh, &session);
            // A child that is archived or restored changes the count of its parent.
            if let Some(parent) = session["parent_session_id"].as_str() {
                children::refresh_parent(&sh, parent);
            }
            let mut out = session;
            // A restore of a worktree session says where the branch came from.
            if req["archived"] == json!(false)
                && let Some(from) = restored_from
            {
                out["restored_from"] = json!(from);
            }
            axum::Json(out).into_response()
        }
        None => not_found(),
    }
}

async fn create_session(
    State(sh): St,
    h: HeaderMap,
    Path(p): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let user = viewer(&h).unwrap_or_default();
    create(sh, Some(p), req, user).await
}

/// `POST /workspaces/{ws}/sessions`: a chat, a session without a project.
async fn create_chat(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    if ws != id(1) {
        return not_found();
    }
    let user = viewer(&h).unwrap_or_default();
    create(sh, None, req, user).await
}

/// The create of a project session (`project` is set) or of a chat (`None`).
async fn create(sh: Arc<Shared>, project: Option<String>, req: Value, user: u64) -> Response {
    let (session, text, fail) = {
        let mut st = sh.state.lock().unwrap();
        if let Some(p) = &project
            && !st.projects.iter().any(|x| x["id"] == p.as_str())
        {
            return not_found();
        }
        let fail = st.fail_create.take();
        if fail == Some(FailCreate::Before) {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        // A repeated `client_request_id` returns the same session and runs no prompt.
        if let Some(rid) = req["client_request_id"].as_str()
            && let Some(sid) = st.request_ids.get(rid)
            && let Some(found) = st.sessions.iter().find(|x| x["id"] == sid.as_str())
        {
            let found = found.clone();
            st.creates.push(req.clone());
            return axum::Json(found).into_response();
        }
        if req["mode"] == "worktree"
            && let Some(p) = &project
            && st.unborn.contains(p)
        {
            return (
                StatusCode::CONFLICT,
                [("content-type", "application/json")],
                r#"{"code":"base_not_commit","message":"base \"main\" does not name a commit"}"#,
            )
                .into_response();
        }
        st.next += 1;
        let n = st.next;
        let mut session = session_json(
            n,
            0,
            req["title"].as_str().unwrap_or(""),
            "idle",
            "2026-06-01T00:00:00Z",
        );
        session["project_id"] = json!(project);
        session["created_by"] = json!(id(user));
        if req["private"] == json!(true) && !st.no_private_sessions {
            session["private"] = json!(true);
        }
        if project.is_none() {
            session["cwd"] = json!(format!("/ws/chats/s-{n}"));
        }
        if req["title"].as_str().is_none_or(str::is_empty) {
            session["title"] = Value::Null;
        }
        if let Some(m) = req["model"].as_str() {
            session["model"] = json!(m);
        }
        if req["mode"] == "worktree"
            && let Some(p) = &project
        {
            let base = req["base_branch"].as_str().unwrap_or("main");
            session["worktree"] = json!({"id": id(n + 5000), "project_id": p,
                "path": format!("/ws/worktrees/s{n}"), "branch": format!("perry/s{n}"),
                "base_branch": base, "created_at": "2026-06-01T00:00:00Z", "removed_at": null});
        }
        st.sessions.push(session.clone());
        st.creates.push(req.clone());
        if let Some(rid) = req["client_request_id"].as_str() {
            st.request_ids
                .insert(rid.to_owned(), session["id"].as_str().unwrap().to_owned());
        }
        (session, req["prompt"].as_str().map(str::to_owned), fail)
    };
    publish_session(&sh, &session);
    if fail == Some(FailCreate::LostAnswer) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if fail == Some(FailCreate::PromptError) {
        let mut body = session;
        body["prompt_error"] = json!("the agent did not take the prompt");
        return axum::Json(body).into_response();
    }
    if let Some(text) = text {
        tokio::spawn(run_turn(
            sh.clone(),
            session["id"].as_str().unwrap().to_owned(),
            text,
        ));
    }
    axum::Json(session).into_response()
}

/// `POST /workspaces/{ws}/attachments?name=&mime=`: keep the file data of the answer.
async fn upload_attachment(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    auth!(h);
    let Some(name) = q.get("name").filter(|n| !n.is_empty()) else {
        return (
            StatusCode::BAD_REQUEST,
            [("content-type", "application/json")],
            r#"{"code":"invalid_request","message":"name is required"}"#,
        )
            .into_response();
    };
    let mut st = sh.state.lock().unwrap();
    let id = format!("00000000-0000-7000-8000-{:012}", st.attachments.len() + 1);
    let info = json!({
        "id": id,
        "name": name,
        "size": body.len(),
        "mime": q.get("mime").cloned().unwrap_or_else(|| "application/octet-stream".to_owned()),
        "path": format!("/ws/.perry/attachments/{id}/{name}"),
    });
    let _ = ws;
    st.attachments.push(info.clone());
    (StatusCode::CREATED, axum::Json(info)).into_response()
}

/// The branches of a project: `main`, two feature branches and one remote branch. `q` filters.
async fn branches(
    State(sh): St,
    h: HeaderMap,
    Path(p): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    if !st.projects.iter().any(|x| x["id"] == p.as_str()) {
        return not_found();
    }
    let needle = q.get("q").map(|t| t.to_lowercase()).unwrap_or_default();
    let limit = q
        .get("limit")
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(50)
        .min(50);
    let items: Vec<Value> = ["main", "feature/login", "feature/logout", "origin/release"]
        .iter()
        .filter(|n| n.to_lowercase().contains(&needle))
        .take(limit)
        .map(|n| json!({"name": n, "remote": n.contains('/') && n.starts_with("origin/")}))
        .collect();
    axum::Json(json!({ "items": items })).into_response()
}

async fn initial_commit(State(sh): St, h: HeaderMap, Path(p): Path<String>) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !st.projects.iter().any(|x| x["id"] == p.as_str()) {
        return not_found();
    }
    let created = st.unborn.remove(&p);
    axum::Json(json!({ "created": created })).into_response()
}

#[derive(serde::Deserialize)]
struct LoginQ {
    client: String,
    redirect: String,
    state: String,
}

async fn login(Query(q): Query<LoginQ>) -> Response {
    if q.client != "desktop" {
        return StatusCode::BAD_REQUEST.into_response();
    }
    Response::builder()
        .status(StatusCode::FOUND)
        .header(
            header::LOCATION,
            format!("{}?code=one-time&state={}", q.redirect, q.state),
        )
        .body(Body::empty())
        .unwrap()
}

async fn token(axum::Json(req): axum::Json<Value>) -> Response {
    if req["code"] != "one-time" {
        return (
            StatusCode::BAD_REQUEST,
            r#"{"code":"invalid_code","message":"bad code"}"#,
        )
            .into_response();
    }
    axum::Json(json!({"token": TOKEN, "expires_at": null,
        "user": {"id": id(900), "email": null, "display_name": "Fixture user", "is_admin": false,
                 "created_at": "2026-01-01T00:00:00Z", "last_seen_at": null}}))
    .into_response()
}

async fn ws_handler(State(sh): St, h: HeaderMap, ws: WebSocketUpgrade) -> Response {
    auth!(h);
    let user = viewer(&h).unwrap_or_default();
    ws.on_upgrade(move |socket| serve_ws(sh, socket, user))
}

/// Removes the fit sizes of a connection when it ends.
struct FitGuard {
    shared: Arc<Shared>,
    conn: u64,
}

impl Drop for FitGuard {
    fn drop(&mut self) {
        terminal::forget_fit(&self.shared, self.conn, None);
    }
}

async fn serve_ws(sh: Arc<Shared>, mut socket: WebSocket, user: u64) {
    tracing::debug!("{}: client connected", sh.name);
    let mut rx = sh.tx.subscribe();
    let mut topics: HashSet<String> = HashSet::new();
    static CONNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let conn = CONNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _fits = FitGuard {
        shared: sh.clone(),
        conn,
    };
    loop {
        let mut out: Vec<ServerMsg> = Vec::new();
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else { return };
                let Message::Text(text) = msg else { continue };
                let Ok(msg) = serde_json::from_str::<ClientMsg>(text.as_str()) else { continue };
                match msg {
                    ClientMsg::Subscribe { topics: t } => {
                        // A private session of another user has no topic for this user.
                        topics.extend(t.iter().map(|t| t.to_string()).filter(|t| {
                            t.strip_prefix("session:")
                                .is_none_or(|sid| sh.session_visible(sid, user))
                        }));
                        for topic in &t {
                            if let perry_protocol::Topic::Terminal(id) = topic
                                && let Some(replay) = terminal::replay(&sh, *id)
                            {
                                out.push(replay);
                            }
                        }
                    }
                    ClientMsg::TerminalInput { terminal_id, data } => {
                        if let Some(bytes) = perry_protocol::terminal::decode(&data) {
                            terminal::input(&sh, terminal_id, &bytes);
                        }
                    }
                    ClientMsg::TerminalResize { terminal_id, cols, rows } => {
                        if topics.contains(&format!("terminal:{terminal_id}")) {
                            terminal::resize(&sh, conn, terminal_id, cols, rows);
                        }
                    }
                    ClientMsg::TerminalHidden { terminal_id } => {
                        terminal::forget_fit(&sh, conn, Some(terminal_id));
                    }
                    ClientMsg::Unsubscribe { topics: t } => {
                        for t in t {
                            topics.remove(&t.to_string());
                            if let perry_protocol::Topic::Terminal(id) = &t {
                                terminal::forget_fit(&sh, conn, Some(*id));
                            }
                        }
                    }
                    ClientMsg::Ping => out.push(ServerMsg::Pong),
                    ClientMsg::Resync { session_id, .. }
                        if !sh.session_visible(&session_id.to_string(), user) => {}
                    ClientMsg::Resync { session_id, last_seq, .. } => {
                        let st = sh.state.lock().unwrap();
                        let log = st.events.get(&session_id.to_string()).cloned().unwrap_or_default();
                        let newest = log.last().map_or(0, |(s, _)| *s);
                        let oldest = log.first().map_or(1, |(s, _)| *s);
                        if oldest <= last_seq + 1 {
                            for (seq, event) in log.into_iter().filter(|(s, _)| *s > last_seq) {
                                out.push(ServerMsg::SessionEvent { session_id, epoch: Some(FIXTURE_EPOCH.to_owned()), seq, event });
                            }
                            out.push(ServerMsg::ResyncResult { session_id, epoch: Some(FIXTURE_EPOCH.to_owned()), status: ResyncStatus::Replayed, last_seq: newest });
                        } else {
                            out.push(ServerMsg::ResyncResult { session_id, epoch: Some(FIXTURE_EPOCH.to_owned()), status: ResyncStatus::Gap, last_seq: newest });
                        }
                    }
                }
            }
            push = rx.recv() => match push {
                Err(broadcast::error::RecvError::Closed) => return,
                Err(_) => continue,
                Ok(ServerMsg::SessionEvent { session_id, .. })
                    if !topics.contains(&format!("session:{session_id}"))
                        || !sh.session_visible(&session_id.to_string(), user) => {}
                Ok(ServerMsg::SessionUpdated { session })
                    if session.private && session.created_by.map(|u| u.to_string()) != Some(id(user)) => {}
                Ok(ServerMsg::TerminalOutput { terminal_id, .. }
                    | ServerMsg::TerminalResized { terminal_id, .. }
                    | ServerMsg::TerminalExited { terminal_id, .. })
                    if !topics.contains(&format!("terminal:{terminal_id}")) => {}
                Ok(other) => out.push(other),
            },
        }
        // Workspace pushes and session updates go to every client. Events go to subscribers.
        for msg in out {
            let Ok(text) = serde_json::to_string(&msg) else {
                continue;
            };
            if socket.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
    }
}
