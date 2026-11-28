//! The real [`RunnerClient`]: one `perry_runner::client` connection for each workspace.
//!
//! Rules:
//!
//! - A request that can start work (`start_session`, `rpc`, `git`, `write_layers`) calls
//!   `WorkspaceHost::ensure_running` first. It then connects to the endpoint, or reuses the
//!   connection when the endpoint did not change. A changed endpoint replaces the connection.
//! - `stop_session`, `ui_response` and `resync` use an existing connection only. They never
//!   start a runner. Without a connection they fail with `Unavailable`.
//! - The client reconnects on its own with a capped backoff. A request that a disconnect
//!   or a timeout interrupts fails with `RunnerError::Timeout` (outcome unknown). The pool
//!   never repeats a request.
//! - One pump task for each connection reads the `ClientEvent`s. Live events, state changes
//!   and UI requests go to [`RunnerClient::events`] (and from there to the hub and the
//!   `sessions` index). Replayed events of an automatic resync (after a reconnect) are
//!   live events too. They arrive in `seq` order.
//! - `SessionUnknown` (the runner restarted) marks the session `stopped` in the index. The
//!   next prompt then starts it again from the pi session file.
//! - `resync` uses `RunnerClient::replay`: the events come in the answer, not on the event
//!   channel.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::rest::UiResponse;
use perry_protocol::runner::{GitOp, GitResult, LayerFile};
use perry_protocol::{SessionId, SessionStatus, WorkspaceId};
use perry_runner::client::{
    ClientConfig, ClientError, ClientEvent, ConnectionState, RunnerClient as Client,
};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};

use super::host::WorkspaceHost;
use crate::api::runner::{
    ReplayedEvent, ResyncOutcome, RunnerClient, RunnerError, RunnerEvent, SessionStarted,
    StartSession,
};
use crate::db::{self, Db, SessionFilter, UpdateSession};
use crate::docker::RunnerEndpoint;

/// The least time between two `last_activity_at` writes for one session.
const ACTIVITY_WRITE_EVERY: Duration = Duration::from_secs(15);

/// Capacity of the live event broadcast channel.
const EVENT_CHANNEL: usize = 4096;

/// Called when a runner connection is up. This is the place for work that must happen on
/// each connect, for example the push of the config layers (`layers::push_workspace`).
///
/// - First connect of a client: the pool awaits the hook in the request that made the
///   client, before that request goes on. A request of the same workspace that arrives
///   at the same moment can run before the hook ends.
/// - Reconnect of a client (the runner restarted or the network broke): the pool runs the
///   hook in a new task when the `Connected` event arrives.
///
/// `runner` is the pool itself, as `api::RunnerClient`. A failure is logged only.
#[async_trait]
pub trait RunnerConnectHook: Send + Sync + 'static {
    async fn connected(&self, workspace: WorkspaceId, runner: Arc<dyn RunnerClient>);
}

/// A change of the client settings. Tests use it to shorten the timeouts.
pub type ClientTweak = Arc<dyn Fn(&mut ClientConfig) + Send + Sync>;

struct Entry {
    client: Client,
    endpoint: RunnerEndpoint,
}

type Slot = Arc<AsyncMutex<Option<Entry>>>;

pub struct RunnerPool {
    host: Arc<dyn WorkspaceHost>,
    db: Db,
    slots: Mutex<HashMap<WorkspaceId, Slot>>,
    events: broadcast::Sender<RunnerEvent>,
    tweak: Option<ClientTweak>,
    connect_timeout: Duration,
    on_connect: Option<Arc<dyn RunnerConnectHook>>,
    me: std::sync::Weak<RunnerPool>,
}

fn map_err(err: ClientError) -> RunnerError {
    match err {
        ClientError::NotConnected | ClientError::Closed => {
            RunnerError::Unavailable(err.to_string())
        }
        ClientError::Disconnected | ClientError::Timeout => RunnerError::Timeout,
        ClientError::Remote { code, message } => RunnerError::Rejected { code, message },
        ClientError::UnexpectedResponse => RunnerError::Rejected {
            code: "unexpected_response".to_owned(),
            message: err.to_string(),
        },
    }
}

