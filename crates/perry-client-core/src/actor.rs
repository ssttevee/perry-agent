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
//! - `gap`: reload. The actor loads `GET /sessions/{s}/entries`, rebuilds the view and sets the
//!   baseline to the `last_seq` of the entries response (the position of the event stream just
//!   before the server read the entries). Events above that value apply. The entries can
//!   already contain some of them, so the view treats a message that it has already as a
//!   duplicate (see `session.rs`).
//!
//! # Epoch
//!
//! The runner gives each session event stream an epoch. The sequence numbers are only valid
//! inside one epoch. The actor learns the epoch from the entries response and keeps it for each
//! open session. A message with another epoch (an event or a resync result) means that the
//! runner started the stream again: the actor reloads the entries, takes the new epoch and
//! baseline from the response and asks for a resync from there. The actor remembers the last
//! few old epochs and ignores late messages of them. A message without an epoch (an older
//! server) never counts as a change.
//!
//! The server sends `gap` when it dropped events of a session for this connection. The actor
//! then sends `resync` with its last epoch and `seq`.
//!
//! # UI requests
//!
//! At each subscription the server sends the UI requests that still wait for an answer. The
//! actor clears the old list of the session first. A request that arrives twice (for example a
//! resend and a live message) stays once, because the store keeps one request for each ID.

use crate::error::Error;
use crate::http::Api;
use crate::ids::{ServerId, SessionKey, TerminalKey};
use crate::rt;
use crate::seq::{Pushed, SeqBuffer};
use crate::session::{SessionView, SyncStatus};
use crate::store::{ConnectionStatus, Inner};
use crate::ws::{self, WsRx, WsTx};
use futures::channel::mpsc::UnboundedReceiver;
use futures::{FutureExt, StreamExt, select_biased};
use perry_protocol::client_ws::{ClientMsg, ResyncStatus, ServerMsg};
use perry_protocol::{PROTOCOL_VERSION, SessionId, SessionStatus, TerminalId, Topic};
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
    /// Subscribe to a terminal (a new replay).
    WatchTerminal(TerminalId),
    /// Subscribe to a workspace that this client made, and load its lists.
    WatchWorkspace(perry_protocol::Workspace),
    UnwatchTerminal(TerminalId),
    /// Input and resize go to the server at once. They are lost when the connection is down.
    TerminalInput(TerminalId, Vec<u8>),
    TerminalResize(TerminalId, u16, u16),
    TerminalHidden(TerminalId),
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
    /// The epoch that `buf` counts in. `None` while it is unknown.
    epoch: Option<String>,
    /// Epochs that the session had before. Late messages of them are ignored.
    old_epochs: Vec<String>,
    /// A `gap` came while a resync was in flight. Resync again when it ends.
    gap_again: bool,
    /// The highest `seq` of a `perry_event_too_large` event that caused a reload in the current
    /// epoch. The replay of the same event must not cause a second reload (WI-137).
    too_large_seq: Option<u64>,
}

/// How many old epochs a session remembers.
const OLD_EPOCHS: usize = 4;

impl SessionSync {
    fn new() -> Self {
        Self {
            buf: SeqBuffer::new(0),
            loaded: false,
            subscribed: false,
            resync_pending: false,
            epoch: None,
            old_epochs: Vec::new(),
            gap_again: false,
            too_large_seq: None,
        }
    }

    /// Mark a resync as sent (or as done).
    fn set_pending(&mut self, pending: bool) {
        self.resync_pending = pending;
    }

    /// Take a new epoch. The old one goes to the list of old epochs.
    fn set_epoch(&mut self, epoch: &str) {
        if self.epoch.as_deref() == Some(epoch) {
            return;
        }
        // The numbers of the old epoch mean nothing now.
        self.too_large_seq = None;
        if let Some(old) = self.epoch.take() {
            self.old_epochs.push(old);
            if self.old_epochs.len() > OLD_EPOCHS {
                self.old_epochs.remove(0);
            }
        }
        self.old_epochs.retain(|e| e != epoch);
        self.epoch = Some(epoch.to_owned());
    }

