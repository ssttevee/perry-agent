//! A file tab: one file or one diff, read-only. WI-038 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context};

pub(super) fn render(_path: &str, cx: &mut Context<PerryApp>) -> AnyElement {
    super::placeholder("The file viewer comes with the Files tab (WI-038).", cx)
}
