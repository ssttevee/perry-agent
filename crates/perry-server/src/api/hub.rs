//! The client WebSocket hub.
//!
//! The hub keeps the connections, their topic subscriptions and the pending extension UI
//! requests. It does no I/O and no database access. All state is in one `std::sync::Mutex`.
//! The lock is never held across an `await`.
//!
//! Rules:
//!
//! - A subscription records the workspace of the topic. A message for a workspace reaches
//!   only the subscriptions with the same workspace. A runner of workspace A cannot send
//!   events to the subscribers of a session in workspace B.
//! - Each connection has an unbounded channel with a counter. A live `session_event` that finds
//!   the counter at the limit is dropped. The hub sends one `gap` message for the session
//!   (it does not count against the limit) and sends no more events of that session to the
//!   connection until the client sends `resync`. Another live message (for example a
//!   `ui_request`) that finds the counter at the limit removes the connection (a slow client).
//!   The client reconnects and resyncs with the `seq` numbers.
//! - The hub keeps the full pending UI requests. A new subscription of a session gets them
//!   in the same step that adds the subscription, so no request falls between the two.
//! - During a resync of a session, the hub holds back the live messages of that session in a
//!   buffer. [`Hub::finish_resync`] then sends the replay, the result, and the buffered
//!   messages that are newer than the replay, all under one lock. So the order is exact.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use perry_protocol::client_ws::ServerMsg;
use perry_protocol::{SessionId, TerminalId, Topic, WorkspaceId};
use serde_json::Value;
use tokio::sync::mpsc;

/// The ID of one WebSocket connection.
pub type ConnId = u64;

/// Limits of the hub.
#[derive(Debug, Clone, Copy)]
pub struct HubLimits {
    /// Most queued messages for one connection.
    pub queue: usize,
    /// Most buffered live messages for one session during a resync.
    pub resync_buffer: usize,
}

impl Default for HubLimits {
    fn default() -> Self {
        Self {
            queue: 1024,
            resync_buffer: 4096,
        }
    }
}

/// What the connection task gets from [`Hub::register`].
pub struct ConnHandle {
    pub id: ConnId,
    /// The messages to send. Call `queued.fetch_sub(1)` for each message that you take.
    pub rx: mpsc::UnboundedReceiver<ServerMsg>,
    pub queued: Arc<AtomicUsize>,
}

struct Conn {
    user_id: String,
    tx: mpsc::UnboundedSender<ServerMsg>,
    queued: Arc<AtomicUsize>,
    /// Subscribed topics and the workspace that each topic belongs to.
    subs: HashMap<Topic, WorkspaceId>,
    /// Sessions in a resync, with the live messages that wait for the replay.
    resyncing: HashMap<SessionId, (WorkspaceId, Vec<ServerMsg>)>,
    /// Sessions for which the hub dropped events and sent `gap`. The hub sends no events of
    /// these sessions until the client sends `resync`.
    gapped: HashSet<SessionId>,
}

impl Conn {
    fn push(&self, msg: ServerMsg, limit: Option<usize>) -> bool {
        if let Some(limit) = limit
            && self.queued.load(Ordering::Acquire) >= limit
        {
            return false;
        }
        self.queued.fetch_add(1, Ordering::AcqRel);
        self.tx.send(msg).is_ok()
    }

    /// Tell the client that events of `session` are lost. Send it once, then suppress the
    /// events until the client resyncs. The message does not count against the queue limit.
    fn gap(&mut self, session: SessionId) -> bool {
        if !self.gapped.insert(session) {
            return true;
        }
        self.push(
            ServerMsg::Gap {
                session_id: session,
            },
            None,
        )
    }

    /// Send a live message. Returns `false` when the connection must go.
    fn deliver(&mut self, msg: ServerMsg, limits: HubLimits) -> bool {
        let is_event = matches!(msg, ServerMsg::SessionEvent { .. });
        if let Some(session) = session_of(&msg) {
            if is_event && self.gapped.contains(&session) {
                // The client resyncs from its last `seq` and gets this event then.
                return true;
            }
            if let Some((_, buffer)) = self.resyncing.get_mut(&session) {
                if buffer.len() >= limits.resync_buffer {
                    return false;
                }
                buffer.push(msg);
                return true;
            }
            if is_event && self.queued.load(Ordering::Acquire) >= limits.queue {
                return self.gap(session);
            }
        }
        self.push(msg, Some(limits.queue))
    }
}