    /// Remember an epoch that is not the current one, so that late messages of it are ignored.
    fn remember_old(&mut self, epoch: &str) {
        if self.epoch.as_deref() == Some(epoch) || self.old_epochs.iter().any(|e| e == epoch) {
            return;
        }
        self.old_epochs.push(epoch.to_owned());
        if self.old_epochs.len() > OLD_EPOCHS {
            self.old_epochs.remove(0);
        }
    }

    /// Compare the epoch of a message with the epoch of the session.
    fn compare(&mut self, epoch: Option<&str>) -> EpochCheck {
        let Some(epoch) = epoch else {
            return EpochCheck::Same;
        };
        if self.old_epochs.iter().any(|e| e == epoch) {
            return EpochCheck::Stale;
        }
        match self.epoch.as_deref() {
            None => {
                self.epoch = Some(epoch.to_owned());
                EpochCheck::Same
            }
            Some(cur) if cur == epoch => EpochCheck::Same,
            Some(_) => EpochCheck::New,
        }
    }
}

/// The result of [`SessionSync::compare`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EpochCheck {
    /// The message is in the epoch of the session, or it has no epoch.
    Same,
    /// The runner started the stream again. Reload.
    New,
    /// A late message of an epoch that the session left. Ignore it.
    Stale,
}

type Syncs = HashMap<SessionId, SessionSync>;

