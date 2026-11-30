//! The workspace switcher of the sidebar: the button at the top and its popover (section 4.1).
//! The tree and the button come from the shared widget in `views/workspace_switcher.rs`. This
//! file keeps the open state and the actions of the sidebar.

use super::{Popover, SWITCHER_POPOVER_TOP};
use crate::host::host;
use crate::views::shell::PerryApp;
use crate::views::workspace_switcher::{
    SwitcherAction, SwitcherView, switcher_button, switcher_popover,
};
use gpui::{AnyElement, Context, Window, div, prelude::*};

impl PerryApp {
    /// The button with the name of the current workspace and its server.
    pub(super) fn render_switcher_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.sidebar.popover == Some(Popover::Switcher);
        let button = switcher_button(
            "workspace-switcher",
            &self.model.read(cx).snapshot,
            self.sidebar.current,
            open,
            cx,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            if this.sidebar.popover == Some(Popover::Switcher) {
                this.close_popover(cx);
            } else {
                this.open_popover(Popover::Switcher, window, cx);
            }
        }));
        div()
            .flex_none()
            .px_2()
            .pt_2()
            .child(button)
            .into_any_element()
    }

    /// The popover under the button: servers with their workspaces, and the footer actions.
    pub(super) fn render_switcher_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.model.read(cx).snapshot.clone();
        let view = SwitcherView {
            snap: &snap,
            current: self.sidebar.current,
            filter: &self.sidebar.switcher_filter,
            focus: &self.sidebar.popover_focus,
            id: "switcher",
            top: SWITCHER_POPOVER_TOP,
            left: 8.,
            single: host(cx).single_server(),
            server_actions: true,
            signing_in: &self.signing_in,
            confirm_remove: self.sidebar.confirm_remove,
        };
        switcher_popover(view, Self::on_switcher_action, cx)
    }

    fn on_switcher_action(
        &mut self,
        action: SwitcherAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SwitcherAction::Pick(key) => self.pick_workspace(key, window, cx),
            SwitcherAction::NewWorkspace(server) => {
                self.close_popover(cx);
                self.open_new_workspace(server, window, cx);
            }
            SwitcherAction::ManageServers => self.open_manage_servers(window, cx),
            SwitcherAction::AddServer => {
                self.close_popover(cx);
                self.open_add_server(window, cx);
            }
            SwitcherAction::SignIn(server) => self.start_sign_in(server, cx),
            SwitcherAction::Retry(server) => self.store(cx).reconnect(server),
            SwitcherAction::Remove(server) => {
                if self.sidebar.confirm_remove == Some(server) {
                    self.remove_server(server, cx);
                } else {
                    self.sidebar.confirm_remove = Some(server);
                    cx.notify();
                }
            }
            SwitcherAction::Close => self.close_popover(cx),
        }
    }
}
