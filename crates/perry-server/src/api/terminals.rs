//! Terminals: the REST endpoints, the registry and the relay (design-v2 section 8.3).
//!
//! The runner keeps the shells. The server keeps a registry of the open terminals (in memory)
//! and relays between the clients and the runner:
//!
//! - A client subscribes to `terminal:<id>`. The server asks the runner for a replay and sends
//!   it first. While the replay is on its way, the client is *pending* and the live output
//!   waits in a bounded buffer. When the replay arrives, the server sends it, then the
//!   buffered output after its end, and the client is *live*. The offsets make this exact:
//!   output before the end of the replay is already in the replay.
//! - Each output chunk has an offset. A chunk that does not start at the next expected offset
//!   shows lost output: all watchers get `terminal_gap` and subscribe again.
//! - A watcher whose connection queue is full gets `terminal_gap` (see
//!   [`Hub::send_terminal`](super::hub::Hub::send_terminal)) and no output until it subscribes
//!   again.
//! - The runner holds the server activity guard of a terminal while it has a watcher. The
//!   server calls `terminal_subscribe` for each watcher and `terminal_unsubscribe` when the
//!   last watcher goes.
//! - Terminals do not live through a runner restart: the registry then ends them with the
//!   reason `runner_restarted`.
//! - A restart of the server forgets the registry. On each connect to a runner the server asks
//!   it for `terminal_list` and adds the terminals that it does not know
//!   ([`Registry::recover`]). The runner keeps the title, the creator and the time.
//! - A session has at most [`MAX_TERMINALS_PER_SESSION`] terminals. A create reserves a slot
//!   before it calls the runner, so that parallel creates cannot pass the limit.
//! - The input of a terminal has a token bucket (1 MiB/s, burst 1 MiB). A client that goes over
//!   it gets an `error` message with the code `rate_limited` and the bytes are dropped.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::Json;
use axum::extract::State;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::rest::{CreateTerminalRequest, List};
use perry_protocol::terminal::{
    self, INPUT_BURST_BYTES, INPUT_BYTES_PER_SECOND, MAX_INPUT_BYTES, MAX_TERMINALS_PER_SESSION,
};
use perry_protocol::{
    SessionId, Terminal, TerminalExitReason, TerminalId, Topic, UserId, WorkspaceId,
};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::hub::{ConnId, Hub, TerminalSend};
use super::mapping;
use super::runner::{RunnerError, TerminalOpen, TerminalReplay};
use super::state::AppState;
use crate::db::Action;
use crate::identity::AuthenticatedUser;

/// The most output that waits for the replay of one pending watcher.
const PENDING_BYTES: usize = 8 * 1024 * 1024;

enum Watcher {
    /// The replay is not here yet. `chunks` holds the live output.
    Pending {
        /// The number of this subscribe. Only the replay of this attempt completes the watch.
        attempt: u64,
        chunks: VecDeque<(u64, Vec<u8>)>,
        bytes: usize,
    },
    Live,
    /// The client lost output. It gets no more until it subscribes again.
    Gapped,
}

struct Entry {
    terminal: Terminal,
    workspace: WorkspaceId,
    /// The offset that the next live chunk must have. `None` before the first chunk.
    next: Option<u64>,
    watchers: HashMap<ConnId, Watcher>,
    /// Runner calls that change the watch state of this terminal (`terminal_subscribe` and
    /// `terminal_unsubscribe`) hold this lock, so that they reach the runner in order.
    ops: Arc<tokio::sync::Mutex<()>>,
    /// The token bucket of the input.
    bucket: Bucket,
}

/// A slot for a terminal that the runner is about to open. Dropping it frees the slot.
pub struct Reservation<'a> {
    registry: &'a Registry,
    session_id: SessionId,
    title: String,
}

impl Reservation<'_> {
    /// The title for the new terminal.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The runner opened the terminal. Add it and use the slot. When the exit of the terminal
    /// came before this call, the terminal is not added, and the result has `exited` set.
    pub fn commit(self, workspace: WorkspaceId, terminal: Terminal) -> Terminal {
        self.commit_checked(workspace, terminal, None)
    }

    /// Like [`Reservation::commit`], for a terminal on an executor. `epoch` is what
    /// [`Registry::executor_epoch`] gave before the open. When the connection of the executor
    /// was lost since then, the terminal is gone: it is not added, and `exited` is set.
    pub fn commit_on_executor(
        self,
        workspace: WorkspaceId,
        terminal: Terminal,
        epoch: u64,
    ) -> Terminal {
        self.commit_checked(workspace, terminal, Some(epoch))
    }

    fn commit_checked(
        self,
        workspace: WorkspaceId,
        mut terminal: Terminal,
        epoch: Option<u64>,
    ) -> Terminal {
        let registry = self.registry;
        let mut inner = registry.lock();
        let lost = match (epoch, terminal.executor_id) {
            (Some(epoch), Some(executor)) => {
                inner.executor_epochs.get(&executor).copied().unwrap_or(0) != epoch
            }
            _ => false,
        };
        if lost {
            inner.ended.add(terminal.id);
            terminal.exited = true;
            return terminal;
        }
        // `self` drops at the end of the call and frees the slot, so add the entry first.
        let id = terminal.id;
        if inner.ended.contains(&id) {
            terminal.exited = true;
        } else if let Some(entry) = inner.entries.get(&id) {
            // A recovery added the terminal while the open call was on its way.
            terminal = entry.terminal.clone();
        } else {
            inner
                .entries
                .insert(id, new_entry(workspace, terminal.clone()));
        }
        terminal
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        Registry::release_slot(&mut self.registry.lock(), self.session_id);
    }
}

/// A token bucket for the input bytes of one terminal.
struct Bucket {
    tokens: f64,
    last: Option<Instant>,
}

impl Default for Bucket {
    fn default() -> Self {
        Self {
            tokens: INPUT_BURST_BYTES as f64,
            last: None,
        }
    }
}

impl Bucket {
    /// Take `bytes` at time `now`. `false` when the bucket does not have them.
    fn take(&mut self, bytes: usize, now: Instant) -> bool {
        if let Some(last) = self.last {
            let secs = now.saturating_duration_since(last).as_secs_f64();
            self.tokens =
                (self.tokens + secs * INPUT_BYTES_PER_SECOND as f64).min(INPUT_BURST_BYTES as f64);
        }
        self.last = Some(now);
        if self.tokens >= bytes as f64 {
            self.tokens -= bytes as f64;
            true
        } else {
            false
        }
    }
}

/// How many ended terminal IDs the registry remembers.
const TOMBSTONES: usize = 4096;

/// The IDs of terminals that ended. A terminal ID is never used again, so an ID in this set
/// must not enter the registry: a create or a recovery that was on its way when the exit
/// event arrived would add a dead terminal that uses a slot.
#[derive(Default)]
struct Tombstones {
    set: std::collections::HashSet<TerminalId>,
    order: VecDeque<TerminalId>,
}