impl RunnerPool {
    pub fn new(
        host: Arc<dyn WorkspaceHost>,
        db: Db,
        tweak: Option<ClientTweak>,
        on_connect: Option<Arc<dyn RunnerConnectHook>>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            host,
            db,
            slots: Mutex::new(HashMap::new()),
            events: broadcast::channel(EVENT_CHANNEL).0,
            tweak,
            connect_timeout: Duration::from_secs(10),
            on_connect,
            me: me.clone(),
        })
    }

    /// Run the connect hook for a workspace.
    async fn run_connect_hook(&self, ws: WorkspaceId) {
        if let (Some(hook), Some(me)) = (&self.on_connect, self.me.upgrade()) {
            hook.connected(ws, me).await;
        }
    }

    fn slot(&self, ws: WorkspaceId) -> Slot {
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(ws)
            .or_default()
            .clone()
    }

    fn client_config(&self, endpoint: &RunnerEndpoint) -> ClientConfig {
        let mut config = ClientConfig::new(endpoint.url.clone(), endpoint.token.clone());
        if let Some(tweak) = &self.tweak {
            tweak(&mut config);
        }
        config
    }

    /// Start the runner if needed and return a connected client.
    async fn client(&self, ws: WorkspaceId) -> Result<Client, RunnerError> {
        let id = ws.to_string();
        let endpoint = self
            .host
            .ensure_running(&id)
            .await
            .map_err(|e| RunnerError::Unavailable(e.to_string()))?;
        self.host.record_activity(&id);
        self.attach(ws, endpoint).await
    }

    /// Use the connection of the endpoint. Make it if needed. Wait until it is connected.
    async fn attach(
        &self,
        ws: WorkspaceId,
        endpoint: RunnerEndpoint,
    ) -> Result<Client, RunnerError> {
        let slot = self.slot(ws);
        let mut created = false;
        let client = {
            let mut guard = slot.lock().await;
            match guard.as_ref() {
                Some(entry) if entry.endpoint == endpoint => entry.client.clone(),
                _ => {
                    if let Some(old) = guard.take() {
                        tokio::spawn(async move { old.client.shutdown().await });
                    }
                    created = true;
                    let (client, events) = Client::spawn(self.client_config(&endpoint));
                    tokio::spawn(pump(
                        ws,
                        events,
                        self.events.clone(),
                        self.db.clone(),
                        self.host.clone(),
                        self.on_connect.clone().zip(self.me.upgrade()),
                    ));
                    *guard = Some(Entry {
                        client: client.clone(),
                        endpoint,
                    });
                    client
                }
            }
        };
        client
            .wait_connected(self.connect_timeout)
            .await
            .map_err(|_| RunnerError::Unavailable("cannot connect to the runner".to_owned()))?;
        if created {
            self.run_connect_hook(ws).await;
        }
        Ok(client)
    }

    /// The existing connection of a workspace. It never starts a runner.
    async fn existing(&self, ws: WorkspaceId) -> Result<Client, RunnerError> {
        let slot = self.slot(ws);
        let client = slot.lock().await.as_ref().map(|e| e.client.clone());
        let client = client.ok_or_else(|| {
            RunnerError::Unavailable("no connection to the runner of this workspace".to_owned())
        })?;
        match client.state() {
            ConnectionState::Connected { .. } => Ok(client),
            _ => Err(RunnerError::Unavailable(
                "the runner connection is down".to_owned(),
            )),
        }
    }

    /// Close the connection of a workspace and mark its live sessions as stopped.
    /// Call it when the runner stops or goes away.
    pub async fn evict(&self, ws: WorkspaceId) {
        let slot = self.slot(ws);
        if let Some(entry) = slot.lock().await.take() {
            entry.client.shutdown().await;
        }
        self.mark_stopped(&[ws.to_string()]).await;
    }

    /// Set the sessions of the workspaces to `stopped` when they look alive.
    /// A session of a workspace with no running runner has no pi process.
    async fn mark_stopped(&self, workspace_ids: &[String]) {
        for id in workspace_ids {
            let rows = match self
                .db
                .list_sessions(SessionFilter {
                    workspace_id: Some(id.clone()),
                    archived: Some(false),
                    ..Default::default()
                })
                .await
            {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::error!(%err, workspace = %id, "cannot list sessions");
                    continue;
                }
            };
            for row in rows.iter().filter(|r| is_live(r.status)) {
                self.set_stopped(&row.id).await;
            }
        }
    }

    /// Like `set_stopped`, but only when the row is still as the caller read it.
    /// A request can have changed the session since then.
    async fn set_stopped_if_unchanged(&self, seen: &db::Session) {
        match self.db.get_session(&seen.id).await {
            Ok(Some(now))
                if now.status == seen.status && now.last_activity_at == seen.last_activity_at =>
            {
                self.set_stopped(&seen.id).await;
            }
            Ok(_) => {}
            Err(err) => tracing::error!(%err, session = %seen.id, "cannot read a session"),
        }
    }

    async fn set_stopped(&self, session_id: &str) {
        let update = UpdateSession {
            status: Some(db::SessionStatus::Stopped),
            ..Default::default()
        };
        if let Err(err) = self.db.update_session(session_id, update).await {
            tracing::error!(%err, session = %session_id, "cannot mark a session as stopped");
        }
    }

    /// Bring the connections and the `sessions` index in step after a server start.
    ///
    /// - `running` are the workspaces whose runner runs. The pool connects to each one and
    ///   tracks the sessions that look alive. The client resyncs them. A session that the
    ///   runner does not know becomes `stopped`.
    /// - A live-looking session of any other workspace has no pi process. It becomes `stopped`.
    pub async fn restore(&self, running: &[String]) {
        let all = match self
            .db
            .list_sessions(SessionFilter {
                archived: Some(false),
                ..Default::default()
            })
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(%err, "cannot list sessions at start");
                return;
            }
        };
        let mut by_workspace: HashMap<String, Vec<db::Session>> = HashMap::new();
        for row in all.into_iter().filter(|r| is_live(r.status)) {
            by_workspace
                .entry(row.workspace_id.clone())
                .or_default()
                .push(row);
        }
        for (workspace_id, rows) in by_workspace {
            if !running.contains(&workspace_id) {
                for row in &rows {
                    self.set_stopped_if_unchanged(row).await;
                }
                continue;
            }
            let Ok(ws) = workspace_id.parse::<WorkspaceId>() else {
                continue;
            };
            let client = match self.client(ws).await {
                Ok(client) => client,
                Err(err) => {
                    tracing::warn!(workspace = %workspace_id, %err, "cannot connect at start");
                    for row in &rows {
                        self.set_stopped_if_unchanged(row).await;
                    }
                    continue;
                }
            };
            for row in &rows {
                let Ok(sid) = row.id.parse::<SessionId>() else {
                    continue;
                };
                // Ask for events in the future. The runner answers with a gap and its newest
                // `seq` at once, or with `unknown_session`. So the client starts after the
                // newest event, and no old event goes out as a live event.
                match client.replay(sid, u64::MAX).await {
                    Ok(replayed) => client.track_session(sid, replayed.last_seq),
                    Err(ClientError::Remote { code, .. }) if code == "unknown_session" => {
                        self.set_stopped_if_unchanged(row).await;
                    }
                    Err(err) => {
                        tracing::warn!(session = %row.id, %err, "cannot check a session at start");
                    }
                }
            }
        }
    }

    /// Close all connections. The runners keep running.
    pub async fn shutdown(&self) {
        let slots: Vec<Slot> = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for slot in slots {
            if let Some(entry) = slot.lock().await.take() {
                entry.client.shutdown().await;
            }
        }
    }

    fn emit(&self, event: RunnerEvent) {
        let _ = self.events.send(event);
    }
}

