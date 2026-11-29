//! The side chat parts of the session pane (WI-065, design-v4 section 5.5): "Merge back" in the
//! tab bar of a side chat, the chip "Context from <side chat>" in the prompt box of the parent,
//! and the rows for the custom types `perry-side-chat-context` and `perry-merge-back`.
//! The rules are in `model/merge.rs`. The server stays the authority: its 409 text shows in
//! the pane.

use super::SessionPane;
use super::parity_view::CustomMessage;
use crate::model::merge::{
    NOT_SENT, PENDING_RULE, chip_label, delivery_failed, merge_back_reason, pending_title,
    row_title,
};
use crate::model::snapshot::session_title;
use crate::theme::theme;
use crate::widgets::{chevron, icon, tip};
use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};
use perry_client_core::SessionKey;
use perry_protocol::{PendingMerge, PromptBehavior};

/// The notice after a merge back.
const MERGE_NOTICE: &str = "The context goes with the next prompt of the main session.";

/// The state of the merge parts of a pane.
#[derive(Default)]
pub(super) struct MergeUi {
    /// A merge or a cancel call runs.
    busy: bool,
    /// The notice "The context goes with the next prompt" is on. It ends with the pending
    /// merge of this side chat. The number is the `rev` of the parent in the answer of the
    /// merge call: a snapshot of the parent with this `rev` or a newer one is not old.
    notice_rev: Option<u64>,
}

impl SessionPane {
    /// The key of the parent when this pane shows a side chat.
    fn parent_key(&self, cx: &gpui::App) -> Option<SessionKey> {
        let session = self.model.read(cx).snapshot.any_session(self.key)?;
        let parent = session.parent_session_id?;
        (session.trigger == perry_protocol::SessionTrigger::SideChat)
            .then(|| SessionKey::new(self.key.server, parent))
    }

    /// The merge that waits for the next prompt of this session.
    pub(super) fn pending_merge(&self, cx: &gpui::App) -> Option<PendingMerge> {
        self.model
            .read(cx)
            .snapshot
            .any_session(self.key)?
            .pending_merge
            .clone()
    }

