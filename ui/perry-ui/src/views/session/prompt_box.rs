//! The prompt box of the session view: the text input, the behavior choice and the send and
//! abort buttons.

use super::SessionPane;
use crate::model::prompt;
use crate::theme::theme;
use crate::widgets::{Kind, button};
use gpui::{AnyElement, Context, IntoElement, div, prelude::*};

impl SessionPane {
    /// The box under the transcript. `running` is `true` while the agent works.
    pub(super) fn render_prompt_box(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let behavior = prompt::normalize(self.behavior, running);
        let mut modes = div().flex().flex_row().gap_1().items_center();
        for (i, b) in prompt::allowed(running).iter().copied().enumerate() {
            if prompt::allowed(running).len() > 1 {
                modes = modes.child(
                    button(
                        ("mode", i),
                        prompt::label(b),
                        if b == behavior {
                            Kind::Primary
                        } else {
                            Kind::Plain
                        },
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.behavior = b;
                        cx.notify();
                    })),
                );
            }
        }
        let send_label = prompt::label(behavior);
        let input = self.input.clone();
        div()
            .flex_none()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(t.border)
            .child(input.clone())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(modes)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .when(running, |d| {
                                d.child(
                                    button("abort", "Abort", Kind::Danger, cx)
                                        .on_click(cx.listener(|this, _, _, cx| this.abort(cx))),
                                )
                            })
                            .child(
                                button(
                                    "send",
                                    if self.sending {
                                        "Sending…"
                                    } else {
                                        send_label
                                    },
                                    Kind::Primary,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        let text = this.input.read(cx).text().to_owned();
                                        this.send(text, window, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .into_any_element()
    }
}