fn is_live(status: db::SessionStatus) -> bool {
    use db::SessionStatus::*;
    matches!(status, Idle | Running | WaitingUi)
}

/// Read the events of one connection until the client ends.
async fn pump(
    ws: WorkspaceId,
    mut events: mpsc::Receiver<ClientEvent>,
    out: broadcast::Sender<RunnerEvent>,
    db: Db,
    host: Arc<dyn WorkspaceHost>,
    connect: Option<(Arc<dyn RunnerConnectHook>, Arc<RunnerPool>)>,
) {
    let mut connects = 0u32;
    let mut last_write: HashMap<SessionId, Instant> = HashMap::new();
    let workspace = ws.to_string();
    while let Some(event) = events.recv().await {
        let live = match event {
            ClientEvent::Connected { runner_version } => {
                tracing::info!(workspace = %ws, runner_version, "runner connected");
                connects += 1;
                // The first connect runs the hook in `attach`. A later one is a reconnect.
                if connects > 1
                    && let Some((hook, pool)) = connect.clone()
                {
                    tokio::spawn(async move { hook.connected(ws, pool).await });
                }
                None
            }
            ClientEvent::Disconnected => {
                tracing::warn!(workspace = %ws, "runner connection lost");
                None
            }
            ClientEvent::SessionEvent {
                session_id,
                seq,
                event,
                ..
            } => {
                host.record_activity(&workspace);
                let due = last_write
                    .get(&session_id)
                    .is_none_or(|t| t.elapsed() >= ACTIVITY_WRITE_EVERY);
                if due {
                    last_write.insert(session_id, Instant::now());
                    let update = UpdateSession {
                        last_activity_at: Some(db::now()),
                        ..Default::default()
                    };
                    if let Err(err) = db.update_session(&session_id.to_string(), update).await {
                        tracing::debug!(%err, "cannot write the last activity");
                    }
                }
                Some(RunnerEvent::SessionEvent {
                    workspace_id: ws,
                    session_id,
                    seq,
                    event,
                })
            }
            ClientEvent::SessionState {
                session_id,
                status,
                process_alive,
                last_seq,
            } => Some(RunnerEvent::SessionState {
                workspace_id: ws,
                session_id,
                status,
                process_alive,
                last_seq,
            }),
            ClientEvent::UiRequest {
                session_id,
                request,
            } => {
                host.record_activity(&workspace);
                Some(RunnerEvent::UiRequest {
                    workspace_id: ws,
                    session_id,
                    request,
                })
            }
            ClientEvent::Gap {
                session_id,
                last_seq,
            } => {
                // Events are lost. Clients see the jump in `seq` and reload the entries.
                tracing::warn!(workspace = %ws, session = %session_id, last_seq, "runner buffer gap");
                None
            }
            ClientEvent::SessionUnknown { session_id } => {
                // The runner restarted. No pi process runs for this session.
                tracing::warn!(workspace = %ws, session = %session_id, "runner does not know the session");
                Some(stopped_state(ws, session_id))
            }
            ClientEvent::Error { code, message } => {
                tracing::warn!(workspace = %ws, code, message, "runner error");
                None
            }
        };
        if let Some(live) = live {
            let _ = out.send(live);
        }
    }
}