impl Tombstones {
    fn add(&mut self, id: TerminalId) {
        if self.set.insert(id) {
            self.order.push_back(id);
            while self.order.len() > TOMBSTONES {
                if let Some(old) = self.order.pop_front() {
                    self.set.remove(&old);
                }
            }
        }
    }

    fn contains(&self, id: &TerminalId) -> bool {
        self.set.contains(id)
    }
}

#[derive(Default)]
struct Inner {
    /// The terminals that ended (see [`Tombstones`]).
    ended: Tombstones,
    /// Creates that passed `reserve` and wait for the runner.
    pending: HashMap<SessionId, usize>,
    entries: HashMap<TerminalId, Entry>,
    /// The number of terminals that the server made for each session. It numbers the titles.
    counters: HashMap<SessionId, u32>,
    /// Numbers the subscribe attempts.
    attempts: u64,
    /// Counts the losses of the connection of each executor (see [`Registry::executor_gone`]).
    executor_epochs: HashMap<perry_protocol::ExecutorId, u64>,
    /// Gets the session and the id of each terminal that ended by an exit or a close.
    exit_sink: Option<tokio::sync::mpsc::UnboundedSender<(SessionId, TerminalId)>>,
}

/// A terminal that has lost its last watcher. The caller tells the runner.
pub type Idle = (WorkspaceId, TerminalId);

/// The registry of the open terminals.
#[derive(Default)]
pub struct Registry {
    inner: Mutex<Inner>,
}

fn data_msg(terminal_id: TerminalId, offset: u64, bytes: &[u8]) -> ServerMsg {
    ServerMsg::TerminalOutput {
        terminal_id,
        seq: offset,
        data: terminal::encode(bytes),
    }
}

