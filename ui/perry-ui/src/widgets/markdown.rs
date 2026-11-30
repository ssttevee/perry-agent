//! The draw code of a markdown document (WI-077). `block` makes the element of one block of a
//! [`Document`](crate::model::markdown_doc::Document). The file tab keeps the parsed document and
//! calls `block` for the rows in view.
//!
//! - All texts use one [`SelectionModel`]. The number of a text is its `ix` in the document, so a
//!   selection can cross blocks and a copy uses `Document::texts`.
//! - A click on a link calls the [`LinkHandler`] of the [`Ctx`], so the file tab can open a file
//!   or scroll to a heading.
//! - An image shows a box with the alt text. The box opens the image target when it is clicked.

use crate::model::markdown_doc::{Align, Block, Inline, Item, Style};
use crate::theme::{CODE_FONT, size, theme};
use crate::widgets::icon;
use crate::widgets::text::{LinkHandler, SelectableText, SelectionModel};
use gpui::{
    AnyElement, App, ClipboardItem, Entity, FontWeight, HighlightStyle, SharedString,
    StrikethroughStyle, UnderlineStyle, div, prelude::*, px,
};
use std::ops::Range;

/// What the blocks need from the view.
#[derive(Clone)]
pub struct Ctx {
    pub selection: Entity<SelectionModel>,
    pub on_link: LinkHandler,
}

/// The selectable text of an inline, with its styles.
fn text(inline: &Inline, ctx: &Ctx, cx: &App) -> SelectableText {
    let t = theme(cx);
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut fonts: Vec<(Range<usize>, SharedString)> = Vec::new();
    let mut links = Vec::new();
    for span in &inline.spans {
        let style = match &span.style {
            Style::Code => {
                fonts.push((span.range.clone(), SharedString::from(CODE_FONT)));
                HighlightStyle {
                    background_color: Some(t.inline_code_bg.into()),
                    ..Default::default()
                }
            }
            Style::Bold => HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
            Style::Italic => HighlightStyle {
                font_style: Some(gpui::FontStyle::Italic),
                ..Default::default()
            },
            Style::Strike => HighlightStyle {
                strikethrough: Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(t.secondary.into()),
                }),
                ..Default::default()
            },
            Style::Link(url) => {
                links.push((span.range.clone(), url.clone()));
                HighlightStyle {
                    color: Some(t.primary.into()),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(t.primary.into()),
                        wavy: false,
                    }),
                    ..Default::default()
                }
            }
        };
        highlights.push((span.range.clone(), style));
    }
    SelectableText::new(
        ctx.selection.clone(),
        inline.ix,
        SharedString::from(inline.text.clone()),
        highlights,
        fonts,
    )
    .with_links(links)
    .with_link_handler(ctx.on_link.clone())
}

fn heading_size(level: u8) -> f32 {
    match level {
        1 => 26.,
        2 => 21.,
        3 => 18.,
        4 => 16.,
        _ => size::TEXT,
    }
}

/// The element of one block. `id` is a unique prefix for the ids of the inner elements.
pub fn block(b: &Block, id: &str, ctx: &Ctx, cx: &App) -> AnyElement {
    let t = theme(cx);
    match b {
        Block::Paragraph(inline) => div()
            .w_full()
            .text_size(px(size::TEXT))
            .line_height(px(22.))
            .child(text(inline, ctx, cx))
            .into_any_element(),
        Block::Heading { level, inline, .. } => {
            let size = heading_size(*level);
            div()
                .w_full()
                .pt_2()
                .pb_1()
                .text_size(px(size))
                .line_height(px(size * 1.35))
                .font_weight(FontWeight::BOLD)
                .when(*level <= 2, |d| d.border_b_1().border_color(t.border))
                .when(*level == 6, |d| d.text_color(t.secondary))
                .child(text(inline, ctx, cx))
                .into_any_element()
        }
        Block::Code { ix, text: code, .. } => {
            let copy = code.clone();
            let plain = SelectableText::new(
                ctx.selection.clone(),
                *ix,
                SharedString::from(code.clone()),
                Vec::new(),
                Vec::new(),
            );
            div()
                .w_full()
                .relative()
                .rounded_md()
                .bg(t.code_bg)
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-scroll")))
                        .w_full()
                        .overflow_x_scroll()
                        .p_3()
                        .font_family(CODE_FONT)
                        .text_size(px(size::CODE))
                        .line_height(px(19.))
                        .text_color(t.code_text)
                        .child(div().whitespace_nowrap().child(plain)),
                )
                .child(
                    div()
                        .absolute()
                        .top_1()
                        .right_1()
                        .debug_selector({
                            let id = format!("{id}-copy");
                            move || id.clone()
                        })
                        .id(SharedString::from(format!("{id}-copy")))
                        .size(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(t.code_bg)
                        .hover(|d| d.bg(t.hover))
                        .child(icon("copy", t.muted).size(px(14.)))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        }),
                )
                .into_any_element()
        }
        Block::Quote(blocks) => div()
            .w_full()
            .border_l_4()
            .border_color(t.border)
            .pl_3()
            .text_color(t.secondary)
            .flex()
            .flex_col()
            .gap_2()
            .children(blocks_of(blocks, id, ctx, cx))
            .into_any_element(),
        Block::List { start, items } => div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .children(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| list_item(*start, i, item, &format!("{id}-{i}"), ctx, cx)),
            )
            .into_any_element(),
        Block::Table { align, head, rows } => table(align, head, rows, id, ctx, cx),
        Block::Rule => div()
            .w_full()
            .my_2()
            .h(px(1.))
            .bg(t.border)
            .into_any_element(),
        Block::Image { src, alt } => {
            let src = src.clone();
            let on_link = ctx.on_link.clone();
            div()
                .debug_selector({
                    let id = format!("{id}-image");
                    move || id.clone()
                })
                .id(SharedString::from(format!("{id}-image")))
                .max_w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(t.border)
                .text_size(px(size::SMALL))
                .text_color(t.secondary)
                .cursor_pointer()
                .hover(|d| d.bg(t.hover))
                .child(icon("file", t.muted).size(px(14.)))
                .child(div().min_w_0().child(if alt.is_empty() {
                    "Image".to_owned()
                } else {
                    alt.clone()
                }))
                .on_click(move |_, window, cx| on_link(&src, window, cx))
                .into_any_element()
        }
    }
}

