//! The worktree status of the open session for the top bar: the commits ahead and behind the
//! base branch, and the number of changed files (`GET /sessions/{s}/worktree-status`).
//!
//! `WorktreeStatusModel` is one entity for the window. The shell tells it which session is
//! open (`watch_session`). It asks again after the same tool events that load the Files tab
//! again (`ToolWatch`: an `edit`, `write` or `bash` call ended), and when the worktree of the
//! session appears or goes away (a restore or an archive). A newer request makes the answer of an
//! older one stale (`Loadable`). The text is in `model::worktree_status`.

use crate::model::files::{Loadable, ToolWatch};
use crate::model::worktree_status::{UNAVAILABLE, status_label};
use crate::views::store_model::{ModelEvent, StoreModel};
use gpui::{Context, Entity, EventEmitter, Subscription};
use perry_client_core::session::ToolStatus;
use perry_client_core::{ClientStore, SessionKey};
use perry_protocol::runner::WorktreeStatus;
use std::collections::HashMap;

struct Tracked {
    status: Loadable<Option<WorktreeStatus>>,
    watch: ToolWatch,
    /// The session had an open worktree at the last look.
    active: bool,
}

pub struct WorktreeStatusModel {
    model: Entity<StoreModel>,
    store: ClientStore,
    sessions: HashMap<SessionKey, Tracked>,
    _subscription: Subscription,
}

impl EventEmitter<()> for WorktreeStatusModel {}

/// The tool calls of a session: ID, tool name and whether the call ended.
fn tool_calls(store: &ClientStore, key: SessionKey) -> Vec<(String, String, bool)> {
    store
        .session_view(key)
        .map(|view| {
            view.tools
                .iter()
                .map(|(id, t)| (id.clone(), t.name.clone(), t.status != ToolStatus::Running))
                .collect()
        })
        .unwrap_or_default()
}

fn observe_tools(watch: &mut ToolWatch, store: &ClientStore, key: SessionKey) -> bool {
    let calls = tool_calls(store, key);
    watch.observe(
        calls
            .iter()
            .map(|(id, name, ended)| (id.as_str(), name.as_str(), *ended)),
    )
}

impl WorktreeStatusModel {
    pub fn new(model: Entity<StoreModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| match event {
            ModelEvent::Session(key) => this.on_session_changed(*key, cx),
            ModelEvent::Lists => this.on_lists(cx),
            _ => {}
        });
        Self {
            store: model.read(cx).store.clone(),
            model,
            sessions: HashMap::new(),
            _subscription: subscription,
        }
    }

    /// The session has an open worktree: a worktree that is not removed.
    fn has_worktree(&self, key: SessionKey, cx: &Context<Self>) -> bool {
        self.model
            .read(cx)
            .snapshot
            .any_session(key)
            .and_then(|s| s.worktree.as_ref())
            .is_some_and(|w| w.removed_at.is_none())
    }

    /// Start to follow a session (the shell opened it). The first status loads now. The tool
    /// watch starts with the calls that are there, so that old calls do not load it again.
    pub fn watch_session(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        if self.sessions.contains_key(&key) {
            return;
        }
        let mut watch = ToolWatch::default();
        observe_tools(&mut watch, &self.store, key);
        let active = self.has_worktree(key, cx);
        self.sessions.insert(
            key,
            Tracked {
                status: Loadable::default(),
                watch,
                active,
            },
        );
        if active {
            self.load(key, cx);
        }
    }

    fn on_session_changed(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(tracked) = self.sessions.get_mut(&key) else {
            return;
        };
        if observe_tools(&mut tracked.watch, &store, key) && tracked.active {
            self.load(key, cx);
        }
    }

    /// The lists changed: a restore or an archive can have changed the worktree of a session.
    fn on_lists(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<SessionKey> = self.sessions.keys().copied().collect();
        for key in keys {
            let active = self.has_worktree(key, cx);
            let Some(tracked) = self.sessions.get_mut(&key) else {
                continue;
            };
            if tracked.active == active {
                continue;
            }
            tracked.active = active;
            if active {
                self.load(key, cx);
            } else {
                // No worktree: no status. A request in flight is stale now.
                tracked.status = Loadable::default();
                cx.notify();
            }
        }
    }

    fn load(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(tracked) = self.sessions.get_mut(&key) else {
            return;
        };
        let generation = tracked.status.begin();
        cx.spawn(async move |this, cx| {
            let result = store
                .worktree_status(key.server, key.id)
                .await
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| {
                if let Some(t) = this.sessions.get_mut(&key) {
                    t.status.finish(generation, result);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The text for the top bar. `None` when there is nothing to show: the session has no open
    /// worktree, or the first answer has not come.
    pub fn label(&self, key: SessionKey) -> Option<String> {
        let t = self.sessions.get(&key)?;
        if !t.active {
            return None;
        }
        match (&t.status.value, &t.status.error) {
            // A newer error after an older value: the value is out of date.
            (_, Some(_)) => Some(UNAVAILABLE.to_owned()),
            (Some(Some(status)), None) => Some(status_label(status)),
            _ => None,
        }
    }
}
