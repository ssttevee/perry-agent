//! A terminal tab: one terminal of the session. WI-041 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context};

pub(super) fn render(_id: &str, cx: &mut Context<PerryApp>) -> AnyElement {
    super::placeholder("The terminal comes with the Terminal tab (WI-041).", cx)
}
