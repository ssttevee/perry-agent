//! The transcript of the session view: the rows of the list, markdown and selectable text.
//!
//! Sizes and behavior follow design v2 section 6.1: one centered column (736 px), user bubbles,
//! assistant markdown, hover rows with copy and time, the work log, thinking rows and code
//! blocks with a header.

use super::parity_view::CustomMessage;
use super::{PaneEvent, SessionPane};
use crate::host::utc_offset_minutes;
use crate::model::find::Target;
use crate::model::markdown::{self, SpanStyle};
use crate::model::runners::RunOn;
use crate::model::senders::without_files_block;
use crate::model::stats::tokens_label;
use crate::model::transcript::{
    DelegateLink, DelegateState, DiffKind, DiffLine, Row, ToolRow, ToolState, WorkItem, WorkKind,
    clock_label,
};
use crate::theme::{CODE_FONT, theme};
use crate::widgets::{SelectableText, chevron, icon};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, ElementId, FontWeight, HighlightStyle,
    IntoElement, SharedString, Stateful, UnderlineStyle, div, prelude::*, px, relative,
};
use perry_client_core::SessionKey;
use std::ops::Range;
use std::time::Duration;

/// The width of the transcript column and of the prompt box.
pub const COLUMN_WIDTH: f32 = 736.;
/// A user message taller than this is clipped.
const USER_CLIP: f32 = 176.;
/// A tool output is at most this tall. A longer output scrolls.
const OUTPUT_MAX: f32 = 320.;
/// The space between a user bubble and the action row under it, in pixels.
pub(crate) const USER_ACTIONS_GAP: f32 = 6.;
/// How long the copy button shows its check mark.
const COPIED_FOR: Duration = Duration::from_millis(1500);

/// A user message that is probably taller than [`USER_CLIP`]. The row cannot measure the text
/// before it draws it, so it estimates the wrapped lines. It assumes a narrow line of 50
/// characters, so a narrow window still gets the "Show full message" control. A text that fits
/// can get the control too. That does no harm.
pub(super) fn is_long(text: &str) -> bool {
    const CHARS_PER_LINE: usize = 50;
    const MAX_LINES: usize = 8;
    text.lines()
        .map(|l| l.chars().count().max(1).div_ceil(CHARS_PER_LINE))
        .sum::<usize>()
        > MAX_LINES
}

