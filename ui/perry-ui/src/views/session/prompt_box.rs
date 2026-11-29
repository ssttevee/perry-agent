//! The prompt box of the session view and of the draft: a card with the text input, a footer
//! with controls, and a round send or stop button (design v2 section 6.2).

use super::SessionPane;
use super::transcript::column;
use crate::model::prompt;
use crate::theme::theme;
use crate::widgets::{TextInput, icon};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, IntoElement, SharedString,
    Stateful, Window, div, prelude::*, px,
};
use perry_client_core::QueuedPrompts;
use perry_client_core::pi_parity::WidgetPlacement;

/// The size of the round buttons.
const ROUND: f32 = 32.;

/// A footer control: a small chip with a label. Add `.on_click(..)` to it.
pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(28.))
        .px_2()
        .rounded_lg()
        .text_size(px(12.))
        .cursor_pointer()
        .text_color(if active { t.text } else { t.muted })
        .when(active, |d| d.bg(t.active))
        .hover(|d| d.bg(t.hover))
        .child(label.into())
}

/// A chip that opens a menu: the label and a chevron. The bundled web fonts have no "▾", so
/// the chevron is an icon.
pub fn menu_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let muted = theme(cx).muted;
    chip(id, label, false, cx).child(crate::widgets::icon("chevron-down", muted).size(px(12.)))
}

/// The round send button. It is grey when `enabled` is false.
pub fn send_button(
    id: impl Into<ElementId>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(ROUND))
        .rounded_full()
        .flex_none()
        .bg(if enabled { t.primary } else { t.active })
        .text_color(if enabled { t.on_primary } else { t.muted })
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.opacity(0.85)))
        .child(icon("arrow-up", if enabled { t.on_primary } else { t.muted }).size(px(16.)))
        .when(enabled, |d| d.on_click(on_click))
}

/// The round stop button (error color, square mark). It replaces the send button while the
/// agent runs and the field is empty.
pub fn stop_button(
    id: impl Into<ElementId>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .debug_selector(|| "stop-button".to_owned())
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(ROUND))
        .rounded_full()
        .flex_none()
        .bg(t.error)
        .cursor_pointer()
        .hover(|d| d.opacity(0.85))
        .child(div().size(px(11.)).rounded(px(2.)).bg(t.on_primary))
        .on_click(on_click)
}

/// The card: the input, and a footer with `controls` at the left and `action` at the right.
pub fn prompt_card(
    input: &Entity<TextInput>,
    controls: Vec<AnyElement>,
    action: AnyElement,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .w_full()
        .rounded(px(16.))
        .border_1()
        .border_color(t.input_border)
        .bg(t.card)
        .flex()
        .flex_col()
        .child(div().px_2().pt_1().child(input.clone()))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .pb_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .children(controls),
                )
                .child(action),
        )
}

/// Small cards for the prompts that pi still holds in its queue, and a "Clear" button. The
/// button calls `on_clear`.
pub fn queued_cards(
    queue: &QueuedPrompts,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Option<AnyElement> {
    if queue.is_empty() {
        return None;
    }
    let t = theme(cx);
    let card = |ix: usize, kind: &'static str, text: &String| {
        div()
            .id(("queued", ix))
            .flex()
            .flex_row()
            .gap_2()
            .items_center()
            .px_3()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(t.border)
            .bg(t.card)
            .text_size(px(12.))
            .text_color(t.muted)
            .child(div().flex_none().child(format!("Queued ({kind})")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(t.text)
                    .child(text.clone()),
            )
    };
    let mut col = div()
        .debug_selector(|| "queue-cards".to_owned())
        .w_full()
        .flex()
        .flex_col()
        .gap_1()
        .pb_2();
    for (i, text) in queue.steering.iter().enumerate() {
        col = col.child(card(i, "steer", text));
    }
    for (i, text) in queue.follow_up.iter().enumerate() {
        col = col.child(card(100 + i, "follow-up", text));
    }
    col = col.child(
        div().flex().flex_row().justify_end().child(
            chip("queue-clear", "Clear", false, cx)
                .debug_selector(|| "queue-clear".to_owned())
                .on_click(on_clear),
        ),
    );
    Some(col.into_any_element())
}

impl SessionPane {
    /// The place for the merge chip of a side chat (WI-065). It is empty now.
    fn merge_chip_slot(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        None
    }

    /// The place for the chips of attached images (WI-062). It is empty now. The footer of the
    /// card also takes more controls: add them to `controls` in `render_prompt_box` (for
    /// example an attach button before the model picker).
    fn attachment_slot(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        None
    }

    /// The box under the transcript. `running` is `true` while the agent works.
    pub(super) fn render_prompt_box(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let behavior = prompt::normalize(self.behavior, running);
        let empty = !prompt::can_send(self.input.read(cx).text());
        let mut controls: Vec<AnyElement> = Vec::new();
        // The model picker: a chip that opens the panel above the card.
        let session = self.model.read(cx).snapshot.any_session(self.key).cloned();
        let target = session.as_ref().map(|s| (self.key.server, s.workspace_id));
        let current = session.and_then(|s| s.model);
        self.picker.update(cx, |p, cx| {
            p.set_target(target, cx);
            p.set_current(current, cx);
        });
        let label = self.picker.read(cx).label();
        controls.push(
            menu_chip("model-picker", label, cx)
                .debug_selector(|| "model-picker".to_owned())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.model_panel = !this.model_panel;
                    if this.model_panel {
                        this.picker.update(cx, |p, cx| {
                            p.ensure_loaded(cx);
                            p.focus_filter(window, cx);
                        });
                    }
                    cx.notify();
                }))
                .into_any_element(),
        );
        if running {
            for (i, b) in prompt::allowed(true).iter().copied().enumerate() {
                controls.push(
                    chip(("mode", i), prompt::label(b), b == behavior, cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.behavior = b;
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        }
        let pane = cx.entity();
        let action = if running && empty {
            let pane = pane.clone();
            stop_button(
                "stop",
                move |_, _, cx| pane.update(cx, |this, cx| this.abort(cx)),
                cx,
            )
            .into_any_element()
        } else {
            let sending = self.sending;
            send_button(
                "send",
                !empty && !sending,
                move |_, window, cx| {
                    pane.update(cx, |this, cx| {
                        let text = this.input.read(cx).text().to_owned();
                        this.send(text, window, cx);
                    })
                },
                cx,
            )
            .into_any_element()
        };
        let pane_for_clear = cx.entity();
        let queued = self.view(cx).and_then(|v| {
            queued_cards(
                &v.queue,
                move |_, window, cx| {
                    pane_for_clear.update(cx, |this, cx| this.clear_queue(window, cx))
                },
                cx,
            )
        });
        // The order from top to bottom. The slots are for other items (see the functions).
        div()
            .flex_none()
            .w_full()
            .px_4()
            .pb_3()
            .child(
                column()
                    .flex()
                    .flex_col()
                    // Slot for WI-065: the chip "Context from <side chat>" (a pending merge).
                    .children(self.merge_chip_slot(cx))
                    .children(queued)
                    .children(self.render_widgets(WidgetPlacement::AboveEditor, cx))
                    .children(self.render_status_chips(cx))
                    .children(self.render_command_menu(cx))
                    .when(self.model_panel, |d| d.child(self.picker.clone()))
                    // Slot for WI-062: the chips of the attached images, above the card.
                    .children(self.attachment_slot(cx))
                    .child(prompt_card(&self.input, controls, action, cx))
                    .children(self.render_widgets(WidgetPlacement::BelowEditor, cx)),
            )
            .into_any_element()
    }
}