impl Registry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reserve a slot for a new terminal of a session and make its title. `None` when the
    /// session has [`MAX_TERMINALS_PER_SESSION`] open or opening terminals. The slot is free
    /// again when the [`Reservation`] is dropped (a failed or cancelled create), or when
    /// [`Reservation::commit`] adds the terminal.
    pub fn reserve(&self, session_id: SessionId) -> Option<Reservation<'_>> {
        let mut inner = self.lock();
        let open = inner
            .entries
            .values()
            .filter(|e| e.terminal.session_id == session_id)
            .count();
        let pending = inner.pending.get(&session_id).copied().unwrap_or(0);
        if open + pending >= MAX_TERMINALS_PER_SESSION {
            return None;
        }
        *inner.pending.entry(session_id).or_insert(0) += 1;
        let n = inner.counters.entry(session_id).or_insert(0);
        *n += 1;
        Some(Reservation {
            registry: self,
            session_id,
            title: format!("Terminal {n}"),
        })
    }

    fn release_slot(inner: &mut Inner, session_id: SessionId) {
        if let Some(n) = inner.pending.get_mut(&session_id) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                inner.pending.remove(&session_id);
            }
        }
    }

    /// Add a terminal that the runner opened, with a new title. (Tests; the REST create uses
    /// `reserve` and `commit`.)
    #[cfg(test)]
    pub fn insert(
        &self,
        id: TerminalId,
        workspace: WorkspaceId,
        session_id: SessionId,
        created_by: Option<UserId>,
        created_at: String,
    ) -> Terminal {
        let title = {
            let mut inner = self.lock();
            let n = inner.counters.entry(session_id).or_insert(0);
            *n += 1;
            format!("Terminal {n}")
        };
        let terminal = Terminal {
            id,
            session_id,
            title,
            created_by,
            created_at,
            exited: false,
            executor_id: None,
            executor_name: None,
        };
        self.lock()
            .entries
            .insert(id, new_entry(workspace, terminal.clone()));
        terminal
    }

    /// Add the terminals of a runner that the registry does not know (after a server restart).
    /// The caller checked that each session exists in the workspace and is not archived.
    /// A known terminal stays as it is, with its watchers. The title counter of a session
    /// goes up to the highest number in the recovered titles. Returns the terminals added.
    pub fn recover(&self, workspace: WorkspaceId, terminals: Vec<Terminal>) -> Vec<Terminal> {
        let mut inner = self.lock();
        let mut added = Vec::new();
        for mut terminal in terminals {
            if terminal.exited
                || inner.entries.contains_key(&terminal.id)
                || inner.ended.contains(&terminal.id)
            {
                continue;
            }
            if let Some(n) = terminal
                .title
                .strip_prefix("Terminal ")
                .and_then(|n| n.parse::<u32>().ok())
            {
                let counter = inner.counters.entry(terminal.session_id).or_insert(0);
                *counter = (*counter).max(n);
            } else if terminal.title.is_empty() {
                let counter = inner.counters.entry(terminal.session_id).or_insert(0);
                *counter += 1;
                terminal.title = format!("Terminal {counter}");
            }
            if terminal.created_at.is_empty() {
                terminal.created_at = crate::db::now();
            }
            inner
                .entries
                .insert(terminal.id, new_entry(workspace, terminal.clone()));
            added.push(terminal);
        }
        added
    }

    /// Take `bytes` of input for a terminal at time `now`. `false` when the terminal is over
    /// its limit (or not in the registry).
    pub fn take_input(&self, id: TerminalId, bytes: usize, now: Instant) -> bool {
        self.lock()
            .entries
            .get_mut(&id)
            .is_some_and(|e| e.bucket.take(bytes, now))
    }

    /// A terminal and its workspace.
    pub fn get(&self, id: TerminalId) -> Option<(Terminal, WorkspaceId)> {
        self.lock()
            .entries
            .get(&id)
            .map(|e| (e.terminal.clone(), e.workspace))
    }

    /// The open terminals of a session, oldest first.
    pub fn list(&self, session: SessionId) -> Vec<Terminal> {
        let mut items: Vec<Terminal> = self
            .lock()
            .entries
            .values()
            .filter(|e| e.terminal.session_id == session)
            .map(|e| e.terminal.clone())
            .collect();
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        items
    }

    /// The number of watchers of a terminal.
    pub fn watchers(&self, id: TerminalId) -> usize {
        self.lock().entries.get(&id).map_or(0, |e| e.watchers.len())
    }

    /// Make a connection a pending watcher. A watcher that exists starts again (a new
    /// replay). Returns the number of this attempt, or `None` when the terminal is not in the
    /// registry.
    fn add_watcher(&self, conn: ConnId, id: TerminalId) -> Option<u64> {
        let mut inner = self.lock();
        inner.attempts += 1;
        let attempt = inner.attempts;
        let entry = inner.entries.get_mut(&id)?;
        entry.watchers.insert(
            conn,
            Watcher::Pending {
                attempt,
                chunks: VecDeque::new(),
                bytes: 0,
            },
        );
        Some(attempt)
    }

    /// The lock that orders the watch calls of a terminal to the runner.
    fn ops_lock(&self, id: TerminalId) -> Option<Arc<tokio::sync::Mutex<()>>> {
        self.lock().entries.get(&id).map(|e| e.ops.clone())
    }

    /// The subscribe of a pending watcher failed. Remove the watcher, but only when it still
    /// waits for this attempt.
    fn fail_watch(&self, conn: ConnId, id: TerminalId, attempt: u64) -> Option<Idle> {
        let mut inner = self.lock();
        let entry = inner.entries.get_mut(&id)?;
        match entry.watchers.get(&conn) {
            Some(Watcher::Pending { attempt: a, .. }) if *a == attempt => {
                entry.watchers.remove(&conn);
                idle_of(entry)
            }
            _ => None,
        }
    }

    /// Remove the watchers whose connection is not subscribed any more (a revoked member).
    /// Returns the terminals that have no watcher now.
    pub fn prune(&self, hub: &Hub) -> Vec<Idle> {
        let mut inner = self.lock();
        let mut idle = Vec::new();
        for (id, entry) in inner.entries.iter_mut() {
            let before = entry.watchers.len();
            entry
                .watchers
                .retain(|conn, _| hub.is_subscribed(*conn, &Topic::Terminal(*id)));
            if entry.watchers.len() != before {
                idle.extend(idle_of(entry));
            }
        }
        idle
    }

    /// Remove a watcher. Returns the terminal when it has no watcher any more.
    pub fn remove_watcher(&self, conn: ConnId, id: TerminalId) -> Option<Idle> {
        let mut inner = self.lock();
        let entry = inner.entries.get_mut(&id)?;
        entry.watchers.remove(&conn)?;
        idle_of(entry)
    }

    /// Remove a connection from all terminals. Returns the terminals that have no watcher
    /// now.
    pub fn disconnect(&self, conn: ConnId) -> Vec<Idle> {
        let mut inner = self.lock();
        let mut idle = Vec::new();
        for entry in inner.entries.values_mut() {
            if entry.watchers.remove(&conn).is_some() {
                idle.extend(idle_of(entry));
            }
        }
        idle
    }

    /// The replay of a pending watcher arrived. Send it, then the output that waited, and
    /// make the watcher live.
    ///
    /// The replay of an older attempt is ignored. Returns the terminal when the watcher is gone
    /// and no watcher is left.
    fn complete_watch(
        &self,
        hub: &Hub,
        conn: ConnId,
        id: TerminalId,
        attempt: u64,
        replay: TerminalReplay,
    ) -> Option<Idle> {
        let mut inner = self.lock();
        let entry = inner.entries.get_mut(&id)?;
        let Some(Watcher::Pending {
            chunks,
            attempt: current,
            ..
        }) = entry.watchers.get_mut(&conn)
        else {
            return None;
        };
        if *current != attempt {
            return None;
        }
        let chunks = std::mem::take(chunks);
        let end = replay.offset + replay.data.len() as u64;
        let sent = hub.send_terminal(
            conn,
            id,
            ServerMsg::TerminalReplay {
                terminal_id: id,
                seq: replay.offset,
                data: terminal::encode(&replay.data),
            },
        );
        if sent != TerminalSend::Sent {
            entry.watchers.remove(&conn);
            return idle_of(entry);
        }
        let mut position = end;
        let mut state = Watcher::Live;
        for (offset, data) in chunks {
            let chunk_end = offset + data.len() as u64;
            if chunk_end <= position {
                continue; // The replay (or an earlier chunk) holds these bytes.
            }
            if offset > position {
                // A hole: the output between the replay and this chunk is lost.
                let _ = hub.send_terminal(conn, id, ServerMsg::TerminalGap { terminal_id: id });
                state = Watcher::Gapped;
                break;
            }
            let from = (position - offset) as usize;
            match hub.send_terminal(conn, id, data_msg(id, position, &data[from..])) {
                TerminalSend::Sent => position = chunk_end,
                TerminalSend::Gapped => {
                    state = Watcher::Gapped;
                    break;
                }
                TerminalSend::Gone => {
                    entry.watchers.remove(&conn);
                    return idle_of(entry);
                }
            }
        }
        if entry.next.is_none() {
            entry.next = Some(position);
        }
        entry.watchers.insert(conn, state);
        None
    }

    /// Live output from the runner. Returns the terminals that lost their last watcher
    /// because a connection is gone.
    pub fn output(
        &self,
        hub: &Hub,
        workspace: WorkspaceId,
        id: TerminalId,
        offset: u64,
        data: &[u8],
    ) -> Vec<Idle> {
        let mut inner = self.lock();
        let Some(entry) = inner.entries.get_mut(&id) else {
            return Vec::new();
        };
        if entry.workspace != workspace || data.is_empty() {
            return Vec::new();
        }
        let end = offset + data.len() as u64;
        let (offset, data) = match entry.next {
            Some(next) if end <= next => return Vec::new(), // a duplicate
            Some(next) if offset < next => (next, &data[(next - offset) as usize..]),
            Some(next) if offset > next => {
                // Output is lost between the runner and the server.
                tracing::warn!(terminal = %id, expected = next, got = offset, "terminal output gap");
                gap_all_of(hub, id, entry);
                (offset, data)
            }
            _ => (offset, data),
        };
        entry.next = Some(end);
        let mut gone = Vec::new();
        for (conn, watcher) in entry.watchers.iter_mut() {
            match watcher {
                Watcher::Gapped => {}
                Watcher::Pending { chunks, bytes, .. } => {
                    *bytes += data.len();
                    if *bytes > PENDING_BYTES {
                        let _ = hub.send_terminal(
                            *conn,
                            id,
                            ServerMsg::TerminalGap { terminal_id: id },
                        );
                        *watcher = Watcher::Gapped;
                    } else {
                        chunks.push_back((offset, data.to_vec()));
                    }
                }
                Watcher::Live => match hub.send_terminal(*conn, id, data_msg(id, offset, data)) {
                    TerminalSend::Sent => {}
                    TerminalSend::Gapped => *watcher = Watcher::Gapped,
                    TerminalSend::Gone => gone.push(*conn),
                },
            }
        }
        for conn in gone {
            entry.watchers.remove(&conn);
        }
        if entry.watchers.is_empty() {
            entry.next = None;
            return vec![(entry.workspace, id)];
        }
        Vec::new()
    }

    /// Set the sink for the terminals that end by an exit or a close (see `Inner::finish`).
    pub fn set_exit_sink(&self, sink: tokio::sync::mpsc::UnboundedSender<(SessionId, TerminalId)>) {
        self.lock().exit_sink = Some(sink);
    }

    /// The terminal ended. Tell the watchers and forget the terminal. Returns the terminal
    /// with `exited` set, or `None` when the registry did not have it (it ended before).
    pub fn exited(
        &self,
        hub: &Hub,
        id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    ) -> Option<Terminal> {
        let mut inner = self.lock();
        inner.ended.add(id);
        let entry = inner.entries.remove(&id)?;
        Some(inner.finish(hub, entry, code, reason))
    }

    /// Like [`Registry::exited`], for an event of the runner of `workspace`.
    pub fn exited_in(
        &self,
        hub: &Hub,
        workspace: WorkspaceId,
        id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    ) {
        let mut inner = self.lock();
        // Also an unknown terminal: a create or a recovery can be on its way.
        inner.ended.add(id);
        if inner
            .entries
            .get(&id)
            .is_some_and(|e| e.workspace == workspace)
            && let Some(entry) = inner.entries.remove(&id)
        {
            inner.finish(hub, entry, code, reason);
        }
    }

    /// End all terminals of a session (the session is archived or deleted).
    pub fn session_gone(&self, hub: &Hub, session: SessionId) {
        let mut inner = self.lock();
        let ids: Vec<TerminalId> = inner
            .entries
            .values()
            .filter(|e| e.terminal.session_id == session)
            .map(|e| e.terminal.id)
            .collect();
        for id in ids {
            inner.ended.add(id);
            if let Some(entry) = inner.entries.remove(&id) {
                inner.finish(hub, entry, None, TerminalExitReason::SessionArchived);
            }
        }
    }

    /// The connection of an executor ended (or it was replaced). Its terminals end at once.
    pub fn executor_gone(&self, hub: &Hub, executor: perry_protocol::ExecutorId) {
        let mut inner = self.lock();
        *inner.executor_epochs.entry(executor).or_insert(0) += 1;
        let ids: Vec<TerminalId> = inner
            .entries
            .values()
            .filter(|e| e.terminal.executor_id == Some(executor))
            .map(|e| e.terminal.id)
            .collect();
        for id in ids {
            inner.ended.add(id);
            if let Some(entry) = inner.entries.remove(&id) {
                inner.finish(hub, entry, None, TerminalExitReason::ExecutorLost);
            }
        }
    }

    /// The number of losses of the connection of an executor so far. Read it before a
    /// `terminal_open` and give it to [`Reservation::commit_on_executor`].
    pub fn executor_epoch(&self, executor: perry_protocol::ExecutorId) -> u64 {
        self.lock()
            .executor_epochs
            .get(&executor)
            .copied()
            .unwrap_or(0)
    }

    /// The executor that holds a terminal.
    pub fn executor_of(&self, id: TerminalId) -> Option<perry_protocol::ExecutorId> {
        self.lock()
            .entries
            .get(&id)
            .and_then(|e| e.terminal.executor_id)
    }

    /// An executor says that a terminal ended. A terminal of another executor is ignored. An
    /// unknown terminal is remembered (a create can be on its way).
    pub fn executor_exited(
        &self,
        hub: &Hub,
        executor: perry_protocol::ExecutorId,
        id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    ) {
        let mut inner = self.lock();
        match inner.entries.get(&id) {
            Some(entry) if entry.terminal.executor_id != Some(executor) => {}
            Some(_) => {
                inner.ended.add(id);
                if let Some(entry) = inner.entries.remove(&id) {
                    inner.finish(hub, entry, code, reason);
                }
            }
            None => inner.ended.add(id),
        }
    }

    /// The server connected to the runner of a workspace.
    pub fn runner_connected(&self, hub: &Hub, workspace: WorkspaceId, restarted: bool) {
        let mut inner = self.lock();
        let ids: Vec<TerminalId> = inner
            .entries
            .values()
            .filter(|e| e.workspace == workspace)
            .map(|e| e.terminal.id)
            .collect();
        for id in ids {
            if restarted {
                inner.ended.add(id);
                if let Some(entry) = inner.entries.remove(&id) {
                    inner.finish(hub, entry, None, TerminalExitReason::RunnerRestarted);
                }
            } else if let Some(entry) = inner.entries.get_mut(&id) {
                // The runner lost the watches of the old connection. The clients subscribe
                // again, and the runner starts a new live stream.
                gap_all_of(hub, id, entry);
                entry.next = None;
            }
        }
    }

    /// The server lost runner events and does not know which terminals lost output.
    pub fn gap_all(&self, hub: &Hub) {
        let mut inner = self.lock();
        for (id, entry) in inner.entries.iter_mut() {
            gap_all_of(hub, *id, entry);
            entry.next = None;
        }
    }
}

