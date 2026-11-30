//! Open a child (a delegate or a side chat) of the open session in its own tab. The list of the
//! children is in the thread details popover (`views/session/details.rs`, WI-073).

use crate::model::children::ChildKind;
use crate::views::shell::PerryApp;
use gpui::Context;
use perry_client_core::SessionKey;

impl PerryApp {
    /// Open a child in the tab of its kind.
    pub(crate) fn open_child_tab(
        &mut self,
        kind: ChildKind,
        child: SessionKey,
        cx: &mut Context<Self>,
    ) {
        match kind {
            ChildKind::Delegate => self.open_delegate_tab(child, cx),
            ChildKind::SideChat => self.open_chat_tab(child, cx),
        }
    }
}
