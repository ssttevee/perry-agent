//! The bridge between the client store and the views.
//!
//! The model reads the `Change` channel of the store in one foreground task. It collects the
//! changes that arrive within a short time, copies the lists once, and sends one event for each
//! kind of change. A stream of deltas thus does not redraw more often than every 33 ms.

use crate::model::snapshot::Snapshot;
use futures::StreamExt;
use gpui::{Context, EventEmitter, Task};
use perry_client_core::{Change, ClientStore, SessionKey};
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
}

pub struct StoreModel {
    pub store: ClientStore,
    pub snapshot: Snapshot,
    /// The reader task. Dropping the model drops the task and the channel.
    _reader: Task<()>,
}

impl EventEmitter<ModelEvent> for StoreModel {}

impl StoreModel {
    pub fn new(store: ClientStore, cx: &mut Context<Self>) -> Self {
        let mut changes = store.subscribe();
        let reader = cx.spawn(async move |this, cx| {
            while let Some(first) = changes.next().await {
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
            _reader: reader,
        }
    }

    fn apply(&mut self, batch: Vec<Change>, cx: &mut Context<Self>) {
        let mut lists = false;
        let mut events = Vec::new();
        for change in batch {
            match change {
                Change::SessionView(k) => events.push(ModelEvent::Session(k)),
                Change::UiRequests(k) => events.push(ModelEvent::UiRequests(k)),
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
