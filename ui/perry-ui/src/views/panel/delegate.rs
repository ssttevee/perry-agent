//! A delegate tab: the live transcript of a delegate session. WI-036 fills it in.

use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context};
use perry_client_core::SessionKey;

pub(super) fn render(_session: SessionKey, cx: &mut Context<PerryApp>) -> AnyElement {
    super::placeholder(
        "The delegate transcript comes with the Delegates tab (WI-036).",
        cx,
    )
}
