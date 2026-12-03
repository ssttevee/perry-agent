//! The older pages of the history (WI-137). The client loads the newest page when the session
//! opens. The next older page loads when the user scrolls to the top of the transcript, or
//! when the user clicks the bar above the list. A page that fails shows in the bar, and the
//! bar tries again on a click.

use super::SessionPane;
use crate::theme::theme;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

/// Load the next older page when one of the first rows is in view.
pub(super) const TOP_ROWS: usize = 3;

impl SessionPane {
    /// Ask the store for the next older page. It does nothing when the view has no older page,
    /// a request runs, or the last request failed (the user tries again with the bar).
    pub(super) fn load_older(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else {
            return;
        };
        if view.older_before.is_none() || view.older_loading || view.older_failed {
            return;
        }
        self.load_older_now(cx);
    }

    fn load_older_now(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |_, _| {
            if let Err(e) = store.load_older_entries(key).await {
                // The view has `older_failed`. The bar shows it.
                tracing::warn!(session = %key.id, "older entries: {e}");
            }
        })
        .detach();
    }

    /// The bar above the list. It shows when the history has older entries.
    pub(super) fn render_older_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx)?;
        view.older_before.as_ref()?;
        let t = theme(cx).clone();
        let (text, color, clickable) = if view.older_loading {
            ("Loading earlier messages…", t.muted, false)
        } else if view.older_failed {
            (
                "Could not load earlier messages. Click to try again.",
                t.error,
                true,
            )
        } else {
            ("Load earlier messages", t.muted, true)
        };
        let bar = div()
            .id("older-bar")
            .flex_none()
            .px_4()
            .py_1()
            .bg(t.card)
            .text_color(color)
            .text_size(px(12.))
            .debug_selector(|| "older-bar".to_owned())
            .child(text);
        Some(if clickable {
            bar.cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    // A failed page too: the store clears the flag when the new try starts.
                    this.load_older_now(cx);
                }))
                .into_any_element()
        } else {
            bar.into_any_element()
        })
    }

    /// The state of the bar: `(has older page, loading, failed)`.
    #[cfg(test)]
    pub(crate) fn test_older(&self, cx: &gpui::App) -> (bool, bool, bool) {
        self.view(cx)
            .map(|v| (v.older_before.is_some(), v.older_loading, v.older_failed))
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn test_following_tail(&self) -> bool {
        self.list_state.is_following_tail()
    }

    #[cfg(test)]
    pub(crate) fn test_scroll_top(&self) -> gpui::ListOffset {
        self.list_state.logical_scroll_top()
    }
}
