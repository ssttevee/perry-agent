//! The drawing code of the pi parity features (design-v4 section 7.2): the command menu, the
//! toasts, the status chips and widgets of extensions, the context meter with its popover, the
//! session menu and the rows for compaction, retry, user bash, custom messages and errors.
//! The actions are in `parity.rs`.

use super::SessionPane;
use super::prompt_box::chip;
use crate::model::command_menu::Load;
use crate::model::markdown;
use crate::model::stats::{MeterLevel, cost_label, meter_level, percent_label, tokens_label};
use crate::theme::{CODE_FONT, theme};
use crate::widgets::{chevron, icon};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, SharedString, div, prelude::*, px,
    relative,
};
use perry_client_core::pi_parity::{NoticeLevel, WidgetPlacement};
use serde_json::Value;

/// The command menu shows at most this many items. The rest scrolls.
const MENU_MAX_HEIGHT: f32 = 240.;

/// A message of an extension that the transcript draws (see `render_custom_message`). The
/// fields `id` and `details` are for the custom looks of other items (WI-065).
#[allow(dead_code)]
pub(super) struct CustomMessage<'a> {
    /// The row index in the list. Use it with `self.toggle`.
    pub ix: usize,
    /// The key of the open state in `self.expanded`.
    pub id: &'a str,
    pub custom_type: &'a str,
    pub blocks: &'a [markdown::Block],
    /// The raw `details` of the message.
    pub details: Option<&'a Value>,
    /// The number of the first text block of the row (for `render_markdown`).
    pub first_block: usize,
}

impl SessionPane {
    // ---- above the prompt box ----

