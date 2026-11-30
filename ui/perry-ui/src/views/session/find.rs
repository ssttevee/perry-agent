//! The find bar of a thread view (WI-076, design-v5 section 9).
//!
//! Cmd-F (Ctrl-F elsewhere) opens a bar above the transcript. The matches come from
//! `model::find`. The pane keeps them, draws them as highlights and scrolls to the current one.
//! Enter goes to the next match, Shift-Enter to the previous one, Escape closes the bar.
//!
//! Each pane has its own state. The key binding works in the pane that holds the focus. On the
//! web, a key that an action handles gets `preventDefault`, so the browser find bar stays closed.

use super::SessionPane;
use crate::model::find::{Match, Target, counter, find_matches, step};
use crate::model::senders::without_files_block;
use crate::model::transcript::Row;
use crate::theme::theme;
use crate::widgets::input::focus_input;
use crate::widgets::{Changed, Nav, NavKey, TextInput, icon, tip};
use gpui::{
    AnyElement, Context, Entity, HighlightStyle, IntoElement, Rgba, SharedString, Subscription,
    Window, actions, div, prelude::*, px,
};
use std::ops::Range;

actions!(perry_find, [OpenFind]);

/// The find state of one pane.
pub(super) struct FindState {
    pub open: bool,
    pub input: Entity<TextInput>,
    pub matches: Vec<Match>,
    pub current: Option<usize>,
}

impl FindState {
    pub fn new(cx: &mut Context<SessionPane>) -> Self {
        Self {
            open: false,
            input: cx.new(|cx| TextInput::single_line("Find in this thread", cx).clearable()),
            matches: Vec::new(),
            current: None,
        }
    }

    /// The highlights of one text. The bool is true for the current match.
    pub fn ranges(&self, target: &Target) -> Vec<(Range<usize>, bool)> {
        self.matches
            .iter()
            .enumerate()
            .filter(|(_, m)| &m.target == target)
            .map(|(i, m)| (m.range.clone(), Some(i) == self.current))
            .collect()
    }
}

/// The highlight styles of the matches of `target`. Empty when the bar is closed.
pub(super) fn highlights(
    state: &FindState,
    target: &Target,
    cx: &gpui::App,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if !state.open || state.matches.is_empty() {
        return Vec::new();
    }
    let t = theme(cx);
    state
        .ranges(target)
        .into_iter()
        .map(|(range, current)| {
            let alpha = if current { 0.85 } else { 0.35 };
            (
                range,
                HighlightStyle {
                    background_color: Some(Rgba { a: alpha, ..t.warn }.into()),
                    ..Default::default()
                },
            )
        })
        .collect()
}

/// The subscriptions of the find input. The pane adds them to its own.
pub(super) fn subscribe(
    input: &Entity<TextInput>,
    window: &mut Window,
    cx: &mut Context<SessionPane>,
) -> Vec<Subscription> {
    vec![
        cx.subscribe(input, |this, _, _: &Changed, cx| {
            this.refresh_find(true, cx)
        }),
        cx.subscribe_in(
            input,
            window,
            |this, _, event: &Nav, window, cx| match event.0 {
                NavKey::Enter => this.move_find(false, cx),
                NavKey::ShiftEnter => this.move_find(true, cx),
                NavKey::Escape => this.close_find(window, cx),
                _ => {}
            },
        ),
    ]
}

impl SessionPane {
    /// Open the bar, focus its field and search for the text that is in it.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = true;
        self.find.input.update(cx, |i, cx| i.set_capture(true, cx));
        focus_input(&self.find.input, window, cx);
        self.refresh_find(true, cx);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        self.find.open = false;
        self.find.matches.clear();
        self.find.current = None;
        self.find.input.update(cx, |i, cx| i.set_capture(false, cx));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Search again. Call it when the query, the transcript or the set of open rows changes.
    /// `jump`: scroll to the current match (a change of the query). The current match stays
    /// the same one when it still exists.
    pub(super) fn refresh_find(&mut self, jump: bool, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        let query = self.find.input.read(cx).text().to_owned();
        let old = self
            .find
            .current
            .and_then(|c| self.find.matches.get(c))
            .cloned();
        self.find.matches = find_matches(
            &self.transcript,
            &self.expanded,
            &self.visible_user_lengths(),
            &query,
        );
        self.find.current = old
            .and_then(|m| self.find.matches.iter().position(|n| *n == m))
            .or(if self.find.matches.is_empty() {
                None
            } else {
                Some(0)
            });
        if jump {
            self.reveal_current_match(cx);
        }
        cx.notify();
    }

