//! The connection actor. One actor runs for each server (design section 13.1).
//!
//! The actor owns the WebSocket. It connects, loads the lists, subscribes to topics and follows
//! live events. After a lost connection it waits (backoff with jitter), connects again and
//! resyncs each open session with the last sequence number that it applied without a hole.
//!
//! # Event order
//!
//! Each open session has a [`SeqBuffer`]. Replayed events and live events go through it, so the
//! view applies each event once and in order. A `resync_result` ends a resync:
//!
//! - `replayed`: the view must have reached the `last_seq` of the result. If not, reload.
//! - `gap`, or a server `last_seq` below ours (the runner restarted): reload. The actor loads
//!   `GET /sessions/{s}/entries`, rebuilds the view and sets the baseline to the `last_seq` of
//!   the result. Events above that value apply. The protocol has no exact snapshot watermark, so
//!   the view treats a message that it has already as a duplicate (see `session.rs`).

use crate::error::Error;
use crate::http::Api;
use crate::ids::{ServerId, SessionKey};
use crate::rt;
use crate::seq::{Pushed, SeqBuffer};
use crate::session::{SessionView, SyncStatus};
use crate::store::{ConnectionStatus, Inner};
use crate::ws::{self, WsRx, WsTx};
use futures::channel::mpsc::UnboundedReceiver;
use futures::{FutureExt, StreamExt, select_biased};
use perry_protocol::client_ws::{ClientMsg, ResyncStatus, ServerMsg};
use perry_protocol::{PROTOCOL_VERSION, SessionId, SessionStatus, Topic};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub(crate) enum ActorCmd {
    /// Start to sync a session.
    Open(SessionId),
    /// Stop to sync a session.
    Close(SessionId),
    /// Drop the connection and connect again at once. Also ends `AuthRequired`.
    Reconnect,
    Stop,
}

pub(crate) fn start(inner: Arc<Inner>, server: ServerId, rx: UnboundedReceiver<ActorCmd>) {
    rt::spawn(run(inner, server, rx));
}

enum Exit {
    Stop,
    Auth,
    /// Connect again at once.
    Restart,
    Lost {
        error: String,
        was_connected: bool,
    },
}

impl Exit {
    fn from_error(e: Error, was_connected: bool) -> Self {
        match e {
            Error::Unauthorized => Exit::Auth,
            e => Exit::Lost {
                error: e.to_string(),
                was_connected,
            },
        }
    }
}

struct SessionSync {
    buf: SeqBuffer,
    /// The entries are loaded at least once in this process.
    loaded: bool,
    /// The client subscribed in the current connection.
    subscribed: bool,
    resync_pending: bool,
    /// The `last_seq` that the last `resync` request carried.
    resync_from: u64,
}

impl SessionSync {
    fn new() -> Self {
        Self {
            buf: SeqBuffer::new(0),
            loaded: false,
            subscribed: false,
            resync_pending: false,
            resync_from: 0,
        }
    }

    /// Mark a resync as sent (or as done).
    fn set_pending(&mut self, pending: bool) {
        self.resync_pending = pending;
        self.buf.hold_old = pending;
        if pending {
            self.resync_from = self.buf.last_seq;
        }
    }
}

type Syncs = HashMap<SessionId, SessionSync>;

/// A small generator for the jitter. It does not need to be strong.
struct Jitter(u64);