    /// The list of commands above the prompt card, while the text starts with "/".
    pub(super) fn render_command_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = &self.parity.menu;
        if !menu.open {
            return None;
        }
        let t = theme(cx).clone();
        let items = menu.items();
        let mut list = div().flex().flex_col();
        for (i, item) in items.iter().enumerate() {
            let selected = i == menu.selected;
            let pick = item.clone();
            list = list.child(
                div()
                    .debug_selector(move || format!("command-item-{i}"))
                    .id(("command-item", i))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .when(selected, |d| d.bg(t.active))
                    .hover(|d| d.bg(t.hover))
                    .child(
                        div()
                            .flex_none()
                            .font_family(CODE_FONT)
                            .text_size(px(12.))
                            .child(format!("/{}", item.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(item.description.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .child(item.origin),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick(&pick, window, cx);
                    })),
            );
        }
        let note = match &menu.load {
            Load::Loading | Load::NotLoaded => Some("Loading the commands of pi…".to_owned()),
            Load::Failed(e) => Some(format!("Cannot load the commands of pi: {e}")),
            Load::Loaded if items.is_empty() => Some("No command matches.".to_owned()),
            Load::Loaded => None,
        };
        Some(
            div()
                .debug_selector(|| "command-menu".to_owned())
                .w_full()
                .mb_2()
                .rounded_lg()
                .border_1()
                .border_color(t.border)
                .bg(t.card)
                .shadow_md()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("command-list")
                        .max_h(px(MENU_MAX_HEIGHT))
                        .overflow_y_scroll()
                        .py_1()
                        .child(list),
                )
                .children(note.map(|n| {
                    div()
                        .px_3()
                        .py_1()
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child(n)
                }))
                .into_any_element(),
        )
    }

    /// The widgets of extensions for one place, as text lines.
    pub(super) fn render_widgets(
        &self,
        placement: WidgetPlacement,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.view(cx)?;
        let t = theme(cx).clone();
        let mut col = div().w_full().flex().flex_col().gap_1();
        let mut any = false;
        for (key, widget) in &view.parity.widgets {
            if widget.placement != placement || widget.lines.is_empty() {
                continue;
            }
            any = true;
            let k = key.clone();
            col = col.child(
                div()
                    .debug_selector(move || format!("widget-{k}"))
                    .px_3()
                    .py_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.card)
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .children(widget.lines.iter().map(|l| div().child(l.clone()))),
            );
        }
        any.then(|| div().pb_2().child(col).into_any_element())
    }

    /// Small chips for the status entries of extensions (`setStatus`).
    pub(super) fn render_status_chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx)?;
        if view.parity.statuses.is_empty() {
            return None;
        }
        let t = theme(cx).clone();
        let chips = view.parity.statuses.iter().map(|(key, text)| {
            let k = key.clone();
            div()
                .debug_selector(move || format!("status-{k}"))
                .px_2()
                .py(px(2.))
                .rounded_full()
                .border_1()
                .border_color(t.border)
                .text_size(px(11.))
                .text_color(t.muted)
                .child(text.clone())
        });
        Some(
            div()
                .w_full()
                .pb_2()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .children(chips)
                .into_any_element(),
        )
    }

    /// The toasts of `notify` requests. They stack at the top right of the pane.
    pub(super) fn render_toasts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.parity.toasts.is_empty() || self.read_only {
            return None;
        }
        let t = theme(cx).clone();
        let toasts = self.parity.toasts.iter().map(|toast| {
            let seq = toast.seq;
            let color = match toast.level {
                NoticeLevel::Info => t.info,
                NoticeLevel::Warning => t.warn,
                NoticeLevel::Error => t.error,
            };
            div()
                .debug_selector(|| "toast".to_owned())
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_lg()
                .border_1()
                .border_color(color)
                .bg(t.card)
                .shadow_md()
                .text_size(px(13.))
                .child(div().flex_1().min_w_0().child(toast.message.clone()))
                .child(
                    div()
                        .id(("toast-close", seq as usize))
                        .flex_none()
                        .cursor_pointer()
                        .child(icon("x", t.muted).size(px(14.)))
                        .on_click(cx.listener(move |this, _, _, cx| this.dismiss_toast(seq, cx))),
                )
        });
        Some(
            div()
                .absolute()
                .top(px(44.))
                .right(px(16.))
                .w(px(320.))
                .max_w_full()
                .flex()
                .flex_col()
                .gap_2()
                .occlude()
                .children(toasts)
                .into_any_element(),
        )
    }

    // ---- the strip above the transcript ----

    /// The context meter: a small bar and the percent. It shows when the session has stats.
    pub(super) fn render_meter(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stats = self.view(cx)?.parity.stats?;
        let t = theme(cx).clone();
        let percent = stats.context_percent;
        let color = match percent.map(meter_level) {
            Some(MeterLevel::Full) => t.error,
            Some(MeterLevel::Warn) => t.warn,
            Some(MeterLevel::Ok) => t.ok,
            None => t.muted,
        };
        let fill = percent.map_or(0.0, |p| (p / 100.0).clamp(0.0, 1.0)) as f32;
        let open = self.parity.stats_open;
        Some(
            div()
                .debug_selector(|| "context-meter".to_owned())
                .id("context-meter")
                .flex_none()
                .h(px(24.))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(t.muted)
                .when(open, |d| d.bg(t.active))
                .hover(|d| d.bg(t.hover))
                .child(
                    div()
                        .w(px(36.))
                        .h(px(4.))
                        .rounded_full()
                        .bg(t.active)
                        .overflow_hidden()
                        .child(div().h_full().w(relative(fill)).bg(color)),
                )
                .child(percent_label(percent))
                // The press opens the popover (not the release), so that no later event of the
                // same click can close it again.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.toggle_stats(cx)),
                )
                .into_any_element(),
        )
    }

    /// The button of the session menu.
    pub(super) fn render_menu_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.parity.session_menu;
        div()
            .debug_selector(|| "session-menu".to_owned())
            .id("session-menu")
            .flex_none()
            .h(px(24.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .rounded_md()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(t.muted)
            .when(open, |d| d.bg(t.active))
            .hover(|d| d.bg(t.hover))
            .child("More")
            .child(icon("chevron-down", t.muted).size(px(12.)))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_session_menu(cx)))
            .into_any_element()
    }

    /// A layer under an open popover. A click on it closes the popover.
    pub(super) fn render_popover_backdrop(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !(self.parity.stats_open || self.parity.session_menu) {
            return None;
        }
        Some(
            div()
                .debug_selector(|| "popover-backdrop".to_owned())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_popovers(cx);
                    }),
                )
                .into_any_element(),
        )
    }

    /// The popover of the meter: tokens, cost and the context window.
    pub(super) fn render_stats_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.parity.stats_open {
            return None;
        }
        let t = theme(cx).clone();
        let stats = self.view(cx).and_then(|v| v.parity.stats);
        let line = |label: &str, value: String| {
            div()
                .flex()
                .flex_row()
                .justify_between()
                .gap_4()
                .child(div().text_color(t.muted).child(label.to_owned()))
                .child(div().child(value))
        };
        let mut body = div().flex().flex_col().gap_1().text_size(px(12.));
        match stats {
            None => {
                body = body.child(
                    div()
                        .text_color(t.muted)
                        .child("No stats yet. They come after the first turn."),
                );
            }
            Some(s) => {
                let window = s
                    .context_window
                    .map(|w| format!(" of {}", tokens_label(w)))
                    .unwrap_or_default();
                let used = s
                    .context_tokens
                    .map(|u| format!("{} tokens{window}", tokens_label(u)))
                    .unwrap_or_else(|| "unknown".to_owned());
                body = body
                    .child(line("Context", percent_label(s.context_percent)))
                    .child(line("Context tokens", used))
                    .child(line("Input", tokens_label(s.tokens.input)))
                    .child(line("Output", tokens_label(s.tokens.output)))
                    .child(line("Cache read", tokens_label(s.tokens.cache_read)))
                    .child(line("Cache write", tokens_label(s.tokens.cache_write)))
                    .child(line("Total tokens", tokens_label(s.tokens.total)))
                    .child(line("Cost", cost_label(s.cost)))
                    .child(line(
                        "Messages",
                        format!("{} ({} tool calls)", s.total_messages, s.tool_calls),
                    ));
            }
        }
        Some(self.popover("stats-popover", body, cx))
    }

    /// The session menu: export and copy. In a narrow window it also has Rename, Open parent
    /// and Archive, because the strip has no room for them.
    pub(super) fn render_session_menu(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.parity.session_menu {
            return None;
        }
        let key = self.key;
        let session = self.model.read(cx).snapshot.any_session(key).cloned();
        let parent = session
            .as_ref()
            .and_then(|s| s.parent_session_id)
            .map(|p| perry_client_core::SessionKey::new(key.server, p));
        let archived = session.as_ref().is_some_and(|s| s.archived_at.is_some());
        let t = theme(cx).clone();
        let item = |id: &'static str, label: &'static str| {
            div()
                .debug_selector(move || id.to_owned())
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(13.))
                .hover(|d| d.bg(t.hover))
                .child(label)
        };
        let body = div()
            .flex()
            .flex_col()
            .when(compact, |d| {
                d.child(item("menu-rename", "Rename").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.parity.session_menu = false;
                        cx.emit(super::PaneEvent::Rename(key));
                        cx.notify();
                    },
                )))
                .when_some(parent, |d, parent| {
                    d.child(
                        item("menu-open-parent", "Open parent").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.parity.session_menu = false;
                                cx.emit(super::PaneEvent::OpenInMain(parent));
                                cx.notify();
                            },
                        )),
                    )
                })
                .when(parent.is_none(), |d| {
                    d.child(
                        item("menu-archive", if archived { "Restore" } else { "Archive" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.parity.session_menu = false;
                                this.archive(!archived, cx);
                            })),
                    )
                })
            })
            .child(
                item("export-html", "Export as HTML").on_click(cx.listener(|this, _, _, cx| {
                    this.parity.session_menu = false;
                    this.export_html(cx);
                })),
            )
            .child(
                item("copy-last-answer", "Copy last answer")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_last_answer(cx))),
            );
        Some(self.popover("session-menu-popover", body, cx))
    }

    fn popover(
        &self,
        id: &'static str,
        body: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        div()
            .debug_selector(move || id.to_owned())
            .absolute()
            .top(px(34.))
            .right(px(12.))
            .w(px(260.))
            .max_w_full()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(t.border)
            .bg(t.bg)
            .shadow_lg()
            .occlude()
            .child(body)
            .into_any_element()
    }

    // ---- rows ----

    /// A message of an extension. This is the one place that maps a `customType` to a look.
    ///
    /// `perry-side-chat-context` and `perry-merge-back` go to `render_side_chat_row` (WI-065). `details` is the raw `details` of the message, and
    /// `id` is the key of the open state (use it with `self.expanded` and `self.toggle`).
    pub(super) fn render_custom_message(
        &mut self,
        message: &CustomMessage<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The rows of the side chat types (WI-065).
        if let Some(row) = self.render_side_chat_row(message, cx) {
            return row;
        }
        self.render_custom_default(message, cx)
    }

    /// The look of an unknown `customType`: a label and markdown, with a line at the left.
    fn render_custom_default(
        &mut self,
        message: &CustomMessage<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let ix = message.ix;
        let custom_type = message.custom_type;
        let body = self.render_markdown(message.blocks, message.first_block, false, cx);
        div()
            .debug_selector(move || format!("custom-row-{ix}"))
            .pl_3()
            .border_l_2()
            .border_color(t.border)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.muted)
                    .child(custom_type.to_owned()),
            )
            .child(body)
            .into_any_element()
    }

    /// A row with a title that opens to show text. Compaction and branch summaries use it.
    pub(super) fn render_summary_row(
        &mut self,
        ix: usize,
        id: &str,
        title: String,
        text: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.expanded.contains(id);
        let key = id.to_owned();
        let debug = id.to_owned();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .debug_selector(move || format!("summary:{debug}"))
                    .id(SharedString::from(format!("summary:{id}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .hover(|d| d.text_color(t.text))
                    .child(chevron(open, t.muted))
                    .child(title)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&key, ix, cx))),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .mt_1()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(t.border)
                        .text_size(px(12.))
                        .line_height(relative(1.5))
                        .child(text),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_compacting_row(&self, reason: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let why = match reason {
            "threshold" => " (the context is almost full)",
            "overflow" => " (the context was too large)",
            _ => "",
        };
        div()
            .debug_selector(|| "compacting-row".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .text_size(px(12.))
            .text_color(t.muted)
            .child(icon("refresh-cw", t.muted).size(px(14.)))
            .child(format!("Compacting the context{why}…"))
            .into_any_element()
    }

    pub(super) fn render_retry_row(
        &self,
        attempt: u32,
        max: u32,
        error: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        div()
            .debug_selector(|| "retry-row".to_owned())
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(t.warn)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .text_size(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(format!("Retry {attempt} of {max}: {error}")),
            )
            .child(
                chip("stop-retry", "Stop retry", false, cx)
                    .debug_selector(|| "stop-retry".to_owned())
                    .on_click(cx.listener(|this, _, _, cx| this.abort_retry(cx))),
            )
            .into_any_element()
    }

    pub(super) fn render_live_bash_row(&self, output: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        div()
            .debug_selector(|| "live-bash-row".to_owned())
            .rounded_lg()
            .border_1()
            .border_color(t.border)
            .bg(t.code_bg)
            .p_3()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_color(t.muted)
                    .child(icon("terminal", t.muted).size(px(14.)))
                    .child(div().flex_1().child("Shell command runs…"))
                    .child(
                        chip("stop-bash", "Stop", false, cx)
                            .debug_selector(|| "stop-bash".to_owned())
                            .on_click(cx.listener(|this, _, _, cx| this.abort_bash(cx))),
                    ),
            )
            .when(!output.is_empty(), |d| {
                d.child(
                    div()
                        .font_family(CODE_FONT)
                        .text_color(t.code_text)
                        .child(output.to_owned()),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_extension_error_row(
        &self,
        extension: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let name = extension
            .rsplit(['/', '\\'])
            .next()
            .filter(|n| !n.is_empty())
            .unwrap_or("extension");
        div()
            .debug_selector(|| "extension-error-row".to_owned())
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(t.error)
            .text_size(px(12.))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.error)
                    .child(format!("Extension error: {name}")),
            )
            .child(div().child(text.to_owned()))
            .into_any_element()
    }
}