fn new_entry(workspace: WorkspaceId, terminal: Terminal) -> Entry {
    Entry {
        terminal,
        workspace,
        next: None,
        watchers: HashMap::new(),
        ops: Arc::default(),
        bucket: Bucket::default(),
    }
}

/// The terminal as idle, when it has no watcher.
fn idle_of(entry: &mut Entry) -> Option<Idle> {
    if entry.watchers.is_empty() {
        entry.next = None;
        Some((entry.workspace, entry.terminal.id))
    } else {
        None
    }
}

/// Tell each watcher that output is lost.
fn gap_all_of(hub: &Hub, id: TerminalId, entry: &mut Entry) {
    let mut gone = Vec::new();
    for (conn, watcher) in entry.watchers.iter_mut() {
        if matches!(watcher, Watcher::Gapped) {
            continue;
        }
        match hub.send_terminal(*conn, id, ServerMsg::TerminalGap { terminal_id: id }) {
            TerminalSend::Gone => gone.push(*conn),
            _ => *watcher = Watcher::Gapped,
        }
    }
    for conn in gone {
        entry.watchers.remove(&conn);
    }
}

impl Inner {
    /// Tell the watchers that the terminal ended. An end with the reason `Exited` or `Closed`
    /// also goes to the exit sink once, so that the server removes the tab from the shared
    /// panel tabs of the session (WI-097). Each end passes here only once, because the entry
    /// leaves the registry before this call.
    fn finish(
        &self,
        hub: &Hub,
        mut entry: Entry,
        code: Option<i32>,
        reason: TerminalExitReason,
    ) -> Terminal {
        let id = entry.terminal.id;
        for conn in entry.watchers.keys() {
            let _ = hub.send_terminal(
                *conn,
                id,
                ServerMsg::TerminalExited {
                    terminal_id: id,
                    code,
                    reason,
                },
            );
        }
        entry.terminal.exited = true;
        if matches!(
            reason,
            TerminalExitReason::Exited | TerminalExitReason::Closed
        ) && let Some(sink) = &self.exit_sink
        {
            let _ = sink.send((entry.terminal.session_id, id));
        }
        entry.terminal
    }
}

// ---- helpers on the app state ----

impl AppState {
    /// Live output of a terminal on an executor (base64 `data`).
    pub(crate) fn executor_terminal_output(
        &self,
        executor: perry_protocol::ExecutorId,
        id: TerminalId,
        offset: u64,
        data: &str,
    ) {
        let Some(bytes) = terminal::decode(data) else {
            tracing::warn!(%executor, terminal = %id, "an executor sent terminal output that is not base64");
            return;
        };
        let Some((terminal, workspace)) = self.terminals.get(id) else {
            return;
        };
        if terminal.executor_id != Some(executor) {
            return;
        }
        let idle = self
            .terminals
            .output(&self.hub, workspace, id, offset, &bytes);
        self.release_terminals(idle);
    }

    /// An executor says that a terminal ended.
    pub(crate) fn executor_terminal_exited(
        &self,
        executor: perry_protocol::ExecutorId,
        id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    ) {
        self.terminals
            .executor_exited(&self.hub, executor, id, code, reason);
    }
}