fn blocks_of(blocks: &[Block], id: &str, ctx: &Ctx, cx: &App) -> Vec<AnyElement> {
    blocks
        .iter()
        .enumerate()
        .map(|(i, b)| block(b, &format!("{id}-{i}"), ctx, cx))
        .collect()
}

fn list_item(
    start: Option<u64>,
    index: usize,
    item: &Item,
    id: &str,
    ctx: &Ctx,
    cx: &App,
) -> AnyElement {
    let t = theme(cx);
    let marker: AnyElement = match item.task {
        Some(done) => div()
            .mt(px(3.))
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .border_1()
            .border_color(if done { t.primary } else { t.input_border })
            .when(done, |d| d.bg(t.primary))
            .when(done, |d| d.child(icon("check", t.on_primary).size(px(12.))))
            .into_any_element(),
        None => div()
            .min_w(px(20.))
            .text_size(px(size::TEXT))
            .line_height(px(22.))
            .text_color(t.secondary)
            .text_right()
            .child(match start {
                Some(n) => format!("{}.", n + index as u64),
                None => "\u{2022}".to_owned(),
            })
            .into_any_element(),
    };
    div()
        .w_full()
        .flex()
        .flex_row()
        .gap_2()
        .child(div().flex_none().child(marker))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .children(blocks_of(&item.blocks, id, ctx, cx)),
        )
        .into_any_element()
}

fn table(
    align: &[Align],
    head: &[Inline],
    rows: &[Vec<Inline>],
    id: &str,
    ctx: &Ctx,
    cx: &App,
) -> AnyElement {
    let t = theme(cx);
    let columns = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
    let cell = |inline: Option<&Inline>, col: usize, bold: bool| {
        let a = align.get(col).copied().unwrap_or_default();
        div()
            .flex_1()
            .flex_basis(px(0.))
            .min_w(px(90.))
            .px_2()
            .py_1()
            .border_l_1()
            .border_color(t.border)
            .text_size(px(size::SMALL + 1.))
            .line_height(px(20.))
            .when(bold, |d| d.font_weight(FontWeight::BOLD))
            .when(a == Align::Center, |d| d.text_center())
            .when(a == Align::Right, |d| d.text_right())
            .children(inline.map(|i| text(i, ctx, cx)))
    };
    let row = |cells: &[Inline], bold: bool, bg: Option<gpui::Rgba>| {
        div()
            .w_full()
            .flex()
            .flex_row()
            .border_t_1()
            .border_color(t.border)
            .when_some(bg, |d, bg| d.bg(bg))
            .children((0..columns).map(|c| cell(cells.get(c), c, bold)))
    };
    div()
        .id(SharedString::from(format!("{id}-scroll")))
        .w_full()
        .overflow_x_scroll()
        .child(
            div()
                .min_w_full()
                .border_1()
                .border_color(t.border)
                .rounded_md()
                .overflow_hidden()
                .child(row(head, true, Some(t.hover)))
                .children(rows.iter().map(|r| row(r, false, None))),
        )
        .into_any_element()
}