/// The centered column of the transcript and the prompt box.
pub fn column() -> Div {
    div().w_full().max_w(px(COLUMN_WIDTH)).mx_auto()
}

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
                        background_color: Some(t.inline_code_bg.into()),
                        ..Default::default()
                    }
                }
                SpanStyle::Bold => HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
                SpanStyle::Italic => HighlightStyle {
                    font_style: Some(gpui::FontStyle::Italic),
                    ..Default::default()
                },
                SpanStyle::Link(_) => HighlightStyle {
                    color: Some(t.primary.into()),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(t.primary.into()),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            };
            highlights.push((span.range.clone(), style));
        }
        let highlights: Vec<_> = gpui::combine_highlights(
            highlights,
            super::find::highlights(&self.find, &Target::Block(block_ix), cx),
        )
        .collect();
        let links = spans
            .iter()
            .filter_map(|s| match &s.style {
                SpanStyle::Link(url) => Some((s.range.clone(), url.clone())),
                _ => None,
            })
            .collect();
        SelectableText::new(
            self.selection.clone(),
            block_ix,
            SharedString::from(text.to_owned()),
            highlights,
            fonts,
        )
        .with_links(links)
    }

    /// A small icon button that copies `text`. It shows a check mark for a moment afterward.
    pub(super) fn copy_button(
        &self,
        id: impl Into<SharedString>,
        text: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = theme(cx).clone();
        let id: SharedString = id.into();
        let done = self.copied.as_ref() == Some(&id);
        let key = id.clone();
        div()
            .debug_selector({
                let id = key.clone();
                move || id.to_string()
            })
            .id(ElementId::from(id))
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded_md()
            .cursor_pointer()
            .text_color(if done { t.ok } else { t.muted })
            .hover(|d| d.bg(t.hover))
            .child(
                icon(
                    if done { "check" } else { "copy" },
                    if done { t.ok } else { t.muted },
                )
                .size(px(14.)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.copied = Some(key.clone());
                let key = key.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(COPIED_FOR).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.copied.as_ref() == Some(&key) {
                            this.copied = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }))
    }

    pub(super) fn render_markdown(
        &mut self,
        blocks: &[markdown::Block],
        first_block: usize,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let mut col = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .text_size(px(14.))
            .line_height(relative(1.6));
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
                markdown::Block::Code { lang, text } => {
                    let copy = self.copy_button(format!("copy-code-{ix}"), text.clone(), cx);
                    div()
                        .w_full()
                        .rounded_lg()
                        .border_1()
                        .border_color(t.border)
                        .bg(t.code_bg)
                        .text_color(t.code_text)
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        // The header: the language and a copy button.
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .h(px(28.))
                                .pl_3()
                                .pr_1()
                                .border_b_1()
                                .border_color(t.border)
                                .font_family(CODE_FONT)
                                .text_size(px(11.))
                                .text_color(t.muted)
                                .child(code_header_label(lang.as_deref()))
                                .child(copy),
                        )
                        .child(
                            div()
                                .p_3()
                                .font_family(CODE_FONT)
                                .text_size(px(12.))
                                .line_height(relative(1.5))
                                .child(self.text_block(ix, text, &[], cx)),
                        )
                        .into_any_element()
                }
            });
        }
        if live {
            col = col.child(div().text_color(t.muted).text_size(px(11.)).child("…"));
        }
        col.into_any_element()
    }

    /// The row that shows when the pointer is over a message: a label, the time and a copy button.
    fn hover_row(
        &self,
        ix: usize,
        label: Option<&str>,
        time: Option<f64>,
        (copy_id, copy_text): (String, String),
        actions: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let group: SharedString = format!("row-{ix}").into();
        let pinned = self.active_row == Some(ix);
        let copy = self.copy_button(copy_id, copy_text, cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(22.))
            .text_size(px(11.))
            .text_color(t.muted)
            // A pinned row (a tap) stays visible. Else only hover shows it. `visible` and
            // `invisible` are safe to switch; a `display` change in `group_hover` is not.
            .when(!pinned, |d| {
                d.invisible().group_hover(group.clone(), |d| d.visible())
            })
            .children(label.map(|l| l.to_owned()))
            .children(time.map(|ms| clock_label(ms, utc_offset_minutes(cx, ms))))
            .child(copy)
            .children(actions)
            .into_any_element()
    }

    pub(super) fn toggle(&mut self, key: &str, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(key) {
            self.expanded.insert(key.to_owned());
        }
        // The row height changes. Tell the list to measure it again.
        self.list_state.splice(ix..ix + 1, 1);
        self.refresh_find(false, cx);
        cx.notify();
    }

    pub(super) fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let Some(row) = self.transcript.rows.get(ix).cloned() else {
            return div().into_any_element();
        };
        let first_block = self.transcript.block_start.get(ix).copied().unwrap_or(0);
        let group: SharedString = format!("row-{ix}").into();
        // A tap on a message pins its action row (a touch screen has no hover).
        let tappable = matches!(row, Row::User { .. } | Row::Assistant { .. });
        let tap = cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
            this.tap_row(ix, super::fork::click_moved(event), cx)
        });
        let outer = |inner: AnyElement| {
            div()
                .debug_selector(move || format!("row-{ix}"))
                .id(("row", ix))
                .when(tappable, |d| d.on_click(tap))
                .w_full()
                .px_4()
                .py_1()
                .child(column().child(inner))
                .into_any_element()
        };
        match row {
            Row::User {
                text,
                images,
                time,
                entry_id,
            } => {
                // The files of the prompt show as chips. The block that lists them in the text
                // that pi got does not show.
                let files = self.row_files.get(&ix).cloned().unwrap_or_default();
                let text = if files.is_empty() {
                    text
                } else {
                    without_files_block(&text).to_owned()
                };
                let long = is_long(&text);
                let key = format!("msg:{ix}");
                let open = self.expanded.contains(&key);
                let clipped = long && !open;
                let sender = self.row_senders.get(&ix).cloned();
                let hover = self.hover_row(
                    ix,
                    sender.as_deref(),
                    time,
                    (format!("copy-user-{ix}"), text.clone()),
                    entry_id
                        .as_deref()
                        .filter(|_| self.can_fork(cx))
                        .map(|id| self.fork_actions(ix, id, cx)),
                    cx,
                );
                let toggle_key = key.clone();
                let pictures = self.user_images(&images, ix, cx);
                let file_chips = user_file_chips(&files, ix, cx);
                let has_text = !text.trim().is_empty();
                outer(
                    div()
                        .group(group.clone())
                        .flex()
                        .flex_col()
                        .items_end()
                        .children(pictures)
                        .children(file_chips)
                        .when(has_text, |d| {
                            d.child(
                                div()
                                    .max_w(relative(0.8))
                                    .rounded(px(16.))
                                    .bg(t.user_bg)
                                    .p(px(12.))
                                    .text_size(px(14.))
                                    .line_height(relative(1.5))
                                    .when(clipped, |d| d.max_h(px(USER_CLIP)).overflow_hidden())
                                    .child(self.text_block(first_block, &text, &[], cx)),
                            )
                        })
                        .when(long, |d| {
                            d.child(
                                div()
                                    .id(("show-full", ix))
                                    .mt_1()
                                    .text_size(px(11.))
                                    .text_color(t.primary)
                                    .cursor_pointer()
                                    .child(if open {
                                        "Show less"
                                    } else {
                                        "Show full message"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle(&toggle_key, ix, cx)
                                    })),
                            )
                        })
                        .child(div().mt(px(USER_ACTIONS_GAP)).child(hover))
                        .into_any_element(),
                )
            }
            Row::Assistant { blocks, live, time } => {
                let copy_text = blocks
                    .iter()
                    .map(|b| b.plain())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let hover = self.hover_row(
                    ix,
                    None,
                    time,
                    (format!("copy-reply-{ix}"), copy_text),
                    None,
                    cx,
                );
                outer(
                    div()
                        .group(group.clone())
                        .flex()
                        .flex_col()
                        .child(self.render_markdown(&blocks, first_block, live, cx))
                        .when(!live, |d| d.child(hover))
                        .into_any_element(),
                )
            }
            Row::Work {
                id,
                kind,
                label,
                running,
                items,
            } => {
                let open = self.expanded.contains(&id);
                let toggle_id = id.clone();
                let header = div()
                    .debug_selector({
                        let id = id.clone();
                        move || format!("work:{id}")
                    })
                    .id(SharedString::from(format!("work:{id}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .hover(|d| d.text_color(t.text))
                    .when(kind == WorkKind::Fold, |d| {
                        d.pb_1().border_b_1().border_color(t.border)
                    })
                    .child(chevron(open, t.muted))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(if running {
                                format!("{label}…")
                            } else {
                                label
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, ix, cx)));
                let mut body = div().flex().flex_col().gap_1().pl_3().pt_1();
                if open {
                    for item in &items {
                        body = body.child(self.render_work_item(item, ix, cx));
                    }
                }
                outer(
                    div()
                        .flex()
                        .flex_col()
                        .child(header)
                        .when(open, |d| d.child(body))
                        .into_any_element(),
                )
            }
            Row::Note { text } => outer(
                div()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(text)
                    .into_any_element(),
            ),
            Row::Custom {
                id,
                custom_type,
                blocks,
                details,
            } => outer(self.render_custom_message(
                &CustomMessage {
                    ix,
                    id: &id,
                    custom_type: &custom_type,
                    blocks: &blocks,
                    details: details.as_ref(),
                    first_block,
                },
                cx,
            )),
            Row::Compaction {
                id,
                summary,
                tokens_before,
            } => {
                let title = if tokens_before > 0 {
                    format!(
                        "Context compacted ({} tokens before)",
                        tokens_label(tokens_before)
                    )
                } else {
                    "Context compacted".to_owned()
                };
                outer(self.render_summary_row(ix, &id, title, summary, cx))
            }
            Row::BranchSummary { id, summary } => outer(self.render_summary_row(
                ix,
                &id,
                "Summary of the branch that you left".to_owned(),
                summary,
                cx,
            )),
            Row::Compacting { reason } => outer(self.render_compacting_row(&reason, cx)),
            Row::Retry {
                attempt,
                max_attempts,
                error,
            } => outer(self.render_retry_row(attempt, max_attempts, &error, cx)),
            Row::LiveBash { output } => outer(self.render_live_bash_row(&output, cx)),
            Row::ExtensionError {
                extension, text, ..
            } => outer(self.render_extension_error_row(&extension, &text, cx)),
            Row::Error { text, count } => outer(
                div()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(t.error)
                    .text_size(px(12.))
                    .text_color(t.error)
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(text))
                    .when(count > 1, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("×{count}")),
                        )
                    })
                    .into_any_element(),
            ),
            Row::Bash {
                command,
                output,
                exit_code,
            } => outer(
                div()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.code_bg)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .font_family(CODE_FONT)
                    .text_size(px(12.))
                    .child(format!("$ {command}"))
                    .when(!output.is_empty(), |d| {
                        d.child(div().text_color(t.muted).child(output))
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
            ),
        }
    }

    /// One entry of an open work log. This is the one place that maps an item to its renderer.
    fn render_work_item(
        &mut self,
        item: &WorkItem,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match item {
            WorkItem::Thinking { id, text } => self.render_thinking(id, text, ix, cx),
            WorkItem::Tool(tool) => self.render_tool(tool, ix, cx),
        }
    }

    /// The renderer of a tool row, chosen by the tool name. A `delegate` call shows the title
    /// of the delegate, its status and an "Open" button. All other tools use the generic row.
    fn render_tool(&mut self, tool: &ToolRow, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        match (tool.name.as_str(), &tool.delegate, &tool.run_on) {
            ("delegate", Some(link), _) => self.render_delegate_row(tool, link, ix, cx),
            ("run_on", _, Some(run)) => self.render_run_on_row(tool, run, ix, cx),
            _ => self.render_generic_tool(tool, ix, cx),
        }
    }

    /// The OS of a runner for the icon: the runner of the workspace with this name, else the
    /// OS of a selector such as `os=macos`. The list loads once, when a `run_on` row first
    /// shows and the store has no list for the workspace.
    fn run_on_icon(&mut self, run: &RunOn, cx: &mut Context<Self>) -> &'static str {
        let workspace = self
            .model
            .read(cx)
            .snapshot
            .locate(self.key)
            .map(|(w, _)| w.id);
        let store = self.model.read(cx).store.clone();
        let known = workspace
            .map(|w| store.workspace_executors(self.key.server, w))
            .unwrap_or_default();
        if known.is_empty()
            && !self.runners_requested
            && let Some(w) = workspace
        {
            self.runners_requested = true;
            let server = self.key.server;
            cx.spawn(async move |_, _| {
                let _ = store.load_workspace_executors(server, w).await;
            })
            .detach();
        }
        let os = known
            .iter()
            .find(|e| e.name == run.runner())
            .map(|e| crate::model::runners::executor_os(e).to_owned())
            .or_else(|| run.selector_os().map(str::to_owned))
            .unwrap_or_default();
        crate::model::runners::os_icon(&os)
    }

    /// A `run_on` row: the OS icon and the runner, the command, the status, the duration and a
    /// chevron. A click shows the arguments and the output (the normal tool body).
    fn render_run_on_row(
        &mut self,
        tool: &ToolRow,
        run: &RunOn,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.expanded.contains(&tool.id);
        let toggle_id = tool.id.clone();
        let os_icon = self.run_on_icon(run, cx);
        let exit = run.result.as_ref().and_then(|r| r.exit_code);
        let (dot, state_text) = match (tool.state, exit) {
            (ToolState::Pending | ToolState::Running, _) => (t.warn, "running".to_owned()),
            (_, Some(0)) => (t.ok, "exit 0".to_owned()),
            (_, Some(code)) => (t.error, format!("exit {code}")),
            (ToolState::Failed, None) => (t.error, "failed".to_owned()),
            (ToolState::Done, None) => (t.ok, "done".to_owned()),
        };
        let duration = run.result.as_ref().and_then(|r| r.duration.clone());
        let mut meta: Vec<String> = Vec::new();
        if let Some(timeout) = run.timeout_s {
            meta.push(format!("timeout {timeout} s"));
        }
        if run.sync_back {
            meta.push("sync back".to_owned());
        }
        if !run.include.is_empty() {
            meta.push(format!("include {}", run.include.join(", ")));
        }
        if !run.exclude.is_empty() {
            meta.push(format!("exclude {}", run.exclude.join(", ")));
        }
        let sid = |prefix: &str| SharedString::from(format!("{prefix}:{}", tool.id));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .debug_selector({
                        let id = tool.id.clone();
                        move || format!("run-on-row:{id}")
                    })
                    .id(sid("run-on-row"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(icon(os_icon, t.muted))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(160.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.text)
                            .child(run.runner().to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(CODE_FONT)
                            .child(run.command.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(div().size(px(8.)).rounded_full().bg(dot))
                            .child(state_text),
                    )
                    .children(duration.map(|d| div().flex_none().child(d)))
                    .child(chevron(open, t.muted))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, ix, cx))),
            )
            .when(open && !meta.is_empty(), |d| {
                d.child(
                    div()
                        .pl_6()
                        .text_size(px(11.))
                        .text_color(t.muted)
                        .child(meta.join(" · ")),
                )
            })
            .when(open, |d| {
                let id = tool.id.clone();
                d.child(
                    div()
                        .debug_selector(move || format!("run-on-body:{id}"))
                        .child(self.render_tool_body(tool, cx)),
                )
            })
            .into_any_element()
    }

    /// A `delegate` row: the bot icon, the title, the status dot and "Open". A click on the
    /// row shows the result text. "Open" shows the delegate in a panel tab. Without a session ID
    /// (no update yet) the button is dimmed and does nothing.
    fn render_delegate_row(
        &mut self,
        tool: &ToolRow,
        link: &DelegateLink,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.expanded.contains(&tool.id);
        let toggle_id = tool.id.clone();
        let (dot, state_text) = match link.state {
            DelegateState::Running => (t.warn, "running"),
            DelegateState::Done => (t.ok, "done"),
            DelegateState::Failed => (t.error, "failed"),
            DelegateState::Aborted => (t.muted, "aborted"),
        };
        let target = link
            .session_id
            .as_deref()
            .and_then(|id| id.parse().ok())
            .map(|id| SessionKey::new(self.key.server, id));
        let sid = |prefix: &str| SharedString::from(format!("{prefix}:{}", tool.id));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .debug_selector({
                        let id = tool.id.clone();
                        move || format!("delegate-row:{id}")
                    })
                    .id(sid("delegate-row"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(icon("bot", t.muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.text)
                            .child(link.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(div().size(px(8.)).rounded_full().bg(dot))
                            .child(state_text),
                    )
                    .child(
                        div()
                            .debug_selector({
                                let id = tool.id.clone();
                                move || format!("delegate-open:{id}")
                            })
                            .id(sid("delegate-open"))
                            .flex_none()
                            .px_2()
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .border_1()
                            .border_color(t.border)
                            .when(target.is_some(), |d| {
                                d.cursor_pointer()
                                    .text_color(t.secondary)
                                    .hover(|d| d.bg(t.hover))
                            })
                            .when(target.is_none(), |d| d.opacity(0.5))
                            .child("Open")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(key) = target {
                                    cx.emit(PaneEvent::OpenDelegate(key));
                                }
                            })),
                    )
                    .child(chevron(open, t.muted))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, ix, cx))),
            )
            .when(open, |d| d.child(self.render_tool_body(tool, cx)))
            .into_any_element()
    }

    fn render_thinking(
        &mut self,
        id: &str,
        text: &str,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.expanded.contains(id);
        let toggle_id = id.to_owned();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id(SharedString::from(format!("think-row:{id}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(icon("brain", t.muted))
                    .child("Thinking")
                    .child(chevron(open, t.muted))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, ix, cx))),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .p_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(t.border)
                        .text_size(px(12.))
                        .italic()
                        .text_color(t.muted)
                        .child(gpui::StyledText::new(text.to_owned()).with_highlights(
                            super::find::highlights(
                                &self.find,
                                &Target::Thinking(id.to_owned()),
                                cx,
                            ),
                        )),
                )
            })
            .into_any_element()
    }

    fn render_generic_tool(
        &mut self,
        tool: &ToolRow,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.expanded.contains(&tool.id);
        let toggle_id = tool.id.clone();
        let color = match tool.state {
            ToolState::Pending => t.muted,
            ToolState::Running => t.warn,
            ToolState::Done => t.muted,
            ToolState::Failed => t.error,
        };
        let label = if tool.summary.is_empty() {
            tool.name.clone()
        } else {
            tool.summary.clone()
        };
        let sid = |prefix: &str| SharedString::from(format!("{prefix}:{}", tool.id));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .debug_selector({
                        let id = tool.id.clone();
                        move || format!("tool:{id}")
                    })
                    .id(sid("tool"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(icon(tool_icon(&tool.name), color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(CODE_FONT)
                            .child(label),
                    )
                    .child(chevron(open, t.muted))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_id, ix, cx))),
            )
            .when(open, |d| d.child(self.render_tool_body(tool, cx)))
            .into_any_element()
    }

    /// The arguments, the diff of an `edit` and the output of an open tool row.
    fn render_tool_body(&self, tool: &ToolRow, cx: &App) -> AnyElement {
        let t = theme(cx);
        let mono = |text: String, target: Target| {
            let marks = super::find::highlights(&self.find, &target, cx);
            div()
                .font_family(CODE_FONT)
                .text_size(px(11.))
                .text_color(t.muted)
                .child(gpui::StyledText::new(text).with_highlights(marks))
        };
        let panel = |id: SharedString| {
            div()
                .id(id)
                .max_h(px(OUTPUT_MAX))
                .overflow_y_scroll()
                .p_2()
                .rounded_lg()
                .border_1()
                .border_color(t.border)
                .bg(t.code_bg)
                .text_color(t.code_text)
        };
        let mut body = div().flex().flex_col().gap_1().pl_6();
        if !tool.args.is_empty() && tool.args != "{}" && tool.diff.is_none() {
            body = body.child(
                panel(format!("args:{}", tool.id).into())
                    .child(mono(tool.args.clone(), Target::ToolArgs(tool.id.clone()))),
            );
        }
        if let Some(diff) = &tool.diff {
            let mut lines = div()
                .flex()
                .flex_col()
                .font_family(CODE_FONT)
                .text_size(px(11.));
            for (n, DiffLine { kind, text }) in diff.iter().enumerate() {
                let marks =
                    super::find::highlights(&self.find, &Target::ToolDiff(tool.id.clone(), n), cx);
                let (fg, bg) = match kind {
                    DiffKind::Added => (t.ok, Some(t.ok)),
                    DiffKind::Removed => (t.error, Some(t.error)),
                    DiffKind::Context => (t.code_text, None),
                    DiffKind::Skip => (t.muted, None),
                };
                lines = lines.child(
                    div()
                        .text_color(fg)
                        .whitespace_nowrap()
                        .when_some(bg, |d, c| d.bg(gpui::Rgba { a: 0.12, ..c }))
                        .child(gpui::StyledText::new(text.clone()).with_highlights(marks)),
                );
            }
            body = body.child(panel(format!("diff:{}", tool.id).into()).child(lines));
        }
        if !tool.output.is_empty() && tool.diff.is_none() {
            body = body.child(panel(format!("out:{}", tool.id).into()).child(mono(
                tool.output.clone(),
                Target::ToolOutput(tool.id.clone()),
            )));
        }
        if tool.output.is_empty() && tool.diff.is_none() {
            body = body.child(div().text_size(px(11.)).text_color(t.muted).child(
                match tool.state {
                    ToolState::Running | ToolState::Pending => "No output yet.",
                    _ => "No output.",
                },
            ));
        }
        body.into_any_element()
    }
}