impl AppState {
    /// Tell the runner that terminals have no watcher any more. The runner then stops the
    /// live output and no longer holds itself for them.
    pub fn release_terminals(&self, idle: Vec<Idle>) {
        for (workspace, id) in idle {
            let Some(ops) = self.terminals.ops_lock(id) else {
                continue; // The terminal ended. The runner dropped its watch with it.
            };
            let st = self.clone();
            tokio::spawn(async move {
                // Calls of one terminal reach the runner in order. A watcher that came
                // meanwhile keeps the runner watch.
                let _ordered = ops.lock().await;
                if st.terminals.watchers(id) > 0 {
                    return;
                }
                let result = match st.terminals.executor_of(id) {
                    Some(executor) => st.executor_terminal_unsubscribe(executor, id).await,
                    None => st.runner.terminal_unsubscribe(workspace, id).await,
                };
                if let Err(err) = result {
                    tracing::debug!(%err, terminal = %id, "cannot unsubscribe from a terminal");
                }
            });
        }
    }
}

impl AppState {
    /// Rebuild the registry of the terminals of a workspace from its runner (after a server
    /// restart or a reconnect). A runner that is not connected has no terminals to list.
    /// A terminal of an unknown or archived session is closed in the runner.
    pub async fn recover_terminals(&self, workspace: WorkspaceId) {
        let list = match self.runner.terminal_list(workspace).await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(%err, %workspace, "cannot list the terminals of the runner");
                return;
            }
        };
        let mut valid = Vec::new();
        for terminal in list {
            let row = self.db.get_session(&terminal.session_id.to_string()).await;
            match row {
                Ok(Some(row))
                    if row.workspace_id == workspace.to_string() && row.archived_at.is_none() =>
                {
                    valid.push(terminal)
                }
                Ok(_) => {
                    // The session is gone or archived: the terminal is an orphan.
                    if let Err(err) = self.runner.terminal_close(workspace, terminal.id).await {
                        tracing::debug!(%err, terminal = %terminal.id, "cannot close an orphan terminal");
                    }
                }
                Err(err) => {
                    tracing::error!(%err, "cannot load a session to recover its terminals");
                    return;
                }
            }
        }
        let added = self.terminals.recover(workspace, valid);
        if !added.is_empty() {
            tracing::info!(%workspace, count = added.len(), "recovered terminals from the runner");
        }
    }
}

/// Check the `View` right for a terminal. Returns the terminal and its workspace.
pub(super) async fn authorize_view(
    st: &AppState,
    user: &AuthenticatedUser,
    id: TerminalId,
) -> ApiResult<(Terminal, WorkspaceId)> {
    let (terminal, workspace) = st
        .terminals
        .get(id)
        .ok_or_else(|| ApiErr::not_found("terminal"))?;
    st.session_access(user, &terminal.session_id.to_string(), Action::View, false)
        .await
        .map_err(|e| {
            if e.code == "not_found" {
                ApiErr::not_found("terminal")
            } else {
                e
            }
        })?;
    Ok((terminal, workspace))
}

/// Check the `Edit` right for a terminal. Returns the terminal and its workspace.
async fn authorize_edit(
    st: &AppState,
    user: &AuthenticatedUser,
    id: TerminalId,
) -> ApiResult<(Terminal, WorkspaceId)> {
    let (terminal, workspace) = st
        .terminals
        .get(id)
        .ok_or_else(|| ApiErr::not_found("terminal"))?;
    st.session_access(
        user,
        &terminal.session_id.to_string(),
        Action::UseSessions,
        true,
    )
    .await
    .map_err(|e| {
        if e.code == "not_found" {
            ApiErr::not_found("terminal")
        } else {
            e
        }
    })?;
    Ok((terminal, workspace))
}

fn check_size(cols: u16, rows: u16) -> ApiResult<()> {
    if terminal::size_is_valid(cols, rows) {
        Ok(())
    } else {
        Err(ApiErr::bad_request(format!(
            "the size must be {} to {} columns and {} to {} rows",
            terminal::MIN_COLS,
            terminal::MAX_COLS,
            terminal::MIN_ROWS,
            terminal::MAX_ROWS
        )))
    }
}

// ---- REST ----

/// `POST /sessions/{s}/terminals`
pub async fn create(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<CreateTerminalRequest>,
) -> ApiResult<Json<Terminal>> {
    let (row, workspace) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    check_size(req.cols, req.rows)?;
    let ws: WorkspaceId = mapping::id(&workspace.id)?;
    let id = TerminalId::from_uuid(uuid::Uuid::now_v7()).map_err(ApiErr::internal)?;
    if let Some(executor) = req.executor {
        // A refusal (404, 403, 409) must not use a slot or a title number.
        st.executor_for_terminal(ws, executor).await?;
    }
    let reservation = st.terminals.reserve(sid).ok_or_else(|| {
        ApiErr::conflict(format!(
            "a session has at most {MAX_TERMINALS_PER_SESSION} terminals"
        ))
    })?;
    let title = reservation.title().to_owned();
    let created_by: Option<UserId> = user.user_id.parse().ok();
    let created_at = crate::db::now();
    if let Some(executor) = req.executor {
        // The reservation frees its slot when this call fails (it drops).
        let epoch = st.terminals.executor_epoch(executor);
        let name = st
            .open_executor_terminal(
                ws,
                &row,
                executor,
                id,
                &req,
                &title,
                created_by,
                &created_at,
            )
            .await?;
        return Ok(Json(reservation.commit_on_executor(
            ws,
            Terminal {
                id,
                session_id: sid,
                title,
                created_by,
                created_at,
                exited: false,
                executor_id: Some(executor),
                executor_name: Some(name),
            },
            epoch,
        )));
    }
    // The reservation frees its slot when this call fails or is cancelled (it drops).
    st.runner
        .terminal_open(
            ws,
            TerminalOpen {
                terminal_id: id,
                session_id: sid,
                cwd: row.cwd.clone(),
                cols: req.cols,
                rows: req.rows,
                title: Some(title.clone()),
                created_by,
                created_at: Some(created_at.clone()),
            },
        )
        .await?;
    Ok(Json(reservation.commit(
        ws,
        Terminal {
            id,
            session_id: sid,
            title,
            created_by,
            created_at,
            exited: false,
            executor_id: None,
            executor_name: None,
        },
    )))
}

/// `GET /sessions/{s}/terminals`
pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<List<Terminal>>> {
    st.session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    Ok(Json(List {
        items: st.terminals.list(sid),
    }))
}

/// `DELETE /terminals/{t}`
pub async fn close(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<TerminalId>,
) -> ApiResult<Json<Terminal>> {
    let (terminal, workspace) = authorize_edit(&st, &user, id).await?;
    match terminal.executor_id {
        Some(executor) => st.executor_terminal_close(executor, id).await?,
        None => st.runner.terminal_close(workspace, id).await?,
    }
    let ended = st
        .terminals
        .exited(&st.hub, id, None, TerminalExitReason::Closed);
    Ok(Json(ended.unwrap_or(Terminal {
        exited: true,
        ..terminal
    })))
}

