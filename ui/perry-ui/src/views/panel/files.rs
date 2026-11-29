//! The Files tab: the changes list and the file tree of the session. WI-038 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context};

pub(super) fn render(cx: &mut Context<PerryApp>) -> AnyElement {
    super::placeholder("The file browser comes with the Files tab (WI-038).", cx)
}
