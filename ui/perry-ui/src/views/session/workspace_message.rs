//! The row of a message from a linked workspace (design v9, sections 5 and 6): a
//! `custom_message` with the custom type `perry-workspace-message`.
//!
//! The row has a header "From <workspace> / <session title>" above the text. A click on the
//! header opens the sender session, if the client has the session in its lists (so the user can
//! view it). Else the header is plain text. Details that do not match the contract give the
//! normal look of a custom message.

use super::parity_view::CustomMessage;
use super::{PaneEvent, SessionPane};
use crate::model::snapshot::session_title;
use crate::theme::theme;
use crate::widgets::{icon, tip};
use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};
use perry_client_core::SessionKey;
use perry_protocol::workspace_links::{WORKSPACE_MESSAGE_CUSTOM_TYPE, WorkspaceMessageDetails};

/// The header text of a message from a linked workspace.
pub(crate) fn header_text(workspace: &str, title: &str) -> String {
    format!("From {workspace} / {title}")
}

/// The `details` of a workspace message. `None` if they do not match the contract.
pub(crate) fn parse_details(
    details: Option<&serde_json::Value>,
) -> Option<WorkspaceMessageDetails> {
    serde_json::from_value(details?.clone()).ok()
}

impl SessionPane {
    /// A row for a message from a linked workspace. `None` for other types, and for details that
    /// are not valid.
    pub(super) fn render_workspace_message_row(
        &mut self,
        message: &CustomMessage<'_>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if message.custom_type != WORKSPACE_MESSAGE_CUSTOM_TYPE {
            return None;
        }
        let details = parse_details(message.details)?;
        let server = self.key.server;
        let sender = SessionKey::new(server, details.from_session_id);
        let snap = &self.model.read(cx).snapshot;
        // The live names win over the names in the message, because a person can rename them.
        let known = snap.any_session(sender).cloned();
        let title = known
            .as_ref()
            .map_or_else(|| details.from_title.clone(), session_title);
        let workspace = self
            .ctx_workspace_name(details.from_workspace_id, cx)
            .unwrap_or_else(|| details.from_workspace_name.clone());
        let header = header_text(&workspace, &title);
        let trigger = known.as_ref().map(|s| s.trigger);
        let t = theme(cx).clone();
        let body = self.render_markdown(message.blocks, message.first_block, false, cx);
        let ix = message.ix;
        let label = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .min_h(px(24.))
            .text_size(px(12.))
            .text_color(t.muted)
            .child(icon("link", t.muted).size(px(13.)))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(header),
            );
        let header = match trigger {
            Some(kind) => label
                .debug_selector(move || format!("workspace-message-header-{ix}"))
                .id(gpui::SharedString::from(format!("workspace-message:{ix}")))
                .cursor_pointer()
                .hover(|d| d.text_color(t.text))
                .tooltip(tip("Open the session"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(PaneEvent::OpenThread(sender, kind));
                }))
                .into_any_element(),
            None => label
                .debug_selector(move || format!("workspace-message-header-{ix}"))
                .into_any_element(),
        };
        Some(
            div()
                .debug_selector(move || format!("custom-row-{ix}"))
                .pl_3()
                .border_l_2()
                .border_color(t.border)
                .flex()
                .flex_col()
                .gap_1()
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }

    /// The current name of a workspace that the client knows.
    pub(super) fn ctx_workspace_name(
        &self,
        workspace: perry_protocol::WorkspaceId,
        cx: &gpui::App,
    ) -> Option<String> {
        self.model
            .read(cx)
            .snapshot
            .server(self.key.server)?
            .workspaces
            .iter()
            .find(|w| w.id == workspace)
            .map(|w| w.name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u64) -> String {
        format!("0190b000-0000-7000-8000-{n:012}")
    }

    #[test]
    fn the_header_names_the_workspace_and_the_session() {
        assert_eq!(
            header_text("Fabrum", "Fix the button"),
            "From Fabrum / Fix the button"
        );
    }

    #[test]
    fn details_of_the_contract_parse() {
        let value = json!({"from_workspace_id": id(2), "from_workspace_name": "Fabrum",
            "from_session_id": id(5), "from_title": "T", "sent_by": id(9)});
        let details = parse_details(Some(&value)).unwrap();
        assert_eq!(details.from_workspace_name, "Fabrum");
        assert_eq!(details.from_title, "T");
    }

    #[test]
    fn missing_or_wrong_details_do_not_parse() {
        assert!(parse_details(None).is_none());
        assert!(parse_details(Some(&json!({"from_title": "T"}))).is_none());
        assert!(parse_details(Some(&json!("text"))).is_none());
        let bad_id = json!({"from_workspace_id": "x", "from_workspace_name": "F",
            "from_session_id": id(5), "from_title": "T"});
        assert!(parse_details(Some(&bad_id)).is_none());
    }
}