/// The browser WebSocket does not show an HTTP 401. After a lost connection, ask a REST
/// endpoint that needs a session. If it answers 401, the session ended: wait for a sign-in
/// and do not retry in a loop. Native builds read the 401 of the handshake and skip this.
#[cfg(target_arch = "wasm32")]
async fn recheck_auth(inner: &Arc<Inner>, server: ServerId, exit: Exit) -> Exit {
    if !matches!(exit, Exit::Lost { .. }) {
        return exit;
    }
    let Some(api) = inner.api(server) else {
        return exit;
    };
    match api.me().await {
        Err(Error::Unauthorized) => Exit::Auth,
        _ => exit,
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn recheck_auth(_inner: &Arc<Inner>, _server: ServerId, exit: Exit) -> Exit {
    exit
}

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
        let exit = connect_and_serve(&inner, server, &mut rx, &mut syncs).await;
        let exit = recheck_auth(&inner, server, exit).await;
        match exit {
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
                        // The connect reads the store: it opens sessions and watches
                        // terminals. Input is lost while there is no connection.
                        Some(
                            ActorCmd::Open(_)
                            | ActorCmd::WatchTerminal(_)
                            | ActorCmd::WatchWorkspace(_)
                            | ActorCmd::UnwatchTerminal(_)
                            | ActorCmd::TerminalInput(..)
                            | ActorCmd::TerminalResize(..)
                            | ActorCmd::TerminalHidden(..),
                        ) => {}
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
                Some(
                    ActorCmd::Open(_)
                    | ActorCmd::WatchTerminal(_)
                    | ActorCmd::WatchWorkspace(_)
                    | ActorCmd::UnwatchTerminal(_)
                    | ActorCmd::TerminalInput(..)
                    | ActorCmd::TerminalResize(..)
                            | ActorCmd::TerminalHidden(..),
                ) => {}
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
    // A server needs a token. Only the cookie server (the origin of a web client that the
    // server serves) uses the cookie of the browser instead.
    let cookie_server = inner
        .opts
        .cookie_origin
        .as_deref()
        .is_some_and(|origin| crate::mode::same_server_url(origin, api.base_url()));
    if api.token().is_none() && !cookie_server {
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
        Ok(v) => inner.set_private_sessions(server, v.private_sessions),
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
        terminals: Default::default(),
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
    /// The terminals that this connection subscribed to.
    terminals: std::collections::HashSet<TerminalId>,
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
        for id in self.inner.open_sessions(self.server) {
            self.begin_session(id).await?;
        }
        // The `panel_tabs` events of the last connection may be lost: ask for the lists again.
        for id in self.inner.panel_tab_sessions(self.server) {
            let _ = self.inner.load_panel_tabs(self.key(id)).await;
        }
        // The status events of the last connection may be lost: load the executor lists again.
        self.inner.spawn_reload_executors(self.server);
        // Terminals: the subscriptions are per connection, and output can be lost. Ask for
        // a new replay of each watched terminal.
        for id in self.inner.watched_terminals(self.server) {
            self.watch_terminal(id).await?;
        }
        Ok(())
    }

    fn terminal_key(&self, id: TerminalId) -> TerminalKey {
        TerminalKey::new(self.server, id)
    }

    /// Subscribe to a terminal. The server answers with a replay.
    async fn watch_terminal(&mut self, id: TerminalId) -> Result<(), Error> {
        if !self.terminals.insert(id) {
            return Ok(()); // This connection already has the subscription.
        }
        self.inner.terminal_restart(self.terminal_key(id));
        self.tx
            .send(&ClientMsg::Subscribe {
                topics: vec![Topic::Terminal(id)],
            })
            .await
    }

    /// Subscribe again to get a new replay.
    async fn resubscribe_terminal(&mut self, id: TerminalId) -> Result<(), Error> {
        let topics = vec![Topic::Terminal(id)];
        self.tx
            .send(&ClientMsg::Unsubscribe {
                topics: topics.clone(),
            })
            .await?;
        self.tx.send(&ClientMsg::Subscribe { topics }).await
    }

    async fn do_terminal(
        &mut self,
        id: TerminalId,
        action: crate::terminal::Action,
    ) -> Result<(), Error> {
        if action == crate::terminal::Action::Resubscribe {
            self.resubscribe_terminal(id).await?;
        }
        Ok(())
    }

    async fn load_workspace(&mut self, id: perry_protocol::WorkspaceId) -> Result<(), Error> {
        let projects = self.api.projects(id).await?;
        self.inner.set_projects(self.server, id, projects);
        let since = self.inner.sessions_clock(self.server);
        let sessions = self.api.sessions(id).await?;
        self.inner.set_sessions(self.server, id, sessions, since);
        let marks = self.api.session_marks(id).await?;
        self.inner.set_session_marks(self.server, id, marks);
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
        let epoch = sync.epoch.clone();
        // The server sends the open UI requests with the subscription. Drop the old list
        // first: a request that ended while we were away does not come again.
        self.inner.clear_ui_requests(key);
        self.tx
            .send(&ClientMsg::Subscribe {
                topics: vec![Topic::Session(id)],
            })
            .await?;
        self.tx
            .send(&ClientMsg::Resync {
                session_id: id,
                last_seq,
                epoch,
            })
            .await
    }

    /// Load the entries and rebuild the view. The response has the epoch and the `last_seq`
    /// of the event stream just before the server read the entries. They give the baseline.
    /// An older server sends neither. Then `baseline` (if any) is the baseline, and `None`
    /// keeps the baseline that the buffer has.
    async fn load_entries(&mut self, id: SessionId, baseline: Option<u64>) -> Result<(), Error> {
        let key = self.key(id);
        // Only the newest page (WI-137). The user loads the older pages by scrolling up. An
        // older server sends all entries (`paged` is false): then there is no older page.
        let response = self.api.entries_page(id, None, None).await?;
        // A side chat is a hidden fork: the entries that came from its parent do not show.
        // When this page has the fork entry, the older pages are the parent's history.
        let fork = self.inner.session_fork_entry_id(self.server, id);
        let (entries, fork_found) = crate::session::cut_at_fork(response.entries, fork.as_deref());
        let next_before = if response.paged && !fork_found {
            response.next_before
        } else {
            None
        };
        let mut baseline = response.last_seq.or(baseline);
        let running = matches!(
            self.inner.session_status(self.server, id),
            Some(SessionStatus::Running | SessionStatus::WaitingUi)
        );
        let sync = self.syncs.get_mut(&id).expect("sync state exists");
        if let Some(epoch) = &response.epoch {
            if sync.epoch.as_deref().is_some_and(|cur| cur != epoch) {
                // A new epoch. Events that wait in the buffer belong to the old stream. They
                // must not apply to the new one, and the new events must not look like
                // their duplicates.
                sync.buf = SeqBuffer::new(0);
                // The entries do not hold what a running turn did not write to the pi file
                // yet (a running tool call). The new runner process keeps all its events, so
                // follow from its first one. Replayed events apply by message identity. This
                // matters after a recreate: no `gap` comes before the new turn starts, so the
                // turn is already running when this reload ends (WI-119).
                tracing::debug!(session = %id, epoch, "new epoch: replay from the first event");
                baseline = Some(0);
            }
            sync.set_epoch(epoch);
        }
        let ready = match baseline {
            Some(seq) => sync.buf.reset_to(seq),
            None => Vec::new(),
        };
        let mut view = SessionView::from_page(&entries, next_before);
        // The queue at the baseline. The events after it (`ready` and the live ones) replace
        // it. An answer without a queue (an older server) keeps what the view had.
        match response.queue {
            Some(queue) => view.queue = queue,
            None => {
                if let Some(old) = self.inner.update_view(key, |v| v.queue.clone()) {
                    view.queue = old;
                }
            }
        }
        // The parity state (stats, extension status) does not come from the entries. The events
        // after the baseline update it.
        if let Some((parity, history_gen)) = self
            .inner
            .update_view(key, |v| (v.parity.clone(), v.history_gen))
        {
            view.parity = parity;
            // A request for an older page that started before this load must not change
            // this view.
            view.history_gen = history_gen + 1;
        }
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

    /// Reload the entries. `server_last_seq` is the baseline for a server that sends no
    /// watermark with the entries. With `resync_after` the actor asks for a resync from the
    /// new baseline when the reload ends (after a new epoch: the event that showed the new
    /// epoch is not applied, and the resync brings it).
    async fn reload(
        &mut self,
        id: SessionId,
        server_last_seq: u64,
        resync_after: bool,
    ) -> Result<(), Error> {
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
                sync.epoch = None;
                sync.old_epochs.clear();
                sync.gap_again = false;
                sync.too_large_seq = None;
                sync.set_pending(false);
            }
            return Err(e);
        }
        self.finish_sync(id, resync_after).await
    }

    /// The view is in sync. Mark it live. Ask for a resync again if a hole remains, if a `gap`
    /// came during the resync, or if the caller asks for it.
    async fn finish_sync(&mut self, id: SessionId, force_resync: bool) -> Result<(), Error> {
        let key = self.key(id);
        let Some(sync) = self.syncs.get_mut(&id) else {
            return Ok(());
        };
        sync.set_pending(false);
        let again = std::mem::take(&mut sync.gap_again);
        self.inner.update_view(key, |v| v.sync = SyncStatus::Live);
        if sync.buf.has_hole() || again || force_resync {
            sync.set_pending(true);
            let last_seq = sync.buf.last_seq;
            let epoch = sync.epoch.clone();
            self.tx
                .send(&ClientMsg::Resync {
                    session_id: id,
                    last_seq,
                    epoch,
                })
                .await?;
        }
        Ok(())
    }

    /// The server dropped events of a session for this connection. Resync from our position.
    async fn on_gap(&mut self, id: SessionId) -> Result<(), Error> {
        let key = self.key(id);
        let Some(sync) = self.syncs.get_mut(&id) else {
            return Ok(());
        };
        if !sync.subscribed {
            return Ok(());
        }
        if sync.resync_pending {
            // The running resync may not cover the lost events. Run another one after it.
            sync.gap_again = true;
            return Ok(());
        }
        sync.set_pending(true);
        let last_seq = sync.buf.last_seq;
        let epoch = sync.epoch.clone();
        self.inner
            .update_view(key, |v| v.sync = SyncStatus::Syncing);
        self.tx
            .send(&ClientMsg::Resync {
                session_id: id,
                last_seq,
                epoch,
            })
            .await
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
                    Some(ActorCmd::WatchTerminal(id)) => {
                        if let Err(e) = self.watch_terminal(id).await {
                            return Exit::from_error(e, true);
                        }
                    }
                    Some(ActorCmd::WatchWorkspace(workspace)) => {
                        // A list that was in flight at the connect can have left the new
                        // workspace out. Put it back before the loads.
                        let id = workspace.id;
                        self.inner.upsert_workspace(self.server, workspace);
                        let topics = vec![Topic::Workspace(id)];
                        if let Err(e) = self.tx.send(&ClientMsg::Subscribe { topics }).await {
                            return Exit::from_error(e, true);
                        }
                        if let Err(e) = self.load_workspace(id).await {
                            return Exit::from_error(e, true);
                        }
                    }
                    Some(ActorCmd::UnwatchTerminal(id)) => {
                        self.terminals.remove(&id);
                        let topics = vec![Topic::Terminal(id)];
                        if let Err(e) = self.tx.send(&ClientMsg::Unsubscribe { topics }).await {
                            return Exit::from_error(e, true);
                        }
                    }
                    Some(ActorCmd::TerminalInput(id, data)) => {
                        let msg = ClientMsg::TerminalInput {
                            terminal_id: id,
                            data: perry_protocol::terminal::encode(&data),
                        };
                        if let Err(e) = self.tx.send(&msg).await {
                            return Exit::from_error(e, true);
                        }
                    }
                    Some(ActorCmd::TerminalResize(id, cols, rows)) => {
                        let msg = ClientMsg::TerminalResize {
                            terminal_id: id,
                            cols,
                            rows,
                        };
                        if let Err(e) = self.tx.send(&msg).await {
                            return Exit::from_error(e, true);
                        }
                    }
                    Some(ActorCmd::TerminalHidden(id)) => {
                        let msg = ClientMsg::TerminalHidden { terminal_id: id };
                        if let Err(e) = self.tx.send(&msg).await {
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
                epoch,
                seq,
                event,
            } => self.on_event(session_id, epoch, seq, event).await?,
            ServerMsg::Gap { session_id } => self.on_gap(session_id).await?,
            ServerMsg::SessionUpdated { session } => {
                self.inner.upsert_session(self.server, session)
            }
            ServerMsg::SessionMarks { marks } => {
                self.inner.upsert_session_marks(self.server, marks)
            }
            ServerMsg::PanelTabs {
                session_id,
                tabs,
                rev,
            } => {
                self.inner.upsert_panel_tabs(
                    self.server,
                    session_id,
                    perry_protocol::PanelTabs { tabs, rev },
                );
            }
            ServerMsg::WorkspaceUpdated { workspace } => {
                let id = workspace.id;
                if self.inner.upsert_workspace(self.server, workspace) {
                    let topics = vec![Topic::Workspace(id)];
                    self.tx.send(&ClientMsg::Subscribe { topics }).await?;
                    self.load_workspace(id).await?;
                }
                // A server can send `workspace_updated` for a link change (design v9
                // section 3), so an open links page loads its list again.
                self.inner.notify_workspace_links(self.server, id);
            }
            ServerMsg::EnvSettingsChanged { workspace_id } => {
                self.inner
                    .notify(crate::store::Change::EnvSettings(self.server, workspace_id));
            }
            ServerMsg::WorkspaceLinksChanged { workspace_id } => {
                self.inner.notify_workspace_links(self.server, workspace_id);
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
                epoch,
            } => {
                self.on_resync_result(session_id, status, epoch, last_seq)
                    .await?
            }
            ServerMsg::Error { code, message } => {
                tracing::warn!(%code, "server error: {message}");
                if code == "unauthorized" {
                    return Err(Error::Unauthorized);
                }
            }
            ServerMsg::TerminalReplay {
                terminal_id,
                seq,
                data,
                start_size,
                resizes,
            } => match perry_protocol::terminal::decode(&data) {
                Some(bytes) => self.inner.terminal_replay(
                    self.terminal_key(terminal_id),
                    seq,
                    bytes,
                    start_size,
                    resizes,
                ),
                None => tracing::warn!("a terminal replay is not base64"),
            },
            ServerMsg::TerminalOutput {
                terminal_id,
                seq,
                data,
            } => match perry_protocol::terminal::decode(&data) {
                Some(bytes) => {
                    let action =
                        self.inner
                            .terminal_output(self.terminal_key(terminal_id), seq, bytes);
                    self.do_terminal(terminal_id, action).await?;
                }
                None => tracing::warn!("terminal output is not base64"),
            },
            ServerMsg::TerminalResized {
                terminal_id,
                seq,
                cols,
                rows,
            } => {
                let action =
                    self.inner
                        .terminal_resized(self.terminal_key(terminal_id), seq, cols, rows);
                self.do_terminal(terminal_id, action).await?;
            }
            ServerMsg::TerminalGap { terminal_id } => {
                let action = self.inner.terminal_gap(self.terminal_key(terminal_id));
                self.do_terminal(terminal_id, action).await?;
            }
            ServerMsg::TerminalExited {
                terminal_id,
                code,
                reason,
            } => self
                .inner
                .terminal_exited(self.terminal_key(terminal_id), code, reason),
            ServerMsg::ScheduleRun { run } => self.inner.upsert_schedule_run(self.server, run),
            ServerMsg::ExecutorStatus {
                id,
                status,
                last_seen_at,
            } => {
                if !self
                    .inner
                    .executor_status(self.server, id, status, last_seen_at)
                {
                    self.inner.spawn_reload_executors(self.server);
                }
            }
            ServerMsg::Pong => {}
        }
        Ok(())
    }

    async fn on_event(
        &mut self,
        id: SessionId,
        epoch: Option<String>,
        seq: u64,
        event: serde_json::Value,
    ) -> Result<(), Error> {
        let key = self.key(id);
        let Some(sync) = self.syncs.get_mut(&id) else {
            return Ok(());
        };
        match sync.compare(epoch.as_deref()) {
            EpochCheck::Same => {}
            EpochCheck::Stale => return Ok(()),
            EpochCheck::New => {
                // The runner started the stream again. The numbers of the old epoch mean
                // nothing now. This event is not applied: the resync after the reload
                // brings it.
                let result = self.reload(id, 0, true).await;
                if let (Some(sync), Some(epoch)) = (self.syncs.get_mut(&id), &epoch) {
                    // The entries can have a newer epoch than this message. Then the
                    // message is late. Do not reload again for each such message.
                    sync.remember_old(epoch);
                }
                return result;
            }
        }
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
                // The runner replaced an event that was too large for the link. The view
                // misses what it said. The entries have it: reload once. The replaced event
                // keeps its `seq`, so a replay brings it again. Reload only for a `seq` above
                // the last one that caused a reload.
                let too_large = events
                    .iter()
                    .filter(|(_, e)| {
                        e.get("type").and_then(|t| t.as_str()) == Some("perry_event_too_large")
                    })
                    .map(|(seq, _)| *seq)
                    .max();
                if let Some(seq) = too_large
                    && sync.too_large_seq.is_none_or(|last| seq > last)
                {
                    sync.too_large_seq = Some(seq);
                    let last_seq = sync.buf.last_seq;
                    tracing::warn!(session = %id, seq, "event too large: reload the entries");
                    self.reload(id, last_seq, false).await?;
                }
            }
            Pushed::Hole => {
                // While a resync runs, its result handles the hole.
                if !sync.resync_pending {
                    sync.set_pending(true);
                    let last_seq = sync.buf.last_seq;
                    let epoch = sync.epoch.clone();
                    self.inner
                        .update_view(key, |v| v.sync = SyncStatus::Syncing);
                    self.tx
                        .send(&ClientMsg::Resync {
                            session_id: id,
                            last_seq,
                            epoch,
                        })
                        .await?;
                }
            }
            Pushed::Overflow => {
                // The server `last_seq` is not known. Use the one that we have and let the
                // next resync result correct it.
                let last_seq = sync.buf.last_seq;
                self.reload(id, last_seq, false).await?;
            }
        }
        Ok(())
    }

    async fn on_resync_result(
        &mut self,
        id: SessionId,
        status: ResyncStatus,
        epoch: Option<String>,
        server_last_seq: u64,
    ) -> Result<(), Error> {
        let Some(sync) = self.syncs.get_mut(&id) else {
            return Ok(());
        };
        match sync.compare(epoch.as_deref()) {
            EpochCheck::Same => {}
            // The answer to a resync of an epoch that we left. The reload sent a new one.
            EpochCheck::Stale => return Ok(()),
            EpochCheck::New => {
                let result = self.reload(id, server_last_seq, true).await;
                if let (Some(sync), Some(epoch)) = (self.syncs.get_mut(&id), &epoch) {
                    sync.remember_old(epoch);
                }
                return result;
            }
        }
        // `server_last_seq` below `last_seq` is not a restart: live events can arrive between
        // the replay and the result. The epoch tells a restart.
        let behind = sync.buf.last_seq < server_last_seq;
        if status == ResyncStatus::Gap || behind {
            return self.reload(id, server_last_seq, false).await;
        }
        self.finish_sync(id, false).await
    }
}