/// The chips of the files of a user message: an icon, the name and the size. They sit above the
/// bubble at the right, like the image previews.
fn user_file_chips(
    files: &[perry_protocol::rest::AttachmentInfo],
    ix: usize,
    cx: &App,
) -> Option<AnyElement> {
    if files.is_empty() {
        return None;
    }
    let t = theme(cx);
    let chips: Vec<AnyElement> = files
        .iter()
        .enumerate()
        .map(|(n, f)| {
            div()
                .debug_selector(move || format!("file-chip-{ix}-{n}"))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .max_w(px(260.))
                .h(px(26.))
                .px_2()
                .rounded_lg()
                .border_1()
                .border_color(t.border)
                .bg(t.card)
                .text_size(px(12.))
                .child(icon("file", t.muted).size(px(13.)))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(f.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(t.muted)
                        .child(crate::model::files::format_size(f.size)),
                )
                .into_any_element()
        })
        .collect();
    Some(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .mb_1()
            .children(chips)
            .into_any_element(),
    )
}

/// The icon of a tool row, by the pi tool name.
fn tool_icon(name: &str) -> &'static str {
    match name {
        "read" | "ls" | "find" => "file",
        "edit" | "write" => "file-diff",
        "bash" => "terminal",
        "grep" => "search",
        "delegate" => "bot",
        _ => "settings",
    }
}

/// The label in the header of a code block: the language, or "text" for a fence without one.
pub(crate) fn code_header_label(lang: Option<&str>) -> String {
    lang.filter(|l| !l.is_empty()).unwrap_or("text").to_owned()
}

#[cfg(test)]
mod code_header_tests {
    use super::code_header_label;

    #[test]
    fn the_header_has_the_language_or_text() {
        assert_eq!(code_header_label(Some("rust")), "rust");
        assert_eq!(code_header_label(None), "text");
        assert_eq!(code_header_label(Some("")), "text");
    }
}