/// The result of [`Hub::send_terminal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalSend {
    /// The message is queued.
    Sent,
    /// The queue of the connection was full. The hub dropped the output and queued one
    /// `terminal_gap` instead. The caller sends no more output of the terminal to this
    /// connection until the client subscribes again.
    Gapped,
    /// The connection is gone, or it is not subscribed to the terminal any more.
    Gone,
}

/// A pending UI request that a caller took with [`Hub::claim_pending_ui`].
#[derive(Debug, Clone)]
pub struct PendingUiClaim {
    workspace: WorkspaceId,
    request: Value,
}

/// An extension UI request that waits for an answer.
struct PendingUi {
    workspace: WorkspaceId,
    request: Value,
    /// The server made the request (a confirmation of an agent action, WI-158), not pi. The
    /// runner does not know it, so a status event of the runner does not end it.
    server: bool,
}

#[derive(Default)]
struct Inner {
    next: ConnId,
    conns: HashMap<ConnId, Conn>,
    pending_ui: HashMap<(SessionId, String), PendingUi>,
}

/// The hub.
pub struct Hub {
    inner: Mutex<Inner>,
    limits: HubLimits,
}

/// The session that a message is about, if any.
fn session_of(msg: &ServerMsg) -> Option<SessionId> {
    match msg {
        ServerMsg::SessionEvent { session_id, .. }
        | ServerMsg::UiRequest { session_id, .. }
        | ServerMsg::UiResolved { session_id, .. } => Some(*session_id),
        ServerMsg::SessionUpdated { session } => Some(session.id),
        _ => None,
    }
}

