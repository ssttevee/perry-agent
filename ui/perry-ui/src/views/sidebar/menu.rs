//! The right-click menu of a thread (design v5 sections 5.3 and 14.1): Rename, Go to parent,
//! Filter, Settle or Unsettle, Select, Archive and Delete. Both views of the sidebar use it. The menu opens on a
//! right-click and on a long press (`widgets::context_menu`).
//!
//! "Filter" sets the project filter of the sidebar to the project of the thread. A chat sets it
//! to "Chats". The tree view has no "Filter" item. "Go to parent" shows for a child thread.
//! Archive and Delete ask first.

use crate::model::mailbox::chats_id;
use crate::model::snapshot::session_title;
use crate::views::dialogs::ConfirmDialog;
use crate::views::shell::PerryApp;
use crate::widgets::context_menu::{ContextMenu, MenuEntry, MenuItem, open_on};
use gpui::{AnyElement, AppContext as _, Context, IntoElement, Pixels, Point, Window};
use perry_client_core::{MailboxGroup, SessionKey, mailbox_state};

/// A command of the thread menu that waits for a confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThreadAction {
    Archive(SessionKey),
    Delete(SessionKey),
    /// Make a private session shared (design v10 section 2.3).
    MakeShared(SessionKey),
}

impl PerryApp {
    /// Make a row open the thread menu on a right-click or a long press.
    pub(super) fn with_thread_menu<E>(
        &self,
        row: E,
        key: SessionKey,
        cx: &mut Context<Self>,
    ) -> AnyElement
    where
        E: gpui::InteractiveElement + gpui::ParentElement + IntoElement,
    {
        let app = cx.entity();
        open_on(row, move |position, _, cx| {
            app.update(cx, |this, cx| this.open_thread_menu(key, position, cx));
        })
        .into_any_element()
    }

    /// Open the menu of a thread at `position` (window coordinates).
    pub(crate) fn open_thread_menu(
        &mut self,
        key: SessionKey,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let snap = &self.model.read(cx).snapshot;
        let Some(session) = snap.any_session(key) else {
            return;
        };
        let marks = snap.server(key.server).and_then(|s| s.marks.get(&key.id));
        let settled = mailbox_state(session, marks, self.now_ms(cx)).group == MailboxGroup::Settled;
        let project = session.project_id.unwrap_or_else(chats_id);
        let app = cx.entity();
        let item =
            |label: &'static str,
             icon: &'static str,
             run: fn(&mut PerryApp, SessionKey, &mut Window, &mut Context<PerryApp>)| {
                let app = app.clone();
                MenuItem::new(label, move |window, cx| {
                    app.update(cx, |this, cx| run(this, key, window, cx));
                })
                .icon(icon)
            };
        let filter = {
            let app = app.clone();
            MenuItem::new("Filter", move |_, cx| {
                app.update(cx, |this, cx| this.set_filter(vec![project], cx));
            })
            .icon("funnel")
        };
        let settle = if settled {
            item("Unsettle", "undo-2", |this, key, window, cx| {
                this.set_settled(key, false, window, cx)
            })
        } else {
            item("Settle", "check", |this, key, window, cx| {
                this.set_settled(key, true, window, cx)
            })
        };
        let parent = session.parent_session_id.map(|id| {
            let app = app.clone();
            let parent = SessionKey::new(key.server, id);
            MenuItem::new("Go to parent", move |window, cx| {
                app.update(cx, |this, cx| this.open_session(parent, window, cx));
            })
            .icon("arrow-up")
        });
        let mut entries = vec![MenuEntry::Item(item(
            "Rename",
            "pencil",
            |this, key, window, cx| this.open_rename(key, window, cx),
        ))];
        entries.extend(parent.map(MenuEntry::Item));
        // Only the owner sees a private session, so only the owner can make it shared. A child
        // follows its parent.
        if session.private && session.parent_session_id.is_none() {
            entries.push(MenuEntry::Item(item(
                "Make shared",
                "lock",
                |this, key, window, cx| {
                    this.ask_thread_action(ThreadAction::MakeShared(key), window, cx)
                },
            )));
        }
        if !self.sidebar.tree_view {
            entries.push(MenuEntry::Item(filter));
        }
        entries.extend([
            MenuEntry::Item(settle),
            MenuEntry::Item(item("Select", "square-check", |this, key, _, cx| {
                this.start_select(key, cx)
            })),
            MenuEntry::Separator,
            MenuEntry::Item(item("Archive", "archive", |this, key, window, cx| {
                this.ask_thread_action(ThreadAction::Archive(key), window, cx)
            })),
            MenuEntry::Item(item("Delete", "trash-2", |this, key, window, cx| {
                this.ask_thread_action(ThreadAction::Delete(key), window, cx)
            })),
        ]);
        self.open_context_menu(ContextMenu::new(position, entries), cx);
    }

