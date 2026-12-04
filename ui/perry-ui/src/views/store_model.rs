//! The bridge between the client store and the views.
//!
//! The model reads the `Change` channel of the store in one foreground task. It collects the
//! changes that arrive within a short time, copies the lists once, and sends one event for each
//! kind of change. A stream of deltas thus does not redraw more often than every 33 ms.

use crate::model::snapshot::Snapshot;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{AsyncApp, Context, EventEmitter, Task};
use perry_client_core::{Change, ClientStore, ServerId, SessionKey, TerminalKey};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The longest time that a change waits before the views see it.
const COALESCE: Duration = Duration::from_millis(33);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelEvent {
    /// Servers, connections, workspaces, projects or sessions changed. Read `snapshot`.
    Lists,
    /// The view of a session changed.
    Session(SessionKey),
    /// The pending extension UI requests of a session changed.
    UiRequests(SessionKey),
    /// The shared panel tabs of a session changed (WI-097). Read the store.
    PanelTabs(SessionKey),
    /// Events of a watched terminal are ready (WI-041).
    Terminal(TerminalKey),
    /// An executor list or an executor status changed (WI-091). Read the store.
    Executors(ServerId),
    /// The links of a workspace may have changed (WI-144). Read the store.
    WorkspaceLinks(ServerId, perry_protocol::WorkspaceId),
}

/// Wait for the next change of the store.
///
/// In a test the store actors run on a tokio thread. A wake from that thread breaks the
/// deterministic scheduler of the GPUI test platform ("Your test is not deterministic"). So a
/// test build does not await the channel. It looks at the channel on a timer of the executor,
/// and the timer wakes the task on the test thread. The batching below is the same.
async fn next_change(changes: &mut UnboundedReceiver<Change>, cx: &AsyncApp) -> Option<Change> {
    #[cfg(not(test))]
    {
        use futures::StreamExt as _;
        let _ = cx;
        changes.next().await
    }
    #[cfg(test)]
    loop {
        match changes.try_recv() {
            Ok(change) => return Some(change),
            Err(error) if error.is_closed() => return None,
            Err(_) => cx.background_executor().timer(COALESCE).await,
        }
    }
}

pub struct StoreModel {
    pub store: ClientStore,
    pub snapshot: Snapshot,
    /// How many views show each open session. A session can be in the main view and in a
    /// delegate tab at the same time. The store closes it when the last view goes away.
    open_refs: Arc<Mutex<HashMap<SessionKey, usize>>>,
    /// The reader task. Dropping the model drops the task and the channel.
    _reader: Task<()>,
}

impl EventEmitter<ModelEvent> for StoreModel {}

impl StoreModel {
    pub fn new(store: ClientStore, cx: &mut Context<Self>) -> Self {
        let mut changes = store.subscribe();
        let reader = cx.spawn(async move |this, cx| {
            while let Some(first) = next_change(&mut changes, cx).await {
                let mut batch = vec![first];
                cx.background_executor().timer(COALESCE).await;
                while let Ok(change) = changes.try_recv() {
                    if !batch.contains(&change) {
                        batch.push(change);
                    }
                }
                if this.update(cx, |this, cx| this.apply(batch, cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            snapshot: Snapshot::read(&store),
            store,
            open_refs: Arc::default(),
            _reader: reader,
        }
    }

    /// At least one view shows this session.
    pub fn is_held(&self, key: SessionKey) -> bool {
        self.open_refs.lock().unwrap().contains_key(&key)
    }

    /// A view shows this session. Keep the returned guard as long as the view lives. The guard
    /// closes the session in the store when it is the last one for this session.
    pub fn hold_session(&self, key: SessionKey) -> SessionHold {
        *self.open_refs.lock().unwrap().entry(key).or_insert(0) += 1;
        SessionHold {
            key,
            store: self.store.clone(),
            refs: self.open_refs.clone(),
        }
    }

    fn apply(&mut self, batch: Vec<Change>, cx: &mut Context<Self>) {
        let mut lists = false;
        let mut events = Vec::new();
        for change in batch {
            match change {
                Change::SessionView(k) => events.push(ModelEvent::Session(k)),
                Change::UiRequests(k) => events.push(ModelEvent::UiRequests(k)),
                Change::Terminal(k) => events.push(ModelEvent::Terminal(k)),
                Change::PanelTabs(k) => events.push(ModelEvent::PanelTabs(k)),
                Change::Executors(s) => events.push(ModelEvent::Executors(s)),
                Change::WorkspaceLinks(s, w) => events.push(ModelEvent::WorkspaceLinks(s, w)),
                _ => lists = true,
            }
        }
        if lists {
            self.snapshot = Snapshot::read(&self.store);
            cx.emit(ModelEvent::Lists);
        }
        for event in events {
            cx.emit(event);
        }
        cx.notify();
    }

    /// Read the lists again now. Call it after a command that changed them.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.snapshot = Snapshot::read(&self.store);
        cx.emit(ModelEvent::Lists);
        cx.notify();
    }
}

/// One view of an open session (see [`StoreModel::hold_session`]).
pub struct SessionHold {
    key: SessionKey,
    store: ClientStore,
    refs: Arc<Mutex<HashMap<SessionKey, usize>>>,
}

impl Drop for SessionHold {
    fn drop(&mut self) {
        let last = {
            let mut refs = self.refs.lock().unwrap();
            match refs.get_mut(&self.key) {
                Some(n) if *n > 1 => {
                    *n -= 1;
                    false
                }
                _ => {
                    refs.remove(&self.key);
                    true
                }
            }
        };
        if last {
            self.store.close_session(self.key);
        }
    }
}
