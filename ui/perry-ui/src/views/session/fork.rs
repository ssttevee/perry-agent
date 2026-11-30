//! The fork actions of a user message (WI-064, design-v4 section 7.4): "Fork from here" and
//! "Edit and resend" in the hover row. The pane only asks. The shell makes the call, opens the
//! new session and, for "Edit and resend", puts the text in its prompt box.

use super::{PaneEvent, SessionPane};
use crate::model::transcript::Row;
use crate::theme::theme;
use crate::widgets::{icon, tip};
use gpui::{AnyElement, App, Context, IntoElement, SharedString, div, prelude::*, px};

/// The label of the plain fork.
pub const FORK_LABEL: &str = "Fork from here";
/// The label of the fork that puts the text of the message in the prompt box.
pub const EDIT_LABEL: &str = "Edit and resend";

impl SessionPane {
    /// The session can be forked: it is a top-level session that is not archived, and the pane
    /// is not a read-only view (a side chat and a delegate have a parent, so the server refuses
    /// them too).
    pub(super) fn can_fork(&self, cx: &App) -> bool {
        let snapshot = &self.model.read(cx).snapshot;
        // A viewer cannot use sessions. When the client does not know the role (no workspace
        // yet), the buttons stay and the server answers 403 if needed.
        let viewer = snapshot
            .locate(self.key)
            .is_some_and(|(ws, _)| ws.my_role == Some(perry_protocol::Role::Viewer));
        !self.read_only
            && !viewer
            && snapshot
                .session(self.key)
                .is_some_and(|s| s.archived_at.is_none() && s.parent_session_id.is_none())
    }

    /// The two buttons of a user message with a pi entry id. The caller checks `can_fork`.
    pub(super) fn fork_actions(
        &self,
        ix: usize,
        entry_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let button = |id: &'static str,
                      label: &'static str,
                      glyph: &'static str,
                      edit: bool,
                      cx: &mut Context<Self>| {
            let entry = entry_id.to_owned();
            let selector: SharedString = format!("{id}-{ix}").into();
            div()
                .debug_selector({
                    let selector = selector.clone();
                    move || selector.to_string()
                })
                .id(selector)
                .px_1()
                .h(px(22.))
                .flex()
                .items_center()
                .gap_1()
                .rounded_md()
                .cursor_pointer()
                .hover(|d| d.bg(t.hover).text_color(t.text))
                .child(icon(glyph, t.muted).size(px(13.)))
                .tooltip(tip(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_fork(entry.clone(), edit, cx);
                }))
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(button("fork-here", FORK_LABEL, "git-fork", false, cx))
            .child(button("fork-edit", EDIT_LABEL, "pencil", true, cx))
            .into_any_element()
    }

    /// A user message that came from a live event has no pi entry id, so it cannot be forked.
    /// When the agent is idle, read the entries once for each number of user messages and give
    /// the ids to those messages.
    pub(super) fn sync_entry_ids(&mut self, cx: &mut Context<Self>) {
        if !self.can_fork(cx) || self.view(cx).is_none_or(|v| v.running) {
            return;
        }
        let users = self
            .transcript
            .rows
            .iter()
            .filter(|r| matches!(r, Row::User { .. }))
            .count();
        let missing = self
            .transcript
            .rows
            .iter()
            .any(|r| matches!(r, Row::User { entry_id: None, .. }));
        if !missing || self.ids_asked_for == Some(users) {
            return;
        }
        self.ids_asked_for = Some(users);
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |_, _| {
            if let Err(e) = store.refresh_entry_ids(key).await {
                tracing::debug!("cannot read the entry ids of the session: {e}");
            }
        })
        .detach();
    }

    /// Ask the shell to fork this session at the user message with `entry_id`.
    pub(crate) fn request_fork(&mut self, entry_id: String, edit: bool, cx: &mut Context<Self>) {
        if !self.can_fork(cx) {
            return;
        }
        cx.emit(PaneEvent::Fork {
            key: self.key,
            entry_id,
            edit,
        });
    }
}

impl SessionPane {
    /// A click on a message row pins its action row (copy, fork). A touch screen has no hover,
    /// so a tap is the only way to see the row. A mouse click pins it too: this is harmless, and
    /// it keeps one rule for touch, phone width and a pen. Hover still works.
    ///
    /// `moved` is true when the pointer moved between the press and the release: a drag that
    /// selects text ends in a click, and that is not a tap. The press of a plain click on text
    /// sets a collapsed selection (a caret), so the selection cannot tell a tap from a drag.
    pub(crate) fn tap_row(&mut self, ix: usize, moved: bool, cx: &mut Context<Self>) {
        self.row_tapped = true;
        // A selection that has text (a drag, a double click) is not a tap either.
        let selected = self
            .selection
            .read(cx)
            .selection
            .is_some_and(|s| !s.is_empty());
        if moved || selected {
            return;
        }
        if self.active_row != Some(ix) {
            self.active_row = Some(ix);
            cx.notify();
        }
    }

    /// A click that no row handled (it came to the list from empty space) unpins the row. The row
    /// handler runs first (a click goes from the inner element to the outer one).
    pub(crate) fn tap_empty_area(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.row_tapped) {
            return;
        }
        if self.active_row.take().is_some() {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn test_has_selection(&self, cx: &App) -> bool {
        self.selection.read(cx).selection.is_some()
    }

    #[cfg(test)]
    pub(crate) fn test_active_row(&self) -> Option<usize> {
        self.active_row
    }
}

/// How far the pointer can move between the press and the release of a tap.
const TAP_SLOP: f32 = 6.;

/// The click moved the pointer more than a tap does (a drag). A tap that GPUI recognized from
/// touch comes as a synthesized press and release at one place.
pub(super) fn click_moved(event: &gpui::ClickEvent) -> bool {
    match event {
        gpui::ClickEvent::Mouse(m) => {
            let d = m.up.position - m.down.position;
            f32::from(d.x).abs() > TAP_SLOP || f32::from(d.y).abs() > TAP_SLOP
        }
        _ => false,
    }
}