    /// The length of the shown text of each user row that has files (the view cuts the block).
    fn visible_user_lengths(&self) -> std::collections::HashMap<usize, usize> {
        self.row_files
            .keys()
            .filter_map(|ix| match self.transcript.rows.get(*ix)? {
                Row::User { text, .. } => Some((*ix, without_files_block(text).len())),
                _ => None,
            })
            .collect()
    }

    /// Go to the next (or previous) match and scroll to it.
    pub(super) fn move_find(&mut self, backwards: bool, cx: &mut Context<Self>) {
        self.find.current = step(self.find.current, self.find.matches.len(), backwards);
        self.reveal_current_match(cx);
        cx.notify();
    }

    fn reveal_current_match(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.find.current.and_then(|c| self.find.matches.get(c)) else {
            return;
        };
        let row = m.row;
        // A long user message is clipped. Open it, so that the match can show.
        if matches!(m.target, Target::Block(_)) {
            let key = format!("msg:{row}");
            if self.is_clipped_user(row) && !self.expanded.contains(&key) {
                self.toggle(&key, row, cx);
            }
        }
        self.list_state.scroll_to_reveal_item(row);
    }

    /// The row is a user message that the view clips (a long message that is not open).
    fn is_clipped_user(&self, row: usize) -> bool {
        matches!(self.transcript.rows.get(row), Some(Row::User { text, .. }) if super::transcript::is_long(text))
    }

    /// The bar, or nothing when it is closed.
    pub(super) fn render_find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.find.open {
            return None;
        }
        let t = theme(cx).clone();
        let label = counter(self.find.current, self.find.matches.len());
        let none = self.find.matches.is_empty();
        let step_button = |id: &'static str,
                           glyph: &'static str,
                           help: &'static str,
                           back: bool,
                           cx: &mut Context<Self>| {
            div()
                .debug_selector(move || id.to_owned())
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded_md()
                .cursor_pointer()
                .hover(|d| d.bg(t.hover))
                .when(none, |d| d.opacity(0.5))
                .child(icon(glyph, t.muted).size(px(14.)))
                .tooltip(tip(help))
                .on_click(cx.listener(move |this, _, _, cx| this.move_find(back, cx)))
        };
        Some(
            div()
                .debug_selector(|| "find-bar".to_owned())
                .flex_none()
                .w_full()
                .px_4()
                .py_1()
                .flex()
                .flex_row()
                .justify_end()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .p_1()
                        .rounded_lg()
                        .border_1()
                        .border_color(t.border)
                        .bg(t.card)
                        .child(div().w(px(200.)).child(self.find.input.clone()))
                        .child(
                            div()
                                .debug_selector(|| "find-count".to_owned())
                                .flex_none()
                                .min_w(px(52.))
                                .text_size(px(12.))
                                .text_color(t.muted)
                                .child(SharedString::from(label)),
                        )
                        .child(step_button(
                            "find-prev",
                            "chevron-up",
                            "Previous match (Shift+Enter)",
                            true,
                            cx,
                        ))
                        .child(step_button(
                            "find-next",
                            "chevron-down",
                            "Next match (Enter)",
                            false,
                            cx,
                        ))
                        .child(
                            div()
                                .debug_selector(|| "find-close".to_owned())
                                .id("find-close")
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(24.))
                                .rounded_md()
                                .cursor_pointer()
                                .hover(|d| d.bg(t.hover))
                                .child(icon("x", t.muted).size(px(14.)))
                                .tooltip(tip("Close (Escape)"))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
impl SessionPane {
    /// The bar is open, the number of matches and the number of the current match.
    pub(crate) fn test_find(&self) -> (bool, usize, Option<usize>) {
        (self.find.open, self.find.matches.len(), self.find.current)
    }

    pub(crate) fn test_find_query(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.find
            .input
            .update(cx, |i, cx| i.set_text(text, window, cx));
    }
}
