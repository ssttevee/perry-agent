//! The side chat parts of the session pane (WI-065, design-v4 section 5.5; WI-072, design-v5
//! section 7.3): "Merge back" in the tab bar of a side chat, and the rows for the custom types
//! `perry-side-chat-context`, `perry-thread-links` and the old `perry-merge-back`.
//!
//! "Merge back" adds a link to the side chat for the next prompt of the parent and opens the
//! parent. The link is client state until the prompt (`ClientStore::add_pending_link`). The
//! chip for it comes with the prompt box of WI-075.

use super::parity_view::CustomMessage;
use super::{PaneEvent, SessionPane};
use crate::model::merge::{ThreadLink, merge_back_reason, parse_thread_links, row_title};
use crate::model::snapshot::session_title;
use crate::theme::theme;
use crate::widgets::{chevron, icon, tip};
use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};
use perry_client_core::SessionKey;

impl SessionPane {
    /// The key of the parent when this pane shows a side chat.
    fn parent_key(&self, cx: &gpui::App) -> Option<SessionKey> {
        let session = self.model.read(cx).snapshot.any_session(self.key)?;
        let parent = session.parent_session_id?;
        (session.trigger == perry_protocol::SessionTrigger::SideChat)
            .then(|| SessionKey::new(self.key.server, parent))
    }

    /// "Merge back": add a link to this side chat to the next prompt of the parent, and open the
    /// parent so that the user can add text and send. Nothing goes to the server now.
    fn merge_back(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.parent_key(cx) else {
            return;
        };
        let store = self.model.read(cx).store.clone();
        store.add_pending_link(parent, self.key.id);
        self.error = None;
        self.notice = Some(
            "This side chat is linked in the prompt of the main session. Add text and send."
                .to_owned(),
        );
        cx.emit(PaneEvent::OpenInMain(parent));
        cx.notify();
    }

    /// The button "Merge back" for the bar of a side chat tab. `None` for other panes.
    pub(super) fn render_merge_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let parent_key = self.parent_key(cx)?;
        let t = theme(cx).clone();
        let snap = &self.model.read(cx).snapshot;
        let side = snap.any_session(self.key)?;
        let reason = merge_back_reason(side, snap.any_session(parent_key));
        let enabled = reason.is_none();
        let help = reason.unwrap_or_else(|| {
            "Add a link to this side chat to the next prompt of the main session.".to_owned()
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

    /// The row of a `perry-thread-links` message: a chip for each linked thread. A click on a
    /// chip opens the thread. The chip shows the live title when the client knows the thread.
    fn render_links_row(
        &mut self,
        ix: usize,
        links: &[ThreadLink],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let server = self.key.server;
        let mut chips = Vec::new();
        for (n, link) in links.iter().enumerate() {
            let key = SessionKey::new(server, link.id);
            let snap = &self.model.read(cx).snapshot;
            let known = snap.any_session(key).map(|s| s.trigger);
            let title = snap
                .any_session(key)
                .map_or_else(|| link.title.clone(), session_title);
            // A target in another workspace shows "<workspace> / <title>". The live name of
            // the workspace wins over the name in the message. A click opens such a target
            // only if the client has it (so the user can view it).
            let cross = link.workspace_id.is_some();
            let workspace = link.workspace_id.map(|w| {
                self.ctx_workspace_name(w, cx)
                    .or_else(|| link.workspace_name.clone())
                    .unwrap_or_else(|| "Other workspace".to_owned())
            });
            let title = crate::model::links::link_label(workspace.as_deref(), &title);
            let clickable = !cross || known.is_some();
            let glyph = match link.kind {
                perry_protocol::SessionTrigger::SideChat => "messages-square",
                perry_protocol::SessionTrigger::Delegate => "bot",
                _ => "message-circle",
            };
            let kind = link.kind;
            chips.push(
                div()
                    .debug_selector(move || format!("link-chip-{ix}-{n}"))
                    .id(gpui::SharedString::from(format!("link-chip:{ix}:{n}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .max_w(px(280.))
                    .h(px(24.))
                    .px_2()
                    .rounded_full()
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(12.))
                    .text_color(t.text)
                    .when(clickable, |d| d.cursor_pointer().hover(|d| d.bg(t.hover)))
                    .when(link.archived, |d| d.opacity(0.6))
                    .child(icon(glyph, t.muted).size(px(13.)))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(title),
                    )
                    .when(clickable, |d| {
                        d.tooltip(tip(if link.archived {
                            "Open the thread (archived)"
                        } else {
                            "Open the thread"
                        }))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(PaneEvent::OpenThread(key, kind));
                        }))
                    }),
            );
        }
        div()
            .debug_selector(move || format!("custom-row-{ix}"))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child("Linked threads"),
            )
            .children(chips)
            .into_any_element()
    }

    /// A row for a custom message of the two side chat types. `None` for other types.
    pub(super) fn render_side_chat_row(
        &mut self,
        message: &CustomMessage<'_>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if message.custom_type == "perry-thread-links" {
            let links = parse_thread_links(message.details);
            if !links.is_empty() {
                return Some(self.render_links_row(message.ix, &links, cx));
            }
        }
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
