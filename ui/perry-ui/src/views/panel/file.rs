//! A file tab: one file or one diff, read-only. WI-038 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context, IntoElement, div};

pub(super) fn render(_path: &str, _cx: &mut Context<PerryApp>) -> AnyElement {
    div().into_any_element()
}
