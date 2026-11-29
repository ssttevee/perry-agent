//! A delegate tab: the live transcript of a delegate session. WI-036 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context, IntoElement, div};
use perry_client_core::SessionKey;

pub(super) fn render(_session: SessionKey, _cx: &mut Context<PerryApp>) -> AnyElement {
    div().into_any_element()
}