impl Hub {
    pub fn new(limits: HubLimits) -> Self {
        Self {
            inner: Mutex::default(),
            limits,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Add a connection.
    pub fn register(&self, user_id: String) -> ConnHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        let queued = Arc::new(AtomicUsize::new(0));
        let mut inner = self.lock();
        inner.next += 1;
        let id = inner.next;
        inner.conns.insert(
            id,
            Conn {
                user_id,
                tx,
                queued: queued.clone(),
                subs: HashMap::new(),
                resyncing: HashMap::new(),
                gapped: HashSet::new(),
            },
        );
        ConnHandle { id, rx, queued }
    }

    /// Remove a connection. Its receiver ends.
    pub fn unregister(&self, id: ConnId) {
        self.lock().conns.remove(&id);
    }

    /// The number of open connections.
    pub fn connection_count(&self) -> usize {
        self.lock().conns.len()
    }

    /// Subscribe a connection. The caller has checked the access to `workspace`.
    pub fn subscribe(&self, id: ConnId, topic: Topic, workspace: WorkspaceId) {
        if let Some(conn) = self.lock().conns.get_mut(&id) {
            conn.subs.insert(topic, workspace);
        }
    }

    /// Subscribe a connection to a session topic and queue the UI requests that still wait
    /// for an answer, in one step. A request that arrives later reaches the connection as a
    /// live message. The client keeps one request for each ID, so a request can come twice.
    pub fn subscribe_with_pending(&self, id: ConnId, topic: Topic, workspace: WorkspaceId) {
        let mut inner = self.lock();
        let mut pending: Vec<(String, Value)> = match topic {
            Topic::Session(session) => inner
                .pending_ui
                .iter()
                .filter(|((s, _), p)| *s == session && p.workspace == workspace)
                .map(|((_, r), p)| (r.clone(), p.request.clone()))
                .collect(),
            Topic::Workspace(_) | Topic::Terminal(_) => Vec::new(),
        };
        pending.sort_by(|a, b| a.0.cmp(&b.0));
        let limit = Some(self.limits.queue.max(1) * 2);
        let Some(conn) = inner.conns.get_mut(&id) else {
            return;
        };
        conn.subs.insert(topic, workspace);
        if let Topic::Session(session) = topic {
            let mut ok = true;
            for (_, request) in pending {
                ok = ok
                    && conn.push(
                        ServerMsg::UiRequest {
                            session_id: session,
                            request,
                        },
                        limit,
                    );
            }
            if !ok {
                tracing::warn!(conn = id, "closing a slow websocket client");
                inner.conns.remove(&id);
            }
        }
    }

    /// Is the connection subscribed to the topic?
    pub fn is_subscribed(&self, id: ConnId, topic: &Topic) -> bool {
        self.lock()
            .conns
            .get(&id)
            .is_some_and(|c| c.subs.contains_key(topic))
    }

    pub fn unsubscribe(&self, id: ConnId, topic: &Topic) {
        if let Some(conn) = self.lock().conns.get_mut(&id) {
            conn.subs.remove(topic);
        }
    }

    /// Remove all subscriptions of a user in a workspace (for example after a member is removed).
    pub fn revoke(&self, user_id: &str, workspace: WorkspaceId) {
        for conn in self.lock().conns.values_mut() {
            if conn.user_id == user_id {
                conn.subs.retain(|_, ws| *ws != workspace);
                conn.gapped.clear();
                // A resync that is in flight for this workspace must not deliver any more.
                conn.resyncing.retain(|_, (ws, _)| *ws != workspace);
            }
        }
    }

    /// Remove all subscriptions of a workspace (for example after the workspace is deleted).
    pub fn drop_workspace(&self, workspace: WorkspaceId) {
        for conn in self.lock().conns.values_mut() {
            conn.subs.retain(|_, ws| *ws != workspace);
            conn.resyncing.retain(|_, (ws, _)| *ws != workspace);
        }
    }

    /// Tell the subscribers of a session that events are lost (for example the runner buffer
    /// had a gap). Each subscriber gets one `gap` and no events of the session until it sends
    /// `resync`.
    pub fn publish_gap(&self, workspace: WorkspaceId, session: SessionId) {
        let topic = Topic::Session(session);
        let mut inner = self.lock();
        let mut dead = Vec::new();
        for (id, conn) in inner.conns.iter_mut() {
            if conn.subs.get(&topic) == Some(&workspace) && !conn.gap(session) {
                dead.push(*id);
            }
        }
        for id in dead {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
        }
    }

    /// Like [`Hub::publish_gap`] for every subscribed session of every connection. The server
    /// uses it when its own receiver of runner events lagged and it does not know which
    /// sessions lost events.
    pub fn publish_gap_all(&self) {
        let mut inner = self.lock();
        let mut dead = Vec::new();
        for (id, conn) in inner.conns.iter_mut() {
            let sessions: Vec<SessionId> = conn
                .subs
                .keys()
                .filter_map(|t| match t {
                    Topic::Session(s) => Some(*s),
                    Topic::Workspace(_) | Topic::Terminal(_) => None,
                })
                .collect();
            for session in sessions {
                if !conn.gap(session) {
                    dead.push(*id);
                    break;
                }
            }
        }
        for id in dead {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
        }
    }

    /// Send a terminal message (`terminal_output`, `terminal_replay`, `terminal_gap` or
    /// `terminal_exited`) to one connection that is subscribed to `terminal:<id>`.
    ///
    /// - Output that finds the queue full is dropped. The hub queues one `terminal_gap`, which
    ///   does not count against the limit, and returns [`TerminalSend::Gapped`].
    /// - A replay or an exit uses a larger limit. A connection that is over it is removed (a
    ///   slow client).
    pub fn send_terminal(&self, id: ConnId, terminal: TerminalId, msg: ServerMsg) -> TerminalSend {
        let mut inner = self.lock();
        let Some(conn) = inner.conns.get_mut(&id) else {
            return TerminalSend::Gone;
        };
        if !conn.subs.contains_key(&Topic::Terminal(terminal)) {
            return TerminalSend::Gone;
        }
        let result = match msg {
            ServerMsg::TerminalOutput { .. } | ServerMsg::TerminalResized { .. } => {
                if conn.queued.load(Ordering::Acquire) >= self.limits.queue {
                    let _ = conn.push(
                        ServerMsg::TerminalGap {
                            terminal_id: terminal,
                        },
                        None,
                    );
                    return TerminalSend::Gapped;
                }
                conn.push(msg, None)
            }
            // A gap message never counts against the limit.
            ServerMsg::TerminalGap { .. } => conn.push(msg, None),
            _ => conn.push(msg, Some(self.limits.resync_buffer.max(self.limits.queue))),
        };
        if result {
            TerminalSend::Sent
        } else {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
            TerminalSend::Gone
        }
    }

    /// Send one message to one connection, now. Used for answers to client messages.
    pub fn send_to(&self, id: ConnId, msg: ServerMsg) {
        let mut inner = self.lock();
        let alive = inner
            .conns
            .get_mut(&id)
            .is_none_or(|conn| conn.deliver(msg, self.limits));
        if !alive {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
        }
    }

    /// All connections with their user ids (for the messages that go to users, not to topics).
    pub fn connections(&self) -> Vec<(ConnId, String)> {
        self.lock()
            .conns
            .iter()
            .map(|(id, conn)| (*id, conn.user_id.clone()))
            .collect()
    }

    /// The connections that are subscribed to one of `topics` in `workspace`.
    pub fn recipients(&self, workspace: WorkspaceId, topics: &[Topic]) -> Vec<(ConnId, String)> {
        self.lock()
            .conns
            .iter()
            .filter(|(_, conn)| topics.iter().any(|t| conn.subs.get(t) == Some(&workspace)))
            .map(|(id, conn)| (*id, conn.user_id.clone()))
            .collect()
    }

    /// Send a message once to each connection that is subscribed to one of `topics` in `workspace`.
    pub fn publish(&self, workspace: WorkspaceId, topics: &[Topic], msg: &ServerMsg) {
        let mut inner = self.lock();
        let mut dead = Vec::new();
        for (id, conn) in inner.conns.iter_mut() {
            if topics.iter().any(|t| conn.subs.get(t) == Some(&workspace))
                && !conn.deliver(msg.clone(), self.limits)
            {
                dead.push(*id);
            }
        }
        for id in dead {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
        }
    }

    /// Like [`Hub::publish`], but only for the connections of one user. The marks of a
    /// session are private to the user (design v2 section 4.4).
    pub fn publish_to_user(
        &self,
        user_id: &str,
        workspace: WorkspaceId,
        topics: &[Topic],
        msg: &ServerMsg,
    ) {
        let mut inner = self.lock();
        let mut dead = Vec::new();
        for (id, conn) in inner.conns.iter_mut() {
            if conn.user_id == user_id
                && topics.iter().any(|t| conn.subs.get(t) == Some(&workspace))
                && !conn.deliver(msg.clone(), self.limits)
            {
                dead.push(*id);
            }
        }
        for id in dead {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
        }
    }

    /// Start a resync. Live messages of the session wait until [`Hub::finish_resync`].
    /// Returns `false` when this connection already has a resync for the session, or when
    /// the connection is gone. The caller has checked the access to `workspace`.
    pub fn begin_resync(&self, id: ConnId, session: SessionId, workspace: WorkspaceId) -> bool {
        let mut inner = self.lock();
        let Some(conn) = inner.conns.get_mut(&id) else {
            return false;
        };
        if conn.resyncing.contains_key(&session) {
            return false;
        }
        conn.resyncing.insert(session, (workspace, Vec::new()));
        // The client asks for the missed events now. Live events wait in the buffer.
        conn.gapped.remove(&session);
        true
    }

    /// End a resync. Send the replayed messages, then `result`, then the buffered live
    /// messages. A buffered `session_event` of the same epoch with `seq <= replayed_up_to` is
    /// a duplicate. An event of another epoch is never a duplicate: its numbers start again.
    /// An unknown epoch (`None`) counts as the same epoch.
    ///
    /// Nothing is sent when the resync was cancelled (the access was revoked). The replay
    /// counts against a larger queue limit, so a client that never reads cannot grow the queue.
    pub fn finish_resync(
        &self,
        id: ConnId,
        session: SessionId,
        replay: Vec<ServerMsg>,
        result: ServerMsg,
        epoch: Option<&str>,
        replayed_up_to: u64,
    ) {
        let limit = Some(self.limits.resync_buffer.max(self.limits.queue));
        let mut inner = self.lock();
        let Some(conn) = inner.conns.get_mut(&id) else {
            return;
        };
        let Some((_, buffered)) = conn.resyncing.remove(&session) else {
            return;
        };
        let mut ok = replay.into_iter().all(|m| conn.push(m, limit));
        ok = ok && conn.push(result, limit);
        for msg in buffered {
            if let ServerMsg::SessionEvent {
                seq,
                epoch: event_epoch,
                ..
            } = &msg
                && *seq <= replayed_up_to
                && match (epoch, event_epoch.as_deref()) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                }
            {
                continue;
            }
            ok = ok && conn.push(msg, limit);
        }
        if !ok {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
        }
    }

