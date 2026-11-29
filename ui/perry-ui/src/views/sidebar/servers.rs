//! The servers list of the sidebar: sign in, global config, reconnect and remove.

use super::connection_color;
use crate::host::host;
use crate::model::snapshot::status_label;
use crate::theme::theme;
use crate::views::settings::SettingsTarget;
use crate::views::shell::PerryApp;
use crate::widgets::{Kind, button};
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, prelude::*, px};
use perry_client_core::ConnectionStatus;

impl PerryApp {
    pub(super) fn render_servers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let single = host(cx).single_server();
        let mut out: Vec<AnyElement> = Vec::new();
        if !single {
            out.push(
                div()
                    .px_2()
                    .pb_2()
                    .child(
                        button("add-server", "+ Add server", Kind::Primary, cx).on_click(
                            cx.listener(|this, _, window, cx| this.open_add_server(window, cx)),
                        ),
                    )
                    .into_any_element(),
            );
        }
        for (i, s) in snap.servers.iter().enumerate() {
            let id = s.id;
            let signing = self.signing_in.contains(&id);
            let confirming = self.confirm_remove == Some(id);
            let needs_sign_in = matches!(s.status, ConnectionStatus::AuthRequired);
            out.push(
                div()
                    .px_2()
                    .py_2()
                    .mx_2()
                    .mb_2()
                    .rounded_md()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.raised)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .size(px(8.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(connection_color(&s.status, cx)),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(s.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .child(s.base_url.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(connection_color(&s.status, cx))
                            .child(status_label(&s.status)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_1()
                            .child(
                                button(
                                    ("signin", i),
                                    if signing { "Signing in…" } else { "Sign in" },
                                    if needs_sign_in {
                                        Kind::Primary
                                    } else {
                                        Kind::Plain
                                    },
                                    cx,
                                )
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.start_sign_in(id, cx)),
                                ),
                            )
                            .child(
                                button(("globalcfg", i), "Global config", Kind::Plain, cx)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_settings(
                                            SettingsTarget::Global(id),
                                            None,
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                            .child(
                                button(("reconnect", i), "Reconnect", Kind::Plain, cx).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.store(cx).reconnect(id);
                                    }),
                                ),
                            )
                            .when(!single, |d| {
                                d.child(
                                    button(
                                        ("remove", i),
                                        if confirming {
                                            "Confirm remove"
                                        } else {
                                            "Remove"
                                        },
                                        Kind::Danger,
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if this.confirm_remove == Some(id) {
                                                this.remove_server(id, cx);
                                            } else {
                                                this.confirm_remove = Some(id);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            }),
                    )
                    .into_any_element(),
            );
        }
        out
    }
}
