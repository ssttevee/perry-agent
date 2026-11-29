//! The Files tab: the changes list and the file tree of the session. WI-038 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context, IntoElement, div};

pub(super) fn render(_cx: &mut Context<PerryApp>) -> AnyElement {
    div().into_any_element()
}
