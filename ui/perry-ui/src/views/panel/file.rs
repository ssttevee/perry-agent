//! A file tab: one file or one diff, read-only, with line numbers in a monospace font. The text
//! can be selected with the mouse and copied (`Cmd+C` or `Ctrl+C`, or the copy button). The
//! state is in `FilesPanel` (`files.rs`).
//!
//! - A changed file has a "Diff" and a "File" toggle. A file that is not in the changes list
//!   shows the file only.
//! - A markdown file (`.md`, `.markdown`, `.mdx`) has a "Preview" and a "Source" toggle, and
//!   the "Diff" toggle when it is changed. Preview is the default (WI-077). The preview draws
//!   the parsed document (`model::markdown_doc`, `widgets::markdown`) in a variable height list.
//! - A file over 1 MiB shows "File too large". A binary file shows "Binary file".
//! - Each line is one row and one block of the selection, so a long file draws only the lines
//!   in view. The selection can cross rows. It does not scroll the list by itself while the
//!   pointer is outside.
//! - The "Wrap" toggle (local setting `file.wrap`, on by default, WI-081) chooses the row kind.
//!   With wrap, the rows are items of a variable height `list`. GPUI measures only the rows near
//!   the view and keeps the heights until the width changes. A wrapped line has one line number
//!   (on its first row) and one block of the selection, so a copy has no added line breaks.
//!   Without wrap, the rows are fixed height rows of a `uniform_list` that scrolls sideways.

use super::files::{FilesPanel, ParsedDiff};
use crate::model::file_diff::{LineKind, copy_lines};
use crate::model::files::{FileBody, FileMode, format_size, split_path};
use crate::model::local_settings::SettingKey;
use crate::model::markdown_doc::{self, LinkTarget};
use crate::model::selection::copy_text;
use crate::theme::{CODE_FONT, size, theme};
use crate::widgets::markdown as md;
use crate::widgets::{SelectableText, SelectionModel, icon};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, IntoElement, KeyDownEvent,
    ListHorizontalSizingBehavior, ListOffset, MouseButton, Rgba, SharedString, div, list,
    prelude::*, px, uniform_list,
};
use perry_client_core::SessionKey;
use std::ops::Range;
use std::rc::Rc;

/// The height of one text row.
const LINE_HEIGHT: f32 = 20.;
/// The width of one digit in the line number gutter (the code font at 12 px).
const DIGIT_WIDTH: f32 = 7.5;

/// The local setting for the "Wrap" toggle of the file tab. Wrap is on by default.
pub struct FileWrapSetting;

impl SettingKey for FileWrapSetting {
    type Value = bool;
    const KEY: &'static str = "file.wrap";
    fn default_value() -> bool {
        true
    }
}

fn wrap_enabled(cx: &App) -> bool {
    crate::host::local_settings(cx).get::<FileWrapSetting>()
}

fn gutter_width(digits: usize) -> f32 {
    digits.max(2) as f32 * DIGIT_WIDTH + 12.
}