    /// Ask the user to confirm Archive or Delete. The shell calls `run_thread_action` on the
    /// confirm.
    pub(crate) fn ask_thread_action(
        &mut self,
        action: ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = match action {
            ThreadAction::Archive(k) | ThreadAction::Delete(k) | ThreadAction::MakeShared(k) => k,
        };
        let Some(session) = self.model.read(cx).snapshot.any_session(key).cloned() else {
            return;
        };
        let title = session_title(&session);
        let dialog = match action {
            ThreadAction::Archive(_) => ConfirmDialog::new(
                "Archive the thread",
                &format!(
                    "Archive \"{title}\"? An archive is final: you cannot restore the thread \
                     later."
                ),
                "Archive",
            ),
            ThreadAction::MakeShared(_) => ConfirmDialog::new(
                "Make the thread shared",
                &format!(
                    "Make \"{title}\" shared? All members of the workspace will see it and \
                     can prompt it. You cannot undo this."
                ),
                "Make shared",
            ),
            ThreadAction::Delete(_) => ConfirmDialog::new(
                "Delete the thread",
                &format!("Delete \"{title}\" for good? You cannot undo this."),
                "Delete",
            ),
        }
        .cancel_label("Cancel");
        self.sidebar.pending_action = Some(action);
        let dialog = cx.new(|_| dialog);
        self.show_dialog(dialog, window, cx);
    }

    /// `true` while a confirm of a thread command is open.
    pub(crate) fn has_thread_action(&self) -> bool {
        self.sidebar.pending_action.is_some() || self.sidebar.select.pending.is_some()
    }

    /// The user closed the confirm.
    pub(crate) fn cancel_thread_action(&mut self) {
        self.sidebar.pending_action = None;
        self.sidebar.select.pending = None;
    }

    /// The user confirmed: do the command. The open view closes if it shows the thread.
    pub(crate) fn run_thread_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.select.pending.is_some() {
            self.run_bulk_action(window, cx);
            return;
        }
        let Some(action) = self.sidebar.pending_action.take() else {
            return;
        };
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let (key, result, what) = match action {
                ThreadAction::Archive(key) => (
                    key,
                    store.archive_session(key, true).await.map(|_| ()),
                    "archive",
                ),
                ThreadAction::Delete(key) => (key, store.delete_session(key).await, "delete"),
                ThreadAction::MakeShared(key) => (
                    key,
                    store.make_session_shared(key).await.map(|_| ()),
                    "make shared",
                ),
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    // Making shared keeps the view open.
                    Ok(()) if matches!(action, ThreadAction::MakeShared(_)) => {}
                    Ok(()) => {
                        if this.selected == Some(key) {
                            this.close_session_view(cx);
                        }
                    }
                    Err(e) => this.show_error(format!("Cannot {what} the thread: {e}"), cx),
                }
                this.model.update(cx, |m, cx| m.refresh(cx));
                cx.notify();
            });
        })
        .detach();
    }
}