impl Jitter {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

async fn run(inner: Arc<Inner>, server: ServerId, mut rx: UnboundedReceiver<ActorCmd>) {
    let mut syncs = Syncs::new();
    let mut attempt = 0u32;
    let mut jitter = Jitter(0x9E37_79B9_7F4A_7C15 ^ server.0.wrapping_mul(0x1000_0000_01B3) | 1);
    loop {
        inner.set_status(server, ConnectionStatus::Connecting);
        match connect_and_serve(&inner, server, &mut rx, &mut syncs).await {
            Exit::Stop => return,
            Exit::Restart => attempt = 0,
            Exit::Auth => {
                inner.set_status(server, ConnectionStatus::AuthRequired);
                loop {
                    match rx.next().await {
                        None | Some(ActorCmd::Stop) => return,
                        Some(ActorCmd::Reconnect) => break,
                        Some(ActorCmd::Close(id)) => {
                            syncs.remove(&id);
                        }
                        Some(ActorCmd::Open(_)) => {}
                    }
                }
                attempt = 0;
            }
            Exit::Lost {
                error,
                was_connected,
            } => {
                if was_connected {
                    attempt = 0;
                }
                tracing::debug!(%server, attempt, "connection lost: {error}");
                inner.set_status(server, ConnectionStatus::Disconnected { attempt, error });
                let delay = inner.opts.backoff.delay(attempt, jitter.next());
                attempt = attempt.saturating_add(1);
                if !wait(&mut rx, &mut syncs, delay).await {
                    return;
                }
            }
        }
    }
}

/// Wait for `delay`. Commands end the wait early. Returns `false` to stop the actor.
async fn wait(rx: &mut UnboundedReceiver<ActorCmd>, syncs: &mut Syncs, delay: Duration) -> bool {
    let sleep = rt::sleep(delay).fuse();
    futures::pin_mut!(sleep);
    loop {
        select_biased! {
            cmd = rx.next() => match cmd {
                None | Some(ActorCmd::Stop) => return false,
                Some(ActorCmd::Reconnect) => return true,
                Some(ActorCmd::Close(id)) => { syncs.remove(&id); }
                Some(ActorCmd::Open(_)) => {}
            },
            _ = sleep => return true,
        }
    }
}

async fn connect_and_serve(
    inner: &Arc<Inner>,
    server: ServerId,
    rx: &mut UnboundedReceiver<ActorCmd>,
    syncs: &mut Syncs,
) -> Exit {
    let Some(api) = inner.api(server) else {
        return Exit::Stop;
    };
    // On native builds a server needs a token. The browser sends the cookie instead.
    if cfg!(not(target_arch = "wasm32")) && api.token().is_none() {
        return Exit::Auth;
    }
    match api.version().await {
        Ok(v) if v.protocol != PROTOCOL_VERSION => {
            return Exit::from_error(
                Error::ProtocolMismatch {
                    server: v.protocol,
                    client: PROTOCOL_VERSION,
                },
                false,
            );
        }
        Ok(_) => {}
        Err(e) => return Exit::from_error(e, false),
    }
    let (mut tx, mut ws_rx) = match ws::connect(&api.ws_url(), api.token()).await {
        Ok(pair) => pair,
        Err(e) => return Exit::from_error(e, false),
    };
    // Subscriptions are per connection.
    for sync in syncs.values_mut() {
        sync.subscribed = false;
        sync.set_pending(false);
    }
    inner.set_status(server, ConnectionStatus::Connected);
    let mut conn = Conn {
        inner,
        server,
        api,
        tx: &mut tx,
        syncs,
    };
    if let Err(e) = conn.initial().await {
        return Exit::from_error(e, true);
    }
    conn.serve(rx, &mut ws_rx).await
}

struct Conn<'a> {
    inner: &'a Arc<Inner>,
    server: ServerId,
    api: Api,
    tx: &'a mut WsTx,
    syncs: &'a mut Syncs,
}

