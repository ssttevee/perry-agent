//! A terminal tab: one terminal of the session. WI-041 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context, IntoElement, div};

pub(super) fn render(_id: &str, _cx: &mut Context<PerryApp>) -> AnyElement {
    div().into_any_element()
}
