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
//! - Each connection has an unbounded channel with a counter. A live message that finds the
//!   counter at the limit removes the connection (a slow client). The client reconnects and
//!   resyncs with the `seq` numbers.
//! - During a resync of a session, the hub holds back the live messages of that session in a
//!   buffer. [`Hub::finish_resync`] then sends the replay, the result, and the buffered
//!   messages that are newer than the replay, all under one lock. So the order is exact.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use perry_protocol::client_ws::ServerMsg;
use perry_protocol::{SessionId, Topic, WorkspaceId};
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

    /// Send a live message. Returns `false` when the connection must go.
    fn deliver(&mut self, msg: ServerMsg, limits: HubLimits) -> bool {
        if let Some(session) = session_of(&msg)
            && let Some((_, buffer)) = self.resyncing.get_mut(&session)
        {
            if buffer.len() >= limits.resync_buffer {
                return false;
            }
            buffer.push(msg);
            return true;
        }
        self.push(msg, Some(limits.queue))
    }
}

#[derive(Default)]
struct Inner {
    next: ConnId,
    conns: HashMap<ConnId, Conn>,
    pending_ui: HashSet<(SessionId, String)>,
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
        true
    }

    /// End a resync. Send the replayed messages, then `result`, then the buffered live
    /// messages. A buffered `session_event` with `seq <= replayed_up_to` is a duplicate.
    ///
    /// Nothing is sent when the resync was cancelled (the access was revoked). The replay
    /// counts against a larger queue limit, so a client that never reads cannot grow the queue.
    pub fn finish_resync(
        &self,
        id: ConnId,
        session: SessionId,
        replay: Vec<ServerMsg>,
        result: ServerMsg,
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
            if let ServerMsg::SessionEvent { seq, .. } = &msg
                && *seq <= replayed_up_to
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

    /// Remember a UI request. Returns `false` if it is already pending.
    pub fn add_pending_ui(&self, session: SessionId, request_id: &str) -> bool {
        self.lock()
            .pending_ui
            .insert((session, request_id.to_owned()))
    }

    /// Take a pending UI request. Only the first caller gets `true`. That caller wins.
    pub fn claim_pending_ui(&self, session: SessionId, request_id: &str) -> bool {
        self.lock()
            .pending_ui
            .remove(&(session, request_id.to_owned()))
    }

    /// Put a claimed request back, after a failed forward.
    pub fn restore_pending_ui(&self, session: SessionId, request_id: &str) {
        self.add_pending_ui(session, request_id);
    }

    /// Whether the session has a pending UI request.
    pub fn has_pending_ui(&self, session: SessionId) -> bool {
        self.lock().pending_ui.iter().any(|(s, _)| *s == session)
    }

    /// Take all pending UI requests of a session.
    pub fn take_session_pending_ui(&self, session: SessionId) -> Vec<String> {
        let mut inner = self.lock();
        let ids: Vec<String> = inner
            .pending_ui
            .iter()
            .filter(|(s, _)| *s == session)
            .map(|(_, r)| r.clone())
            .collect();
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
    fn slow_client_is_removed_at_the_queue_limit() {
        let hub = Hub::new(HubLimits {
            queue: 2,
            resync_buffer: 10,
        });
        let mut slow = hub.register("u".to_owned());
        let mut fast = hub.register("u".to_owned());
        let topic = Topic::Session(session());
        hub.subscribe(slow.id, topic, ws(WS_A));
        hub.subscribe(fast.id, topic, ws(WS_A));
        for seq in 1..=3 {
            hub.publish(ws(WS_A), &[topic], &event(seq));
            // The fast client reads each message at once.
            fast.queued
                .fetch_sub(seqs(&mut fast.rx).len(), Ordering::AcqRel);
        }
        assert_eq!(hub.connection_count(), 1);
        // The slow client got two messages and then its channel ended.
        assert_eq!(seqs(&mut slow.rx), ["e1", "e2"]);
        assert!(slow.rx.try_recv().is_err());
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
            },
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
            },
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
                    },
                    3,
                );
            }
        }
        // The client never read. The second replay (4 + 4 messages) passes the limit of 5.
        assert_eq!(hub.connection_count(), 0);
    }

    #[test]
    fn pending_ui_requests_have_one_winner() {
        let hub = Hub::new(HubLimits::default());
        assert!(hub.add_pending_ui(session(), "r1"));
        assert!(!hub.add_pending_ui(session(), "r1"));
        assert!(hub.has_pending_ui(session()));
        assert!(hub.claim_pending_ui(session(), "r1"));
        assert!(!hub.claim_pending_ui(session(), "r1"));
        hub.restore_pending_ui(session(), "r1");
        assert_eq!(hub.take_session_pending_ui(session()), ["r1"]);
        assert!(!hub.has_pending_ui(session()));
    }
}