    // ---- pending extension UI requests (design section 9.4) ----

    /// Remember a UI request with its full body. Returns `false` if it is already pending.
    pub fn add_pending_ui(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        request_id: &str,
        request: Value,
    ) -> bool {
        match self
            .lock()
            .pending_ui
            .entry((session, request_id.to_owned()))
        {
            std::collections::hash_map::Entry::Occupied(_) => false,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(PendingUi {
                    workspace,
                    request,
                    server: false,
                });
                true
            }
        }
    }

    /// Remember a UI request that the server made (WI-158). Returns `false` if it is already
    /// pending. [`Hub::take_session_pending_ui`] does not take it. End it with
    /// [`Hub::remove_pending_ui`].
    pub fn add_pending_server_ui(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        request_id: &str,
        request: Value,
    ) -> bool {
        match self
            .lock()
            .pending_ui
            .entry((session, request_id.to_owned()))
        {
            std::collections::hash_map::Entry::Occupied(_) => false,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(PendingUi {
                    workspace,
                    request,
                    server: true,
                });
                true
            }
        }
    }

    /// Remove one pending UI request. Returns whether it was there.
    pub fn remove_pending_ui(&self, session: SessionId, request_id: &str) -> bool {
        self.lock()
            .pending_ui
            .remove(&(session, request_id.to_owned()))
            .is_some()
    }

    /// Take a pending UI request. Only the first caller gets it. That caller wins. The
    /// caller can give the result to [`Hub::restore_pending_ui`].
    pub fn claim_pending_ui(&self, session: SessionId, request_id: &str) -> Option<PendingUiClaim> {
        self.lock()
            .pending_ui
            .remove(&(session, request_id.to_owned()))
            .map(|p| PendingUiClaim {
                workspace: p.workspace,
                request: p.request,
            })
    }

    /// Put a claimed request back, after a failed forward. A client that subscribed while
    /// the request was claimed did not get it. Send it again to all subscribers of the
    /// session. A client keeps one request for each ID, so a second copy does no harm.
    pub fn restore_pending_ui(&self, session: SessionId, request_id: &str, claim: PendingUiClaim) {
        let mut inner = self.lock();
        let workspace = claim.workspace;
        let request = claim.request.clone();
        inner.pending_ui.insert(
            (session, request_id.to_owned()),
            PendingUi {
                workspace: claim.workspace,
                request: claim.request,
                server: false,
            },
        );
        let topic = Topic::Session(session);
        let limits = self.limits;
        let mut dead = Vec::new();
        for (id, conn) in inner.conns.iter_mut() {
            if conn.subs.get(&topic) == Some(&workspace)
                && !conn.deliver(
                    ServerMsg::UiRequest {
                        session_id: session,
                        request: request.clone(),
                    },
                    limits,
                )
            {
                dead.push(*id);
            }
        }
        for id in dead {
            tracing::warn!(conn = id, "closing a slow websocket client");
            inner.conns.remove(&id);
        }
    }

    /// Whether the session has a pending UI request.
    pub fn has_pending_ui(&self, session: SessionId) -> bool {
        self.lock().pending_ui.keys().any(|(s, _)| *s == session)
    }

    /// Take all pending UI requests of pi for a session. The requests that the server made
    /// stay (see [`Hub::add_pending_server_ui`]).
    pub fn take_session_pending_ui(&self, session: SessionId) -> Vec<String> {
        let mut inner = self.lock();
        let mut ids: Vec<String> = inner
            .pending_ui
            .iter()
            .filter(|((s, _), p)| *s == session && !p.server)
            .map(|((_, r), _)| r.clone())
            .collect();
        ids.sort();
        for r in &ids {
            inner.pending_ui.remove(&(session, r.clone()));
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_protocol::client_ws::ResyncStatus;
    use serde_json::json;

    const WS_A: &str = "018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a";
    const WS_B: &str = "018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8b";
    const S1: &str = "018f6b2e-7c3c-7000-8000-000000000002";

    fn ws(s: &str) -> WorkspaceId {
        s.parse().unwrap()
    }
    fn session() -> SessionId {
        S1.parse().unwrap()
    }
    fn event(seq: u64) -> ServerMsg {
        ServerMsg::SessionEvent {
            session_id: session(),
            epoch: None,
            seq,
            event: json!({}),
        }
    }
    fn seqs(rx: &mut mpsc::UnboundedReceiver<ServerMsg>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            out.push(match msg {
                ServerMsg::SessionEvent { seq, .. } => format!("e{seq}"),
                ServerMsg::ResyncResult { .. } => "result".to_owned(),
                other => format!("{other:?}"),
            });
        }
        out
    }

    #[test]
    fn slow_client_gets_a_gap_and_no_more_events_until_it_resyncs() {
        let hub = Hub::new(HubLimits {
            queue: 2,
            resync_buffer: 10,
        });
        let mut slow = hub.register("u".to_owned());
        let mut fast = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(slow.id, topic, ws(WS_A));
        hub.subscribe(fast.id, topic, ws(WS_A));
        for seq in 1..=4 {
            hub.publish(ws(WS_A), &[topic], &event(seq));
            // The fast client reads each message at once.
            fast.queued
                .fetch_sub(seqs(&mut fast.rx).len(), Ordering::AcqRel);
        }
        // The connection stays. The slow client got two events and one gap. The gap does not
        // count against the limit, and the hub suppresses the events after it.
        assert_eq!(hub.connection_count(), 2);
        let got = seqs(&mut slow.rx);
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(&got[..2], ["e1", "e2"]);
        assert!(got[2].starts_with("Gap"), "{got:?}");
        // The client reads, asks for a resync, and gets the replay and the live events again.
        slow.queued.store(0, Ordering::Release);
        assert!(hub.begin_resync(slow.id, session(), ws(WS_A)));
        hub.publish(ws(WS_A), &[topic], &event(5));
        hub.finish_resync(
            slow.id,
            session(),
            vec![event(3), event(4)],
            ServerMsg::ResyncResult {
                session_id: session(),
                status: ResyncStatus::Replayed,
                last_seq: 4,
                epoch: None,
            },
            None,
            4,
        );
        assert_eq!(seqs(&mut slow.rx), ["e3", "e4", "result", "e5"]);
    }

    #[test]
    fn a_runner_gap_reaches_each_subscriber_once() {
        let hub = Hub::new(HubLimits::default());
        let mut a = hub.register("u".to_owned());
        let mut other = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(a.id, topic, ws(WS_A));
        hub.publish_gap(ws(WS_A), session());
        hub.publish_gap(ws(WS_A), session());
        hub.publish(ws(WS_A), &[topic], &event(9));
        let got = seqs(&mut a.rx);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].starts_with("Gap"));
        assert!(seqs(&mut other.rx).is_empty());
        // A resync of the session opens the stream again.
        assert!(hub.begin_resync(a.id, session(), ws(WS_A)));
        hub.publish_gap_all();
        let got = seqs(&mut a.rx);
        assert_eq!(got.len(), 1, "{got:?}");
    }

    #[test]
    fn buffered_events_of_a_new_epoch_are_not_duplicates() {
        let hub = Hub::new(HubLimits::default());
        let mut conn = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(conn.id, topic, ws(WS_A));
        assert!(hub.begin_resync(conn.id, session(), ws(WS_A)));
        let in_epoch = |epoch: &str, seq| ServerMsg::SessionEvent {
            session_id: session(),
            epoch: Some(epoch.to_owned()),
            seq,
            event: json!({}),
        };
        hub.publish(ws(WS_A), &[topic], &in_epoch("a", 5));
        hub.publish(ws(WS_A), &[topic], &in_epoch("b", 1));
        hub.finish_resync(
            conn.id,
            session(),
            Vec::new(),
            ServerMsg::ResyncResult {
                session_id: session(),
                status: ResyncStatus::Gap,
                last_seq: 9,
                epoch: Some("a".to_owned()),
            },
            Some("a"),
            9,
        );
        // The event of epoch a (seq 5 <= 9) is a duplicate. The event of epoch b is new.
        assert_eq!(seqs(&mut conn.rx), ["result", "e1"]);
    }

    #[test]
    fn a_new_subscription_gets_the_pending_ui_requests() {
        let hub = Hub::new(HubLimits::default());
        let mut conn = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        assert!(hub.add_pending_ui(ws(WS_A), session(), "r1", json!({"id": "r1"})));
        assert!(hub.add_pending_ui(ws(WS_A), session(), "r2", json!({"id": "r2"})));
        // A request of another workspace never goes to this subscriber.
        assert!(hub.add_pending_ui(ws(WS_B), session(), "r3", json!({"id": "r3"})));
        hub.subscribe_with_pending(conn.id, topic, ws(WS_A));
        let ids: Vec<String> = std::iter::from_fn(|| conn.rx.try_recv().ok())
            .map(|m| match m {
                ServerMsg::UiRequest { request, .. } => request["id"].as_str().unwrap().to_owned(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(ids, ["r1", "r2"]);
        // The subscription is active.
        hub.publish(ws(WS_A), &[topic], &event(1));
        assert_eq!(seqs(&mut conn.rx), ["e1"]);
    }

    #[test]
    fn a_subscription_only_gets_messages_of_its_workspace() {
        let hub = Hub::new(HubLimits::default());
        let mut conn = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(conn.id, topic, ws(WS_A));
        hub.publish(ws(WS_B), &[topic], &event(1));
        assert!(seqs(&mut conn.rx).is_empty());
        hub.publish(ws(WS_A), &[topic], &event(2));
        assert_eq!(seqs(&mut conn.rx), ["e2"]);
        hub.revoke("u", ws(WS_A));
        hub.publish(ws(WS_A), &[topic], &event(3));
        assert!(seqs(&mut conn.rx).is_empty());
    }

    #[test]
    fn resync_holds_live_messages_and_drops_duplicates() {
        let hub = Hub::new(HubLimits::default());
        let mut conn = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(conn.id, topic, ws(WS_A));
        hub.publish(ws(WS_A), &[topic], &event(1));
        assert!(hub.begin_resync(conn.id, session(), ws(WS_A)));
        hub.publish(ws(WS_A), &[topic], &event(3));
        hub.publish(ws(WS_A), &[topic], &event(4));
        hub.publish(ws(WS_A), &[topic], &event(5));
        assert_eq!(seqs(&mut conn.rx), ["e1"]);
        hub.finish_resync(
            conn.id,
            session(),
            vec![event(2), event(3), event(4)],
            ServerMsg::ResyncResult {
                session_id: session(),
                status: ResyncStatus::Replayed,
                last_seq: 4,
                epoch: None,
            },
            None,
            4,
        );
        assert_eq!(seqs(&mut conn.rx), ["e2", "e3", "e4", "result", "e5"]);
    }

    #[test]
    fn resync_buffer_overflow_removes_the_connection() {
        let hub = Hub::new(HubLimits {
            queue: 100,
            resync_buffer: 2,
        });
        let conn = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(conn.id, topic, ws(WS_A));
        assert!(hub.begin_resync(conn.id, session(), ws(WS_A)));
        for seq in 1..=3 {
            hub.publish(ws(WS_A), &[topic], &event(seq));
        }
        assert_eq!(hub.connection_count(), 0);
    }

    #[test]
    fn revoke_cancels_a_resync_in_flight() {
        let hub = Hub::new(HubLimits::default());
        let mut conn = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(conn.id, topic, ws(WS_A));
        assert!(hub.begin_resync(conn.id, session(), ws(WS_A)));
        // A second resync of the same session is refused.
        assert!(!hub.begin_resync(conn.id, session(), ws(WS_A)));
        hub.revoke("u", ws(WS_A));
        hub.finish_resync(
            conn.id,
            session(),
            vec![event(1)],
            ServerMsg::ResyncResult {
                session_id: session(),
                status: ResyncStatus::Replayed,
                last_seq: 1,
                epoch: None,
            },
            None,
            1,
        );
        assert!(seqs(&mut conn.rx).is_empty());
    }

    #[test]
    fn repeated_replays_cannot_grow_the_queue_without_limit() {
        let hub = Hub::new(HubLimits {
            queue: 2,
            resync_buffer: 5,
        });
        let conn = hub.register("u".to_owned());
        for _ in 0..3 {
            if hub.begin_resync(conn.id, session(), ws(WS_A)) {
                hub.finish_resync(
                    conn.id,
                    session(),
                    vec![event(1), event(2), event(3)],
                    ServerMsg::ResyncResult {
                        session_id: session(),
                        status: ResyncStatus::Replayed,
                        last_seq: 3,
                        epoch: None,
                    },
                    None,
                    3,
                );
            }
        }
        // The client never read. The second replay (4 + 4 messages) passes the limit of 5.
        assert_eq!(hub.connection_count(), 0);
    }

    #[test]
    fn a_restored_request_reaches_a_client_that_subscribed_during_the_claim() {
        let hub = Hub::new(HubLimits::default());
        let mut conn = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        assert!(hub.add_pending_ui(ws(WS_A), session(), "r1", json!({"id": "r1"})));
        let claim = hub.claim_pending_ui(session(), "r1").unwrap();
        // The client subscribes while the answer is on its way. It gets no request now.
        hub.subscribe_with_pending(conn.id, topic, ws(WS_A));
        assert!(seqs(&mut conn.rx).is_empty());
        // The forward fails. The request is open again, and the client must see it.
        hub.restore_pending_ui(session(), "r1", claim);
        let got = conn.rx.try_recv().expect("the request comes again");
        assert!(matches!(got, ServerMsg::UiRequest { request, .. } if request["id"] == "r1"));
    }

    #[test]
    fn a_request_of_the_server_stays_when_pi_requests_are_taken() {
        let hub = Hub::new(HubLimits::default());
        assert!(hub.add_pending_ui(ws(WS_A), session(), "pi-1", json!({"id": "pi-1"})));
        assert!(hub.add_pending_server_ui(ws(WS_A), session(), "srv-1", json!({"id": "srv-1"})));
        assert!(!hub.add_pending_server_ui(ws(WS_A), session(), "srv-1", json!({"id": "srv-1"})));
        // The runner says that the session no longer waits: only the pi request goes.
        assert_eq!(hub.take_session_pending_ui(session()), ["pi-1"]);
        assert!(hub.has_pending_ui(session()));
        assert!(hub.remove_pending_ui(session(), "srv-1"));
        assert!(!hub.remove_pending_ui(session(), "srv-1"));
        assert!(!hub.has_pending_ui(session()));
    }

    #[test]
    fn pending_ui_requests_have_one_winner() {
        let hub = Hub::new(HubLimits::default());
        let body = json!({"id": "r1"});
        assert!(hub.add_pending_ui(ws(WS_A), session(), "r1", body.clone()));
        assert!(!hub.add_pending_ui(ws(WS_A), session(), "r1", body));
        assert!(hub.has_pending_ui(session()));
        let claim = hub.claim_pending_ui(session(), "r1").expect("first claim");
        assert!(hub.claim_pending_ui(session(), "r1").is_none());
        hub.restore_pending_ui(session(), "r1", claim);
        assert_eq!(hub.take_session_pending_ui(session()), ["r1"]);
        assert!(!hub.has_pending_ui(session()));
    }
}