// ---- client WebSocket ----

fn send_error(st: &AppState, conn: ConnId, err: &ApiErr) {
    st.hub.send_to(
        conn,
        ServerMsg::Error {
            code: err.code.to_owned(),
            message: err.message.clone(),
        },
    );
}

/// `subscribe` to `terminal:<id>`: ask the runner for a replay and send it first.
pub async fn watch(st: &AppState, user: &AuthenticatedUser, conn: ConnId, id: TerminalId) {
    let (executor, workspace) = match authorize_view(st, user, id).await {
        Ok((terminal, workspace)) => (terminal.executor_id, workspace),
        Err(err) => return send_error(st, conn, &err),
    };
    st.hub.subscribe(conn, Topic::Terminal(id), workspace);
    let (Some(attempt), Some(ops)) = (
        st.terminals.add_watcher(conn, id),
        st.terminals.ops_lock(id),
    ) else {
        st.hub.unsubscribe(conn, &Topic::Terminal(id));
        return send_error(st, conn, &ApiErr::not_found("terminal"));
    };
    let st = st.clone();
    tokio::spawn(async move {
        let _ordered = ops.lock().await;
        let subscribed = match executor {
            Some(executor) => st.executor_terminal_subscribe(executor, id).await,
            None => st.runner.terminal_subscribe(workspace, id).await,
        };
        match subscribed {
            Ok(replay) => {
                let idle = st
                    .terminals
                    .complete_watch(&st.hub, conn, id, attempt, replay);
                st.release_terminals(idle.into_iter().collect());
            }
            Err(RunnerError::Rejected { code, .. }) if code == "unknown_terminal" => {
                // The runner does not have the terminal (it restarted, or it ended while
                // the server was not connected).
                let reason = if executor.is_some() {
                    TerminalExitReason::ExecutorLost
                } else {
                    TerminalExitReason::RunnerRestarted
                };
                st.terminals.exited(&st.hub, id, None, reason);
            }
            Err(err) => {
                // A newer attempt of this connection keeps its subscription.
                if let Some(idle) = st.terminals.fail_watch(conn, id, attempt) {
                    st.release_terminals(vec![idle]);
                }
                send_error(&st, conn, &ApiErr::from(err));
            }
        }
    });
}

/// `unsubscribe` from `terminal:<id>`.
pub fn unwatch(st: &AppState, conn: ConnId, id: TerminalId) {
    st.hub.unsubscribe(conn, &Topic::Terminal(id));
    let idle = st.terminals.remove_watcher(conn, id);
    st.release_terminals(idle.into_iter().collect());
}

/// A connection ended.
pub fn disconnect(st: &AppState, conn: ConnId) {
    let idle = st.terminals.disconnect(conn);
    st.release_terminals(idle);
}

/// `terminal_input` from a client (the `Edit` right).
pub async fn input(
    st: &AppState,
    user: &AuthenticatedUser,
    conn: ConnId,
    id: TerminalId,
    data: &str,
) {
    let result = async {
        let bytes = terminal::decode(data)
            .filter(|b| b.len() <= MAX_INPUT_BYTES)
            .ok_or_else(|| ApiErr::bad_request("data must be base64 text of at most 64 KiB"))?;
        let (terminal, workspace) = authorize_edit(st, user, id).await?;
        if !st.terminals.take_input(id, bytes.len(), Instant::now()) {
            return Err(ApiErr::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "the terminal input is over the limit of 1 MiB per second; the bytes were dropped",
            ));
        }
        match terminal.executor_id {
            Some(executor) => st.executor_terminal_input(executor, id, &bytes)?,
            None => st.runner.terminal_input(workspace, id, bytes).await?,
        }
        Ok::<(), ApiErr>(())
    }
    .await;
    if let Err(err) = result {
        send_error(st, conn, &err);
    }
}