fn stopped_state(ws: WorkspaceId, session_id: SessionId) -> RunnerEvent {
    RunnerEvent::SessionState {
        workspace_id: ws,
        session_id,
        status: SessionStatus::Stopped,
        process_alive: false,
        last_seq: 0,
    }
}

#[async_trait]
impl RunnerClient for RunnerPool {
    async fn start_session(
        &self,
        workspace: WorkspaceId,
        request: StartSession,
    ) -> Result<SessionStarted, RunnerError> {
        let client = self.client(workspace).await?;
        let started = client
            .start_session(
                request.session_id,
                perry_runner::client::StartSession {
                    session_id: Some(request.session_id),
                    cwd: request.cwd,
                    pi_session_file: request.pi_session_file,
                    model: request.model,
                    env: request.env,
                },
            )
            .await
            .map_err(map_err)?;
        Ok(SessionStarted {
            pi_session_id: started.pi_session_id,
            pi_session_file: started.pi_session_file,
        })
    }

    async fn stop_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError> {
        self.existing(workspace)
            .await?
            .stop_session(session)
            .await
            .map_err(map_err)
    }

    async fn rpc(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    ) -> Result<Value, RunnerError> {
        let client = self.client(workspace).await?;
        match client.rpc(session, command).await {
            Ok(response) => Ok(response),
            Err(err) => {
                let err = map_err(err);
                if let RunnerError::Rejected { code, .. } = &err
                    && code == "unknown_session"
                {
                    // The runner forgot the session. Fix the index, so that the next call
                    // starts the session again from its pi session file.
                    self.emit(stopped_state(workspace, session));
                }
                Err(err)
            }
        }
    }

    async fn ui_response(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        request_id: &str,
        response: UiResponse,
    ) -> Result<(), RunnerError> {
        self.existing(workspace)
            .await?
            .ui_response(session, request_id, response)
            .await
            .map_err(map_err)
    }

    async fn resync(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        since_seq: u64,
    ) -> Result<ResyncOutcome, RunnerError> {
        let replayed = self
            .existing(workspace)
            .await?
            .replay(session, since_seq)
            .await
            .map_err(map_err)?;
        let events = if replayed.status == ResyncStatus::Gap {
            Vec::new()
        } else {
            replayed
                .events
                .into_iter()
                .map(|(seq, event)| ReplayedEvent { seq, event })
                .collect()
        };
        Ok(ResyncOutcome {
            events,
            status: replayed.status,
            last_seq: replayed.last_seq,
        })
    }

    async fn git(&self, workspace: WorkspaceId, op: GitOp) -> Result<GitResult, RunnerError> {
        self.client(workspace).await?.git(op).await.map_err(map_err)
    }

    async fn write_layers(
        &self,
        workspace: WorkspaceId,
        files: Vec<LayerFile>,
    ) -> Result<(), RunnerError> {
        self.client(workspace)
            .await?
            .write_layers(files)
            .await
            .map_err(map_err)
    }

    fn events(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events.subscribe()
    }
}