impl Conn<'_> {
    fn key(&self, id: SessionId) -> SessionKey {
        SessionKey::new(self.server, id)
    }

    /// Load the lists, subscribe, and start the sync of the open sessions.
    async fn initial(&mut self) -> Result<(), Error> {
        let workspaces = self.api.workspaces().await?;
        self.inner.set_workspaces(self.server, workspaces.clone());
        if !workspaces.is_empty() {
            let topics = workspaces.iter().map(|w| Topic::Workspace(w.id)).collect();
            self.tx.send(&ClientMsg::Subscribe { topics }).await?;
        }
        for w in &workspaces {
            self.load_workspace(w.id).await?;
        }
        // Drop UI requests that the server does not wait for any more.
        for id in self.syncs.keys().copied().collect::<Vec<_>>() {
            if self.inner.session_status(self.server, id) != Some(SessionStatus::WaitingUi) {
                self.inner.clear_ui_requests(self.key(id));
            }
        }
        for id in self.inner.open_sessions(self.server) {
            self.begin_session(id).await?;
        }
        Ok(())
    }

    async fn load_workspace(&mut self, id: perry_protocol::WorkspaceId) -> Result<(), Error> {
        let projects = self.api.projects(id).await?;
        self.inner.set_projects(self.server, id, projects);
        let sessions = self.api.sessions(id).await?;
        self.inner.set_sessions(self.server, id, sessions);
        Ok(())
    }

    /// Subscribe to a session and resync it. The first time in this process the actor loads
    /// the entries first.
    async fn begin_session(&mut self, id: SessionId) -> Result<(), Error> {
        let key = self.key(id);
        // The UI can close a session while the actor is busy. Check the open set.
        if !self.inner.is_open(self.server, id) {
            self.syncs.remove(&id);
            return Ok(());
        }
        let sync = self.syncs.entry(id).or_insert_with(SessionSync::new);
        if sync.subscribed {
            return Ok(());
        }
        let loaded = sync.loaded;
        self.inner
            .update_view(key, |v| v.sync = SyncStatus::Syncing);
        if !loaded {
            if let Err(e) = self.load_entries(id, None).await {
                self.inner
                    .update_view(key, |v| v.sync = SyncStatus::NeedsSync);
                return Err(e);
            }
            if !self.inner.is_open(self.server, id) {
                self.syncs.remove(&id);
                return Ok(());
            }
            if let Some(sync) = self.syncs.get_mut(&id) {
                sync.loaded = true;
            }
        }
        let sync = self.syncs.get_mut(&id).expect("sync state exists");
        sync.subscribed = true;
        sync.set_pending(true);
        let last_seq = sync.buf.last_seq;
        self.tx
            .send(&ClientMsg::Subscribe {
                topics: vec![Topic::Session(id)],
            })
            .await?;
        self.tx
            .send(&ClientMsg::Resync {
                session_id: id,
                last_seq,
            })
            .await
    }

    /// Load the entries and rebuild the view. `baseline` is the `seq` that the entries
    /// cover. `None` keeps the baseline that the buffer has.
    async fn load_entries(&mut self, id: SessionId, baseline: Option<u64>) -> Result<(), Error> {
        let key = self.key(id);
        let entries = self.api.entries(id, None).await?.entries;
        let running = matches!(
            self.inner.session_status(self.server, id),
            Some(SessionStatus::Running | SessionStatus::WaitingUi)
        );
        let sync = self.syncs.get_mut(&id).expect("sync state exists");
        let ready = match baseline {
            Some(seq) => sync.buf.reset_to(seq),
            None => Vec::new(),
        };
        let mut view = SessionView::from_entries(&entries);
        view.running = running;
        view.last_seq = sync.buf.last_seq;
        view.sync = SyncStatus::Syncing;
        for (seq, event) in &ready {
            view.apply_event(*seq, event);
        }
        self.inner.update_view(key, |v| *v = view);
        self.inner.save_view(key);
        Ok(())
    }

    async fn reload(&mut self, id: SessionId, server_last_seq: u64) -> Result<(), Error> {
        let key = self.key(id);
        self.inner
            .update_view(key, |v| v.sync = SyncStatus::Syncing);
        if let Err(e) = self.load_entries(id, Some(server_last_seq)).await {
            self.inner
                .update_view(key, |v| v.sync = SyncStatus::NeedsSync);
            // Start over at the next connection: load the entries again, and then resync.
            if let Some(sync) = self.syncs.get_mut(&id) {
                sync.loaded = false;
                sync.buf = SeqBuffer::new(0);
                sync.set_pending(false);
            }
            return Err(e);
        }
        self.finish_sync(id).await
    }

    /// The view is in sync. Mark it live. Ask for a resync again if a hole remains.
    async fn finish_sync(&mut self, id: SessionId) -> Result<(), Error> {
        let key = self.key(id);
        let Some(sync) = self.syncs.get_mut(&id) else {
            return Ok(());
        };
        sync.set_pending(false);
        sync.buf.clear_stash();
        self.inner.update_view(key, |v| v.sync = SyncStatus::Live);
        if sync.buf.has_hole() {
            sync.set_pending(true);
            let last_seq = sync.buf.last_seq;
            self.tx
                .send(&ClientMsg::Resync {
                    session_id: id,
                    last_seq,
                })
                .await?;
        }
        Ok(())
    }

    async fn serve(&mut self, rx: &mut UnboundedReceiver<ActorCmd>, ws_rx: &mut WsRx) -> Exit {
        let mut idle_pings = 0u32;
        loop {
            let ping = rt::sleep(self.inner.opts.ping_interval).fuse();
            futures::pin_mut!(ping);
            select_biased! {
                msg = ws_rx.next().fuse() => match msg {
                    None => return Exit::Lost { error: "connection closed".into(), was_connected: true },
                    Some(Err(Error::Decode(e))) => tracing::warn!("skip a message: {e}"),
                    Some(Err(e)) => return Exit::from_error(e, true),
                    Some(Ok(msg)) => {
                        idle_pings = 0;
                        if let Err(e) = self.handle(msg).await {
                            return Exit::from_error(e, true);
                        }
                    }
                },
                cmd = rx.next() => match cmd {
                    None | Some(ActorCmd::Stop) => return Exit::Stop,
                    Some(ActorCmd::Reconnect) => return Exit::Restart,
                    Some(ActorCmd::Open(id)) => {
                        if let Err(e) = self.begin_session(id).await {
                            return Exit::from_error(e, true);
                        }
                    }
                    Some(ActorCmd::Close(id)) => {
                        self.syncs.remove(&id);
                        let topics = vec![Topic::Session(id)];
                        if let Err(e) = self.tx.send(&ClientMsg::Unsubscribe { topics }).await {
                            return Exit::from_error(e, true);
                        }
                    }
                },
                _ = ping => {
                    idle_pings += 1;
                    if idle_pings > 2 {
                        return Exit::Lost { error: "no answer to ping".into(), was_connected: true };
                    }
                    if let Err(e) = self.tx.send(&ClientMsg::Ping).await {
                        return Exit::from_error(e, true);
                    }
                },
            }
        }
    }

    async fn handle(&mut self, msg: ServerMsg) -> Result<(), Error> {
        match msg {
            ServerMsg::SessionEvent {
                session_id,
                seq,
                event,
            } => self.on_event(session_id, seq, event).await?,
            ServerMsg::SessionUpdated { session } => {
                self.inner.upsert_session(self.server, session)
            }
            ServerMsg::WorkspaceUpdated { workspace } => {
                let id = workspace.id;
                if self.inner.upsert_workspace(self.server, workspace) {
                    let topics = vec![Topic::Workspace(id)];
                    self.tx.send(&ClientMsg::Subscribe { topics }).await?;
                    self.load_workspace(id).await?;
                }
            }
            ServerMsg::UiRequest {
                session_id,
                request,
            } => self.inner.add_ui_request(self.key(session_id), request),
            ServerMsg::UiResolved {
                session_id,
                request_id,
            } => self
                .inner
                .remove_ui_request(self.key(session_id), &request_id),
            ServerMsg::ResyncResult {
                session_id,
                status,
                last_seq,
            } => self.on_resync_result(session_id, status, last_seq).await?,
            ServerMsg::Error { code, message } => {
                tracing::warn!(%code, "server error: {message}");
                if code == "unauthorized" {
                    return Err(Error::Unauthorized);
                }
            }
            ServerMsg::ScheduleRun { .. } | ServerMsg::Pong => {}
        }
        Ok(())
    }

    async fn on_event(
        &mut self,
        id: SessionId,
        seq: u64,
        event: serde_json::Value,
    ) -> Result<(), Error> {
        let key = self.key(id);
        let Some(sync) = self.syncs.get_mut(&id) else {
            return Ok(());
        };
        match sync.buf.push(seq, event) {
            Pushed::Duplicate => {}
            Pushed::Ready(events) => {
                let ended = events
                    .iter()
                    .any(|(_, e)| e.get("type").and_then(|t| t.as_str()) == Some("agent_end"));
                self.inner.update_view(key, |v| {
                    for (seq, event) in &events {
                        v.apply_event(*seq, event);
                    }
                });
                if ended {
                    self.inner.save_view(key);
                }
            }
            Pushed::Hole => {
                // While a resync runs, its result handles the hole.
                if !sync.resync_pending {
                    sync.set_pending(true);
                    let last_seq = sync.buf.last_seq;
                    self.inner
                        .update_view(key, |v| v.sync = SyncStatus::Syncing);
                    self.tx
                        .send(&ClientMsg::Resync {
                            session_id: id,
                            last_seq,
                        })
                        .await?;
                }
            }
            Pushed::Overflow => {
                // The server `last_seq` is not known. Use the one that we have and let the
                // next resync result correct it.
                let last_seq = sync.buf.last_seq;
                self.reload(id, last_seq).await?;
            }
        }
        Ok(())
    }

    async fn on_resync_result(
        &mut self,
        id: SessionId,
        status: ResyncStatus,
        server_last_seq: u64,
    ) -> Result<(), Error> {
        let Some(sync) = self.syncs.get_mut(&id) else {
            return Ok(());
        };
        let behind = sync.buf.last_seq < server_last_seq;
        // A value below the one that we sent means that the runner restarted and the numbers
        // started again. A value below `last_seq` alone is not enough: live events can arrive
        // between the replay and the result.
        let reset = server_last_seq < sync.resync_from;
        if reset {
            // Events that looked like duplicates are new events of the restarted runner.
            sync.buf.adopt_stash();
        }
        if status == ResyncStatus::Gap || reset || behind {
            return self.reload(id, server_last_seq).await;
        }
        self.finish_sync(id).await
    }
}
