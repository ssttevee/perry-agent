//! The transcript of the session view: the rows of the list, markdown and selectable text.

use super::SessionPane;
use crate::model::markdown::{self, SpanStyle};
use crate::model::transcript::{Row, ToolState};
use crate::theme::{CODE_FONT, theme};
use crate::widgets::{SelectableText, chevron};
use gpui::{
    AnyElement, App, Context, FontWeight, HighlightStyle, IntoElement, SharedString,
    UnderlineStyle, div, prelude::*, px, rgba,
};
use std::ops::Range;

impl SessionPane {
    fn text_block(
        &self,
        block_ix: usize,
        text: &str,
        spans: &[markdown::Span],
        cx: &App,
    ) -> SelectableText {
        let t = theme(cx);
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut fonts: Vec<(Range<usize>, SharedString)> = Vec::new();
        for span in spans {
            let style = match &span.style {
                SpanStyle::Code => {
                    fonts.push((span.range.clone(), SharedString::from(CODE_FONT)));
                    HighlightStyle {
                        background_color: Some(rgba(0x20222c14).into()),
                        ..Default::default()
                    }
                }
                SpanStyle::Bold => HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
                SpanStyle::Link(_) => HighlightStyle {
                    color: Some(t.accent.into()),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(t.accent.into()),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            };
            highlights.push((span.range.clone(), style));
        }
        SelectableText::new(
            self.selection.clone(),
            block_ix,
            SharedString::from(text.to_owned()),
            highlights,
            fonts,
        )
    }

    fn render_markdown(
        &self,
        blocks: &[markdown::Block],
        first_block: usize,
        live: bool,
        cx: &App,
    ) -> AnyElement {
        let t = theme(cx);
        let mut col = div().flex().flex_col().gap_2().w_full();
        for (i, b) in blocks.iter().enumerate() {
            let ix = first_block + i;
            col = col.child(match b {
                markdown::Block::Paragraph(inl) => div()
                    .child(self.text_block(ix, &inl.text, &inl.spans, cx))
                    .into_any_element(),
                markdown::Block::Heading { level, inline } => div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(match level {
                        1 => 20.,
                        2 => 17.,
                        _ => 15.,
                    }))
                    .child(self.text_block(ix, &inline.text, &inline.spans, cx))
                    .into_any_element(),
                markdown::Block::Item { marker, inline } => div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .pl_3()
                    .child(div().flex_none().text_color(t.muted).child(marker.clone()))
                    .child(div().flex_1().min_w_0().child(self.text_block(
                        ix,
                        &inline.text,
                        &inline.spans,
                        cx,
                    )))
                    .into_any_element(),
                markdown::Block::Code { lang, text } => div()
                    .w_full()
                    .rounded_md()
                    .bg(t.code_bg)
                    .text_color(t.code_text)
                    .font_family(CODE_FONT)
                    .text_size(px(12.))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when_some(lang.clone(), |d, l| {
                        d.child(div().text_size(px(10.)).opacity(0.6).child(l))
                    })
                    .child(self.text_block(ix, text, &[], cx))
                    .into_any_element(),
            });
        }
        if live {
            col = col.child(div().text_color(t.muted).text_size(px(11.)).child("…"));
        }
        col.into_any_element()
    }

    pub(super) fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let Some(row) = self.transcript.rows.get(ix).cloned() else {
            return div().into_any_element();
        };
        let first_block = self.transcript.block_start.get(ix).copied().unwrap_or(0);
        let frame = |label: &str, bg: gpui::Rgba| {
            div()
                .id(("row", ix))
                .w_full()
                .px_4()
                .py_2()
                .bg(bg)
                .border_b_1()
                .border_color(t.border)
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.muted)
                        .child(label.to_owned()),
                )
        };
        match row {
            Row::User { text } => frame("You", t.user_bg)
                .child(self.text_block(first_block, &text, &[], cx))
                .into_any_element(),
            Row::Assistant { blocks, live } => frame("Agent", t.bg)
                .child(self.render_markdown(&blocks, first_block, live, cx))
                .into_any_element(),
            Row::Thinking { text } => frame("Thinking", t.raised)
                .text_color(t.muted)
                .child(self.text_block(first_block, &text, &[], cx))
                .into_any_element(),
            Row::Note { text } => frame("", t.bg)
                .text_color(t.muted)
                .child(text)
                .into_any_element(),
            Row::Bash {
                command,
                output,
                exit_code,
            } => frame("Shell", t.raised)
                .child(
                    div()
                        .font_family(CODE_FONT)
                        .text_size(px(12.))
                        .child(format!("$ {command}")),
                )
                .when(!output.is_empty(), |d| {
                    d.child(
                        div()
                            .font_family(CODE_FONT)
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(output),
                    )
                })
                .when_some(exit_code.filter(|c| *c != 0), |d, c| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.error)
                            .child(format!("exit code {c}")),
                    )
                })
                .into_any_element(),
            Row::Tool {
                id,
                name,
                summary,
                args,
                state,
                output,
            } => {
                let open = self.expanded.contains(&id);
                let (mark, color) = match state {
                    ToolState::Pending => ("○", t.muted),
                    ToolState::Running => ("◐", t.warn),
                    ToolState::Done => ("✓", t.ok),
                    ToolState::Failed => ("✗", t.error),
                };
                let toggle_id = id.clone();
                frame("", t.raised)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.expanded.remove(&toggle_id) {
                            this.expanded.insert(toggle_id.clone());
                        }
                        // The row height changes. Tell the list to measure it again.
                        this.list_state.splice(ix..ix + 1, 1);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .items_center()
                            .text_size(px(12.))
                            .child(div().text_color(color).child(mark))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .font_family(CODE_FONT)
                                    .text_color(t.muted)
                                    .child(summary),
                            )
                            .child(chevron(open, t.muted)),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .font_family(CODE_FONT)
                                .text_size(px(11.))
                                .text_color(t.muted)
                                .child(args),
                        )
                        .when(!output.is_empty(), |d| {
                            d.child(
                                div()
                                    .font_family(CODE_FONT)
                                    .text_size(px(11.))
                                    .p_2()
                                    .rounded_md()
                                    .bg(t.code_bg)
                                    .text_color(t.code_text)
                                    .child(output),
                            )
                        })
                    })
                    .into_any_element()
            }
        }
    }
}