    /// The pending merge that a prompt of this behavior must not meet. `Some(text)` blocks the
    /// send: a steer or a follow-up cannot carry the context.
    pub(super) fn merge_blocks(
        &self,
        behavior: PromptBehavior,
        cx: &gpui::App,
    ) -> Option<&'static str> {
        (behavior != PromptBehavior::Prompt && self.pending_merge(cx).is_some())
            .then_some(PENDING_RULE)
    }

    /// Clear the merge notice when the parent does not hold the merge of this side chat any
    /// more (it was delivered, cancelled or replaced). Call it after each model change.
    pub(super) fn sync_merge_notice(&mut self, cx: &gpui::App) {
        let Some(rev) = self.merge.notice_rev else {
            return;
        };
        let snap = &self.model.read(cx).snapshot;
        let Some(parent) = self.parent_key(cx).and_then(|k| snap.any_session(k)) else {
            return;
        };
        let held = parent
            .pending_merge
            .as_ref()
            .is_some_and(|m| m.side_chat_id == self.key.id);
        // A snapshot older than the merge call can miss the merge. Wait for a newer one.
        if !held && parent.rev >= rev {
            self.merge.notice_rev = None;
            // Do not clear a newer notice of another action.
            if self.notice.as_deref() == Some(MERGE_NOTICE) {
                self.notice = None;
            }
        }
    }

    /// "Merge back": add what the side chat did to the next prompt of the parent.
    fn merge_back(&mut self, cx: &mut Context<Self>) {
        if self.merge.busy {
            return;
        }
        self.merge.busy = true;
        self.error = None;
        self.notice = None;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.merge_back(key).await;
            let _ = this.update(cx, |this, cx| {
                this.merge.busy = false;
                match result {
                    Ok(parent) => {
                        this.merge.notice_rev = Some(parent.rev);
                        this.notice = Some(MERGE_NOTICE.to_owned());
                    }
                    Err(e) => this.error = Some(format!("Cannot merge back: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The "x" of the chip: remove the pending merge.
    fn cancel_merge(&mut self, cx: &mut Context<Self>) {
        if self.merge.busy {
            return;
        }
        self.merge.busy = true;
        self.error = None;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.cancel_pending_merge(key).await;
            let _ = this.update(cx, |this, cx| {
                this.merge.busy = false;
                if let Err(e) = result {
                    this.error = Some(format!("Cannot remove the context: {e}"));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The button "Merge back" for the bar of a side chat tab. `None` for other panes.
    pub(super) fn render_merge_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let parent_key = self.parent_key(cx)?;
        let t = theme(cx).clone();
        let snap = &self.model.read(cx).snapshot;
        let side = snap.any_session(self.key)?;
        let reason = merge_back_reason(side, snap.any_session(parent_key));
        let reason = if self.merge.busy {
            Some("Merging back…".to_owned())
        } else {
            reason
        };
        let enabled = reason.is_none();
        let help = reason.unwrap_or_else(|| {
            "Add this side chat to the next prompt of the main session.".to_owned()
        });
        let button = div()
            .debug_selector(|| "merge-back".to_owned())
            .id("merge-back")
            .flex_none()
            .px_2()
            .h(px(24.))
            .flex()
            .items_center()
            .rounded_md()
            .text_color(if enabled { t.text } else { t.muted })
            .child("Merge back")
            .tooltip(tip(help.clone()))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(t.hover))
                    .on_click(cx.listener(|this, _, _, cx| this.merge_back(cx)))
            })
            .when(!enabled, |d| d.opacity(0.6));
        Some(button.into_any_element())
    }

    /// The chip of a pending merge above the prompt card of the parent.
    pub(super) fn render_merge_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.pending_merge(cx)?;
        let t = theme(cx).clone();
        let snap = &self.model.read(cx).snapshot;
        let failed = snap.any_session(self.key).is_some_and(delivery_failed);
        // The title now, from the snapshot, else the title that the server sent.
        let title = snap
            .any_session(SessionKey::new(self.key.server, pending.side_chat_id))
            .map(session_title)
            .unwrap_or_else(|| pending_title(pending.title.as_deref()));
        let busy = self.merge.busy;
        Some(
            div()
                .debug_selector(|| "merge-chip".to_owned())
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .pb_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .rounded_lg()
                        .border_1()
                        .border_color(t.border)
                        .bg(t.card)
                        .text_size(px(12.))
                        .child(icon("messages-square", t.secondary).size(px(14.)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(t.text)
                                .child(chip_label(&title)),
                        )
                        .child(
                            div()
                                .debug_selector(|| "merge-chip-cancel".to_owned())
                                .id("merge-chip-cancel")
                                .flex_none()
                                .size(px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .tooltip(tip("Remove this context."))
                                .when(!busy, |d| {
                                    d.cursor_pointer().hover(|d| d.bg(t.hover)).on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_merge(cx)),
                                    )
                                })
                                .child(icon("x", t.secondary).size(px(14.))),
                        ),
                )
                .when(failed, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "merge-chip-note".to_owned())
                            .px_3()
                            .text_size(px(11.))
                            .text_color(t.warn)
                            .child(NOT_SENT),
                    )
                })
                .into_any_element(),
        )
    }

    /// A row for a custom message of the two side chat types. `None` for other types.
    pub(super) fn render_side_chat_row(
        &mut self,
        message: &CustomMessage<'_>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let snap = &self.model.read(cx).snapshot;
        let parent_title = self
            .parent_key(cx)
            .and_then(|k| snap.any_session(k))
            .map(session_title);
        let side_title = message
            .details
            .and_then(|d| d.get("side_chat_id"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse().ok())
            .and_then(|id| snap.any_session(SessionKey::new(self.key.server, id)))
            .map(session_title);
        let title = row_title(
            message.custom_type,
            parent_title.as_deref(),
            side_title.as_deref(),
        )?;
        let t = theme(cx).clone();
        let (ix, id) = (message.ix, message.id.to_owned());
        let open = self.expanded.contains(&id);
        let body =
            open.then(|| self.render_markdown(message.blocks, message.first_block, false, cx));
        Some(
            div()
                .debug_selector(move || format!("custom-row-{ix}"))
                .flex()
                .flex_col()
                .child(
                    div()
                        .debug_selector(move || format!("side-chat-row-{ix}"))
                        .id(gpui::SharedString::from(format!("side-chat-row:{id}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_h(px(24.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .hover(|d| d.text_color(t.text))
                        .child(chevron(open, t.muted))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(title),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(&id, ix, cx))),
                )
                .children(body.map(|b| {
                    div()
                        .mt_1()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(t.border)
                        .child(b)
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
impl SessionPane {
    pub(crate) fn test_merge_blocks(&self, behavior: PromptBehavior, cx: &gpui::App) -> bool {
        self.merge_blocks(behavior, cx).is_some()
    }
}