/// Add an alpha value to a color, for the tint of an added or removed line.
fn tint(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

impl FilesPanel {
    /// The mode that the tab shows now. A file that is not in the changes list has no diff.
    fn effective_mode(&mut self, key: SessionKey, path: &str, cx: &mut Context<Self>) -> FileMode {
        let s = self.session(key, cx);
        let changed = s
            .changes
            .value
            .as_ref()
            .map(|items| items.iter().any(|c| c.path == path));
        let markdown = markdown_doc::is_markdown_path(path);
        let mode = s.tabs.get(path).map_or(FileMode::File, |t| t.mode);
        // The default view of a file with no diff: the preview of markdown, else the text.
        let plain = if markdown {
            FileMode::Preview
        } else {
            FileMode::File
        };
        match (changed, mode) {
            (Some(false), FileMode::Diff) => plain,
            (_, FileMode::Preview) if !markdown => FileMode::File,
            _ => mode,
        }
    }

    #[cfg(test)]
    pub(crate) fn effective_mode_for_test(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> FileMode {
        self.effective_mode(key, path, cx)
    }

    /// The error of a reload that failed while the tab still shows the older data.
    fn stale_error(
        &mut self,
        key: SessionKey,
        path: &str,
        mode: FileMode,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let tab = self.tab(key, path, cx)?;
        match mode {
            FileMode::Diff => tab.diff.value.as_ref().and(tab.diff.error.clone()),
            FileMode::File | FileMode::Preview => {
                tab.content.value.as_ref().and(tab.content.error.clone())
            }
        }
    }

    /// Does the changes list say that the file has a change?
    pub(crate) fn is_changed(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.session(key, cx)
            .changes
            .value
            .as_ref()
            .is_some_and(|items| items.iter().any(|c| c.path == path))
    }

    pub(crate) fn set_file_mode(
        &mut self,
        key: SessionKey,
        path: &str,
        mode: FileMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tab(key, path, cx) {
            tab.mode = mode;
        }
        cx.notify();
    }

    /// Turn wrap on or off for all file tabs on this device.
    pub(crate) fn set_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        crate::host::local_settings(cx).set::<FileWrapSetting>(&wrap);
        cx.notify();
    }

    /// The text that a copy gives: the selection, or the whole text when nothing is selected.
    pub(crate) fn copy_text_of(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let mode = self.effective_mode(key, path, cx);
        let tab = self.tab(key, path, cx)?;
        let texts: &[String] = match mode {
            FileMode::Diff => &tab.diff.value.as_ref()?.texts,
            FileMode::File | FileMode::Preview => match tab.content.value.as_ref()? {
                FileBody::Text(lines) => lines,
                _ => return None,
            },
        };
        if mode == FileMode::Preview
            && let Some(preview) = &tab.preview
            && let Some(s) = tab.preview_selection.read(cx).selection
            && !s.is_empty()
        {
            return Some(copy_text(&s, &preview.doc.texts));
        }
        let selection = match mode {
            FileMode::Diff => tab.diff_selection.read(cx).selection,
            FileMode::File | FileMode::Preview => tab.file_selection.read(cx).selection,
        };
        // The preview copies the source text when nothing is selected in it.
        let selection = selection.filter(|_| mode != FileMode::Preview);
        match selection {
            Some(s) if !s.is_empty() => Some(copy_lines(&s, texts)),
            _ => Some(texts.join("\n")),
        }
    }

    pub(crate) fn copy_to_clipboard(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = self.copy_text_of(key, path, cx)
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Request the data that the tab shows, when nothing was requested yet.
    fn ensure_file(&mut self, key: SessionKey, path: &str, mode: FileMode, cx: &mut Context<Self>) {
        if self.session(key, cx).changes.is_idle() {
            self.load_changes(key, cx);
        }
        let Some(tab) = self.tab(key, path, cx) else {
            return;
        };
        match mode {
            FileMode::Diff if tab.diff.is_idle() => self.load_diff(key, path, cx),
            FileMode::File | FileMode::Preview if tab.content.is_idle() => {
                self.load_content(key, path, cx)
            }
            _ => {}
        }
    }

    pub(crate) fn render_file(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.session(key, cx);
        self.tab(key, path, cx);
        let mode = self.effective_mode(key, path, cx);
        self.ensure_file(key, path, mode, cx);
        let changed = self.is_changed(key, path, cx);
        let t = theme(cx).clone();
        let (dir, name) = split_path(path);

        let markdown = markdown_doc::is_markdown_path(path);
        let segment = |id: &'static str, label: &'static str, target: FileMode| {
            let path = path.to_owned();
            div()
                .debug_selector(move || id.to_owned())
                .id(id)
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(size::SMALL))
                .text_color(if mode == target { t.text } else { t.secondary })
                .when(mode == target, |d| d.bg(t.active))
                .hover(|d| d.bg(t.hover))
                .child(label)
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set_file_mode(key, &path, target, cx)),
                )
        };
        let icon_button = |id: &'static str, name: &'static str| {
            div()
                .debug_selector(move || id.to_owned())
                .id(id)
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .text_color(t.secondary)
                .hover(|d| d.bg(t.hover))
                .child(icon(name, t.secondary))
        };
        let copy_path = path.to_owned();
        let wrap = wrap_enabled(cx);
        let header = div()
            .flex_none()
            .h(px(40.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap_2()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(px(size::SMALL))
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(size::XSMALL))
                            .text_color(t.muted)
                            .child(dir.to_owned()),
                    ),
            )
            .when(markdown, |d| {
                d.child(segment("file-mode-preview", "Preview", FileMode::Preview))
                    .child(segment("file-mode-file", "Source", FileMode::File))
                    .when(changed, |d| {
                        d.child(segment("file-mode-diff", "Diff", FileMode::Diff))
                    })
            })
            .when(changed && !markdown, |d| {
                d.child(segment("file-mode-diff", "Diff", FileMode::Diff))
                    .child(segment("file-mode-file", "File", FileMode::File))
            })
            .when(mode != FileMode::Preview, |d| {
                d.child(
                    div()
                        .debug_selector(|| "file-wrap".to_owned())
                        .id("file-wrap")
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .text_size(px(size::SMALL))
                        .text_color(if wrap { t.text } else { t.secondary })
                        .when(wrap, |d| d.bg(t.active))
                        .hover(|d| d.bg(t.hover))
                        .child("Wrap")
                        .on_click(cx.listener(move |this, _, _, cx| this.set_wrap(!wrap, cx))),
                )
            })
            .child(icon_button("file-copy", "copy").on_click(
                cx.listener(move |this, _, _, cx| this.copy_to_clipboard(key, &copy_path, cx)),
            ))
            .child(
                icon_button("file-refresh", "refresh-cw")
                    .on_click(cx.listener(move |this, _, _, cx| this.reload(key, cx))),
            );

        let body = match mode {
            FileMode::Diff => self.render_diff_body(key, path, cx),
            FileMode::File => self.render_text_body(key, path, cx),
            FileMode::Preview => self.render_preview_body(key, path, cx),
        };
        let key_path = path.to_owned();
        let stale = self.stale_error(key, path, mode, cx).map(|e| {
            div()
                .flex_none()
                .px_2()
                .pb_1()
                .text_size(px(size::XSMALL))
                .text_color(t.error)
                .child(format!("Cannot reload, the text may be old: {e}"))
        });
        div()
            .debug_selector(|| "file-tab".to_owned())
            .id("file-tab")
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "c" && event.keystroke.modifiers.secondary(cx) {
                    this.copy_to_clipboard(key, &key_path, cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .children(stale)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// A message in the middle of the body, with a smaller second line.
    fn state_text(first: &str, second: Option<String>, error: bool, cx: &App) -> AnyElement {
        let t = theme(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .p_4()
            .text_center()
            .text_size(px(size::SMALL))
            .text_color(if error { t.error } else { t.muted })
            .child(first.to_owned())
            .when_some(second, |d, s| {
                d.child(div().text_size(px(size::XSMALL)).child(s))
            })
            .into_any_element()
    }

    fn render_text_body(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tab) = self.tab(key, path, cx) else {
            return div().into_any_element();
        };
        let error = tab.content.error.clone();
        let scroll = tab.scroll.clone();
        let state = tab.file_list.clone();
        let wrap = wrap_enabled(cx);
        match &tab.content.value {
            None => match error {
                Some(e) => Self::state_text(&e, None, true, cx),
                None => Self::state_text("Loading…", None, false, cx),
            },
            Some(FileBody::Binary) => Self::state_text("Binary file", None, false, cx),
            Some(FileBody::TooLarge(bytes)) => Self::state_text(
                "File too large",
                Some(format!(
                    "{} is more than the limit of 1 MiB.",
                    format_size(*bytes)
                )),
                false,
                cx,
            ),
            Some(FileBody::Text(lines)) if lines.is_empty() => {
                Self::state_text("The file is empty.", None, false, cx)
            }
            Some(FileBody::Text(lines)) => {
                let n = lines.len();
                let digits = n.to_string().len();
                let longest = if wrap { 0 } else { longest_line(lines) };
                let path = path.to_owned();
                if wrap {
                    Self::wrapped_list(
                        &state,
                        cx.processor(move |this, ix, _, cx| {
                            this.text_rows(key, &path, digits, ix..ix + 1, true, cx)
                                .pop()
                                .unwrap_or_else(|| div().into_any_element())
                        }),
                    )
                } else {
                    Self::text_list(
                        "file-text",
                        n,
                        longest,
                        &scroll,
                        cx.processor(move |this, range, _, cx| {
                            this.text_rows(key, &path, digits, range, false, cx)
                        }),
                    )
                }
            }
        }
    }

    /// What a click on a link of the preview does. The path is the markdown file.
    pub(crate) fn follow_link(
        &mut self,
        key: SessionKey,
        path: &str,
        href: &str,
        cx: &mut Context<Self>,
    ) {
        match markdown_doc::resolve_link(path, href) {
            LinkTarget::External(url) => {
                crate::host::open_url(cx, &url);
            }
            LinkTarget::Anchor(slug) => self.scroll_to_anchor(key, path, &slug, cx),
            LinkTarget::File {
                path: target,
                anchor,
            } => {
                if target == path {
                    if let Some(slug) = anchor {
                        self.scroll_to_anchor(key, path, &slug, cx);
                    }
                    return;
                }
                if let Some(slug) = anchor
                    && markdown_doc::is_markdown_path(&target)
                    && let Some(tab) = self.tab(key, &target, cx)
                {
                    tab.pending_anchor = Some(slug);
                }
                self.open_file(key, &target, FileMode::File, cx);
            }
            LinkTarget::Invalid => {}
        }
    }

    /// Scroll the preview to the heading with this slug. A slug that is not in the document
    /// changes nothing.
    pub(crate) fn scroll_to_anchor(
        &mut self,
        key: SessionKey,
        path: &str,
        slug: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab(key, path, cx) else {
            return;
        };
        let Some(preview) = &tab.preview else {
            return;
        };
        if let Some(item_ix) = preview.doc.anchor(slug) {
            preview.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn render_preview_body(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tab) = self.tab(key, path, cx) else {
            return div().into_any_element();
        };
        let selection = tab.preview_selection.clone();
        let Some(preview) = &tab.preview else {
            // No preview: the text is not there yet, or it is binary or too large. A pending
            // anchor stays until the preview is there.
            return self.render_text_body(key, path, cx);
        };
        let (doc, state) = (preview.doc.clone(), preview.list.clone());
        let pending = tab.pending_anchor.take();
        if doc.blocks.is_empty() {
            return Self::state_text("The file is empty.", None, false, cx);
        }
        if let Some(slug) = pending {
            self.scroll_to_anchor(key, path, &slug, cx);
        }
        let this = cx.entity().downgrade();
        let md_path = path.to_owned();
        let ctx = md::Ctx {
            selection,
            on_link: Rc::new(move |href, _, cx| {
                let _ = this.update(cx, |this, cx| this.follow_link(key, &md_path, href, cx));
            }),
        };
        let rows = doc.clone();
        list(state, move |ix, _, cx| {
            let Some(b) = rows.blocks.get(ix) else {
                return div().into_any_element();
            };
            div()
                .w_full()
                .max_w(px(820.))
                .mx_auto()
                .px_4()
                .pt(px(if ix == 0 { 8. } else { 0. }))
                .pb_3()
                .child(md::block(b, &format!("md-{ix}"), &ctx, cx))
                .into_any_element()
        })
        .size_full()
        .into_any_element()
    }

    fn render_diff_body(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let Some(tab) = self.tab(key, path, cx) else {
            return div().into_any_element();
        };
        let error = tab.diff.error.clone();
        let scroll = tab.scroll.clone();
        let state = tab.diff_list.clone();
        let wrap = wrap_enabled(cx);
        match &tab.diff.value {
            None => match error {
                Some(e) => Self::state_text(&e, None, true, cx),
                None => Self::state_text("Loading…", None, false, cx),
            },
            Some(d) if d.lines.is_empty() => Self::state_text("No changes.", None, false, cx),
            Some(d) => {
                let n = d.lines.len();
                let longest = if wrap { 0 } else { longest_line(&d.texts) };
                let banner = d.truncated.then(|| {
                    div()
                        .flex_none()
                        .px_2()
                        .pb_1()
                        .text_size(px(size::XSMALL))
                        .text_color(t.warn)
                        .child("The diff is cut. It is larger than 1 MiB.")
                });
                let path = path.to_owned();
                let list = if wrap {
                    Self::wrapped_list(
                        &state,
                        cx.processor(move |this, ix, _, cx| {
                            this.diff_rows(key, &path, ix..ix + 1, true, cx)
                                .pop()
                                .unwrap_or_else(|| div().into_any_element())
                        }),
                    )
                } else {
                    Self::text_list(
                        "file-diff",
                        n,
                        longest,
                        &scroll,
                        cx.processor(move |this, range, _, cx| {
                            this.diff_rows(key, &path, range, false, cx)
                        }),
                    )
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .children(banner)
                    .child(div().flex_1().min_h_0().child(list))
                    .into_any_element()
            }
        }
    }

    /// The list for the lines of a file or a diff. The width follows the longest line, and the
    /// list scrolls sideways.
    fn text_list(
        id: &'static str,
        count: usize,
        longest: usize,
        scroll: &gpui::UniformListScrollHandle,
        render: impl Fn(Range<usize>, &mut gpui::Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> AnyElement {
        uniform_list(id, count, render)
            .track_scroll(scroll)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .with_width_from_item(Some(longest))
            .size_full()
            .font_family(CODE_FONT)
            .text_size(px(12.))
            .into_any_element()
    }

    /// The list for wrap mode: one item for each line, with a height that follows the wrapped
    /// text. GPUI measures the items near the view and keeps their heights for the width.
    fn wrapped_list(
        state: &gpui::ListState,
        render: impl Fn(usize, &mut gpui::Window, &mut App) -> AnyElement + 'static,
    ) -> AnyElement {
        // `List` has no text style of its own, so the font is set on a parent and on each row.
        div()
            .size_full()
            .font_family(CODE_FONT)
            .text_size(px(12.))
            .child(list(state.clone(), render).size_full())
            .into_any_element()
    }

    /// One row: the gutters (not selectable) and the text of a line.
    #[allow(clippy::too_many_arguments)]
    fn line_row(
        ix: usize,
        gutters: &[(Option<u32>, usize)],
        text: &str,
        bg: Option<Rgba>,
        color: Rgba,
        selection: Entity<SelectionModel>,
        wrap: bool,
        cx: &App,
    ) -> AnyElement {
        let t = theme(cx);
        let mut row = div()
            .id(("line", ix))
            .debug_selector(move || format!("line-{ix}"))
            .flex()
            .flex_row()
            .text_color(color)
            .when_some(bg, |d, bg| d.bg(bg))
            .map(|d| {
                if wrap {
                    d.w_full()
                        .min_h(px(LINE_HEIGHT))
                        // The `list` does not pass its text style to the rows it measures, so
                        // the row sets the code font itself (the measure uses it too).
                        .font_family(CODE_FONT)
                        .text_size(px(12.))
                        .line_height(px(LINE_HEIGHT))
                } else {
                    d.h(px(LINE_HEIGHT)).min_w_full().items_center()
                }
            });
        for (number, digits) in gutters {
            row = row.child(
                div()
                    .flex_none()
                    .w(px(gutter_width(*digits)))
                    .pr_2()
                    .text_right()
                    .text_color(t.muted)
                    .child(number.map(|n| n.to_string()).unwrap_or_default()),
            );
        }
        row.child(
            div()
                .map(|d| {
                    if wrap {
                        d.flex_1().min_w_0()
                    } else {
                        d.flex_none().whitespace_nowrap()
                    }
                })
                .pr_4()
                .child(SelectableText::new(
                    selection,
                    ix,
                    SharedString::from(text.to_owned()),
                    Vec::new(),
                    Vec::new(),
                )),
        )
        .into_any_element()
    }

    fn text_rows(
        &mut self,
        key: SessionKey,
        path: &str,
        digits: usize,
        range: Range<usize>,
        wrap: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let color = theme(cx).text;
        let Some(tab) = self.tab(key, path, cx) else {
            return Vec::new();
        };
        let selection = tab.file_selection.clone();
        let Some(FileBody::Text(lines)) = tab.content.value.as_ref() else {
            return Vec::new();
        };
        range
            .filter_map(|ix| {
                let text = lines.get(ix)?;
                Some(Self::line_row(
                    ix,
                    &[(Some(ix as u32 + 1), digits)],
                    text,
                    None,
                    color,
                    selection.clone(),
                    wrap,
                    cx,
                ))
            })
            .collect()
    }

    fn diff_rows(
        &mut self,
        key: SessionKey,
        path: &str,
        range: Range<usize>,
        wrap: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        let Some(tab) = self.tab(key, path, cx) else {
            return Vec::new();
        };
        let selection = tab.diff_selection.clone();
        let Some(ParsedDiff { lines, digits, .. }) = tab.diff.value.as_ref() else {
            return Vec::new();
        };
        range
            .filter_map(|ix| {
                let line = lines.get(ix)?;
                let (bg, color) = match line.kind {
                    LineKind::Add => (Some(tint(t.ok, 0.14)), t.text),
                    LineKind::Delete => (Some(tint(t.error, 0.14)), t.text),
                    LineKind::Hunk => (Some(tint(t.info, 0.12)), t.secondary),
                    LineKind::Header | LineKind::Meta => (None, t.muted),
                    LineKind::Context => (None, t.text),
                };
                Some(Self::line_row(
                    ix,
                    &[(line.old, *digits), (line.new, *digits)],
                    &line.text,
                    bg,
                    color,
                    selection.clone(),
                    wrap,
                    cx,
                ))
            })
            .collect()
    }
}

/// The index of the longest line, so that the list measures the right row.
fn longest_line(lines: &[String]) -> usize {
    lines
        .iter()
        .enumerate()
        .max_by_key(|(_, l)| l.chars().count())
        .map_or(0, |(ix, _)| ix)
}