/// `terminal_resize` from a client (the `Edit` right). The runner applies the last size.
pub async fn resize(
    st: &AppState,
    user: &AuthenticatedUser,
    conn: ConnId,
    id: TerminalId,
    cols: u16,
    rows: u16,
) {
    let result = async {
        check_size(cols, rows)?;
        let (terminal, workspace) = authorize_edit(st, user, id).await?;
        match terminal.executor_id {
            Some(executor) => st.executor_terminal_resize(executor, id, cols, rows)?,
            None => st.runner.terminal_resize(workspace, id, cols, rows).await?,
        }
        Ok::<(), ApiErr>(())
    }
    .await;
    if let Err(err) = result {
        send_error(st, conn, &err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::hub::{ConnHandle, HubLimits};

    fn ids() -> (WorkspaceId, SessionId, TerminalId) {
        let id = || uuid::Uuid::now_v7();
        (
            WorkspaceId::from_uuid(id()).unwrap(),
            SessionId::from_uuid(id()).unwrap(),
            TerminalId::from_uuid(id()).unwrap(),
        )
    }

    fn hub(queue: usize) -> Hub {
        Hub::new(HubLimits {
            queue,
            resync_buffer: queue,
        })
    }

    #[test]
    fn a_terminal_whose_executor_was_lost_before_the_commit_is_not_added() {
        let reg = Registry::default();
        let hub = hub(8);
        let (ws, session, id) = ids();
        let executor = perry_protocol::ExecutorId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        let make = |id| Terminal {
            id,
            session_id: session,
            title: "t".into(),
            created_by: None,
            created_at: "now".into(),
            exited: false,
            executor_id: Some(executor),
            executor_name: Some("mac".into()),
        };
        // The connection is still the same at the commit: the terminal is added.
        let epoch = reg.executor_epoch(executor);
        let slot = reg.reserve(session).unwrap();
        assert!(!slot.commit_on_executor(ws, make(id), epoch).exited);
        assert_eq!(reg.list(session).len(), 1);
        // The loss ends it.
        reg.executor_gone(&hub, executor);
        assert!(reg.list(session).is_empty());
        // The executor acked the open and the connection broke before the commit.
        let epoch = reg.executor_epoch(executor) - 1;
        let id2 = TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        let slot = reg.reserve(session).unwrap();
        let t = slot.commit_on_executor(ws, make(id2), epoch);
        assert!(t.exited);
        assert!(reg.list(session).is_empty());
    }

    /// A connection that watches `id`. It is live after the replay.
    fn watcher(
        hub: &Hub,
        reg: &Registry,
        ws: WorkspaceId,
        id: TerminalId,
        replay: &[u8],
    ) -> (ConnId, ConnHandle) {
        let handle = hub.register("u".to_owned());
        hub.subscribe(handle.id, Topic::Terminal(id), ws);
        let attempt = reg.add_watcher(handle.id, id).unwrap();
        reg.complete_watch(
            hub,
            handle.id,
            id,
            attempt,
            TerminalReplay {
                offset: 0,
                data: replay.to_vec(),
            },
        );
        (handle.id, handle)
    }

    fn drain(handle: &mut ConnHandle) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        while let Ok(msg) = handle.rx.try_recv() {
            handle
                .queued
                .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            out.push(msg);
        }
        out
    }

    #[test]
    fn the_input_bucket_gives_a_burst_and_refills_with_time() {
        let reg = Registry::default();
        let (ws, session, id) = ids();
        reg.insert(id, ws, session, None, "t".to_owned());
        let t0 = Instant::now();
        let burst = INPUT_BURST_BYTES as usize;
        assert!(reg.take_input(id, burst, t0), "the whole burst passes");
        assert!(!reg.take_input(id, 1, t0), "then nothing");
        // Half a second gives half a MiB.
        let t1 = t0 + std::time::Duration::from_millis(500);
        assert!(!reg.take_input(id, burst / 2 + 1024, t1));
        assert!(reg.take_input(id, burst / 2 - 1024, t1));
        // The bucket never holds more than the burst.
        let t2 = t1 + std::time::Duration::from_secs(60);
        assert!(!reg.take_input(id, burst + 1, t2));
        assert!(reg.take_input(id, burst, t2));
        // Another terminal has its own bucket. An unknown one gets nothing.
        let other = TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        reg.insert(other, ws, session, None, "t".to_owned());
        assert!(reg.take_input(other, burst, t2));
        let unknown = TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        assert!(!reg.take_input(unknown, 1, t2));
    }

    #[test]
    fn reserve_counts_open_and_opening_terminals_and_a_drop_frees_a_slot() {
        let reg = Registry::default();
        let (ws, session, _) = ids();
        let mut held = Vec::new();
        for _ in 0..MAX_TERMINALS_PER_SESSION {
            held.push(reg.reserve(session).expect("a slot"));
        }
        assert_eq!(held[0].title(), "Terminal 1");
        assert_eq!(held[7].title(), "Terminal 8");
        assert!(reg.reserve(session).is_none());
        // A dropped reservation (a failed or cancelled create) frees its slot.
        drop(held.pop());
        let again = reg.reserve(session).expect("the slot is free");
        held.push(again);
        // Another session has its own slots.
        let (_, other, _) = ids();
        assert!(reg.reserve(other).is_some());
        // Commit keeps the slot used and does not add one.
        let id = TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        let first = held.remove(0);
        first.commit(
            ws,
            Terminal {
                id,
                session_id: session,
                title: "Terminal 1".to_owned(),
                created_by: None,
                created_at: "t".to_owned(),
                exited: false,
                executor_id: None,
                executor_name: None,
            },
        );
        assert!(reg.reserve(session).is_none(), "7 opening + 1 open");
        assert_eq!(reg.list(session).len(), 1);
    }

    #[test]
    fn an_exit_before_the_commit_or_the_recovery_keeps_the_terminal_out() {
        let reg = Registry::default();
        let hub = hub(8);
        let (ws, session, id) = ids();
        let terminal = |id| Terminal {
            id,
            session_id: session,
            title: "Terminal 1".to_owned(),
            created_by: None,
            created_at: "t".to_owned(),
            exited: false,
            executor_id: None,
            executor_name: None,
        };
        // The exit event comes while the create waits for the runner.
        let reservation = reg.reserve(session).unwrap();
        reg.exited_in(&hub, ws, id, Some(0), TerminalExitReason::Exited);
        let committed = reservation.commit(ws, terminal(id));
        assert!(committed.exited);
        assert!(reg.list(session).is_empty());
        assert!(reg.reserve(session).is_some(), "the slot is free");
        // The exit event comes between the runner list and the recovery.
        let other = TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        reg.exited_in(&hub, ws, other, None, TerminalExitReason::Closed);
        assert!(reg.recover(ws, vec![terminal(other)]).is_empty());
        assert!(reg.list(session).is_empty());
    }

    #[test]
    fn recover_adds_unknown_terminals_and_keeps_known_ones() {
        let reg = Registry::default();
        let (ws, session, known) = ids();
        open(&reg, ws, session, known);
        let new = TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap();
        let mk = |id: TerminalId, title: &str| Terminal {
            id,
            session_id: session,
            title: title.to_owned(),
            created_by: None,
            created_at: String::new(),
            exited: false,
            executor_id: None,
            executor_name: None,
        };
        let added = reg.recover(ws, vec![mk(known, "Other"), mk(new, "Terminal 5")]);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].id, new);
        assert!(!added[0].created_at.is_empty(), "a missing time is filled");
        assert_eq!(reg.list(session).len(), 2);
        // The title counter goes on after the highest recovered number.
        let next = reg.reserve(session).unwrap();
        assert_eq!(next.title(), "Terminal 6");
        // The same list again adds nothing.
        assert!(reg.recover(ws, vec![mk(new, "Terminal 5")]).is_empty());
    }

    fn open(reg: &Registry, ws: WorkspaceId, session: SessionId, id: TerminalId) {
        reg.insert(id, ws, session, None, "2026-11-28T10:00:00.000Z".to_owned());
    }

    #[test]
    fn a_slow_client_gets_one_gap_and_no_more_output_until_it_subscribes_again() {
        let (ws, session, id) = ids();
        let (hub, reg) = (hub(3), Registry::default());
        open(&reg, ws, session, id);
        let (conn, mut handle) = watcher(&hub, &reg, ws, id, b"");
        let mut fast = watcher(&hub, &reg, ws, id, b"");
        // The slow client does not read. The queue holds the replay and two chunks.
        for i in 0..6u64 {
            reg.output(&hub, ws, id, i, b"x");
            drain(&mut fast.1);
        }
        let got = drain(&mut handle);
        let kinds: Vec<&str> = got
            .iter()
            .map(|m| match m {
                ServerMsg::TerminalReplay { .. } => "replay",
                ServerMsg::TerminalOutput { .. } => "output",
                ServerMsg::TerminalGap { .. } => "gap",
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            ["replay", "output", "output", "gap"],
            "one gap, then silence"
        );
        // The fast client saw everything.
        reg.output(&hub, ws, id, 6, b"y");
        assert!(matches!(
            drain(&mut fast.1).as_slice(),
            [ServerMsg::TerminalOutput { seq: 6, .. }]
        ));
        assert!(drain(&mut handle).is_empty());
        // A new subscribe starts again with a replay.
        let attempt = reg.add_watcher(conn, id).unwrap();
        reg.complete_watch(
            &hub,
            conn,
            id,
            attempt,
            TerminalReplay {
                offset: 0,
                data: b"xxxxxxy".to_vec(),
            },
        );
        reg.output(&hub, ws, id, 7, b"z");
        let got = drain(&mut handle);
        assert!(matches!(
            got.as_slice(),
            [
                ServerMsg::TerminalReplay { seq: 0, .. },
                ServerMsg::TerminalOutput { seq: 7, .. }
            ]
        ));
    }

    #[test]
    fn a_jump_in_the_offsets_gaps_all_watchers() {
        let (ws, session, id) = ids();
        let (hub, reg) = (hub(100), Registry::default());
        open(&reg, ws, session, id);
        let mut a = watcher(&hub, &reg, ws, id, b"");
        let mut b = watcher(&hub, &reg, ws, id, b"");
        reg.output(&hub, ws, id, 0, b"abc");
        reg.output(&hub, ws, id, 3, b"def");
        reg.output(&hub, ws, id, 3, b"def"); // a duplicate is ignored
        reg.output(&hub, ws, id, 100, b"lost-before-this");
        reg.output(&hub, ws, id, 116, b"more");
        for h in [&mut a.1, &mut b.1] {
            let got = drain(h);
            assert!(
                matches!(
                    got.as_slice(),
                    [
                        ServerMsg::TerminalReplay { .. },
                        ServerMsg::TerminalOutput { seq: 0, .. },
                        ServerMsg::TerminalOutput { seq: 3, .. },
                        ServerMsg::TerminalGap { .. },
                    ]
                ),
                "{got:?}"
            );
        }
    }

    #[test]
    fn output_of_another_workspace_is_ignored() {
        let (ws, session, id) = ids();
        let (other, _, _) = ids();
        let (hub, reg) = (hub(100), Registry::default());
        open(&reg, ws, session, id);
        let mut a = watcher(&hub, &reg, ws, id, b"");
        reg.output(&hub, other, id, 0, b"evil");
        reg.exited_in(&hub, other, id, None, TerminalExitReason::Exited);
        assert_eq!(drain(&mut a.1).len(), 1, "only the replay");
        assert!(reg.get(id).is_some());
    }

    #[test]
    fn the_last_watcher_to_go_makes_the_terminal_idle() {
        let (ws, session, id) = ids();
        let (hub, reg) = (hub(100), Registry::default());
        open(&reg, ws, session, id);
        let (a, _ha) = watcher(&hub, &reg, ws, id, b"");
        let (b, _hb) = watcher(&hub, &reg, ws, id, b"");
        assert_eq!(reg.watchers(id), 2);
        assert_eq!(reg.remove_watcher(a, id), None, "a watcher is left");
        assert_eq!(reg.remove_watcher(b, id), Some((ws, id)));
        assert_eq!(reg.watchers(id), 0);
        // A connection that ends counts the same.
        let (c, _hc) = watcher(&hub, &reg, ws, id, b"");
        assert_eq!(reg.disconnect(c), vec![(ws, id)]);
        // A watcher that the hub dropped is removed on the next output and the terminal
        // becomes idle.
        let (_d, hd) = watcher(&hub, &reg, ws, id, b"");
        hub.unregister(hd.id);
        assert_eq!(reg.output(&hub, ws, id, 0, b"x"), vec![(ws, id)]);
    }

    #[test]
    fn a_pending_watcher_that_waits_too_long_gets_a_gap() {
        let (ws, session, id) = ids();
        let (hub, reg) = (hub(100), Registry::default());
        open(&reg, ws, session, id);
        let mut handle = hub.register("u".to_owned());
        hub.subscribe(handle.id, Topic::Terminal(id), ws);
        assert!(reg.add_watcher(handle.id, id).is_some());
        let big = vec![b'x'; 1024 * 1024];
        let mut offset = 0u64;
        for _ in 0..9 {
            reg.output(&hub, ws, id, offset, &big);
            offset += big.len() as u64;
        }
        assert!(matches!(
            drain(&mut handle).as_slice(),
            [ServerMsg::TerminalGap { .. }]
        ));
    }

    #[test]
    fn exit_tells_the_watchers_and_forgets_the_terminal() {
        let (ws, session, id) = ids();
        let (hub, reg) = (hub(100), Registry::default());
        open(&reg, ws, session, id);
        let mut a = watcher(&hub, &reg, ws, id, b"");
        let ended = reg
            .exited(&hub, id, Some(2), TerminalExitReason::Exited)
            .unwrap();
        assert!(ended.exited);
        assert!(matches!(
            drain(&mut a.1).as_slice(),
            [
                ServerMsg::TerminalReplay { .. },
                ServerMsg::TerminalExited {
                    code: Some(2),
                    reason: TerminalExitReason::Exited,
                    ..
                }
            ]
        ));
        assert!(reg.get(id).is_none());
        assert!(
            reg.exited(&hub, id, None, TerminalExitReason::Closed)
                .is_none()
        );
    }

    #[test]
    fn the_replay_of_an_older_attempt_does_not_complete_a_newer_subscribe() {
        let (ws, session, id) = ids();
        let (hub, reg) = (hub(100), Registry::default());
        open(&reg, ws, session, id);
        let mut handle = hub.register("u".to_owned());
        hub.subscribe(handle.id, Topic::Terminal(id), ws);
        let first = reg.add_watcher(handle.id, id).unwrap();
        let second = reg.add_watcher(handle.id, id).unwrap();
        let replay = |data: &[u8]| TerminalReplay {
            offset: 0,
            data: data.to_vec(),
        };
        // Output between the two snapshots waits for the second replay.
        reg.output(&hub, ws, id, 5, b"fgh");
        assert_eq!(
            reg.complete_watch(&hub, handle.id, id, first, replay(b"abc")),
            None
        );
        assert!(drain(&mut handle).is_empty(), "the old replay is dropped");
        // A failure of the old attempt does not remove the new watcher.
        assert_eq!(reg.fail_watch(handle.id, id, first), None);
        assert_eq!(reg.watchers(id), 1);
        reg.complete_watch(&hub, handle.id, id, second, replay(b"abcde"));
        let got = drain(&mut handle);
        assert!(matches!(
            got.as_slice(),
            [
                ServerMsg::TerminalReplay { seq: 0, .. },
                ServerMsg::TerminalOutput { seq: 5, .. }
            ]
        ));
        // A failure of the current attempt removes the watcher and reports the idle terminal.
        let third = reg.add_watcher(handle.id, id).unwrap();
        assert_eq!(reg.fail_watch(handle.id, id, third), Some((ws, id)));
    }

    #[test]
    fn a_failed_replay_delivery_and_a_revoked_member_make_the_terminal_idle() {
        let (ws, session, id) = ids();
        let (hub, reg) = (hub(100), Registry::default());
        open(&reg, ws, session, id);
        // The connection is gone before its replay arrives.
        let gone = hub.register("u".to_owned());
        hub.subscribe(gone.id, Topic::Terminal(id), ws);
        let attempt = reg.add_watcher(gone.id, id).unwrap();
        hub.unregister(gone.id);
        let replay = TerminalReplay {
            offset: 0,
            data: Vec::new(),
        };
        assert_eq!(
            reg.complete_watch(&hub, gone.id, id, attempt, replay),
            Some((ws, id))
        );
        // A revoked member loses the hub subscription. A quiet terminal still learns it.
        let (conn, _h) = watcher(&hub, &reg, ws, id, b"");
        assert!(reg.prune(&hub).is_empty());
        hub.revoke("u", ws);
        assert_eq!(reg.prune(&hub), vec![(ws, id)]);
        assert_eq!(reg.watchers(id), 0);
        let _ = conn;
    }
}
