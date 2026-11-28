//! The session view: header, message list, prompt box and extension UI dialogs.

use crate::model::dialog::{self, DialogKind, UiDialog};
use crate::model::markdown::{self, SpanStyle};
use crate::model::prompt;
use crate::model::selection::{copy_text, selection_survives};
use crate::model::snapshot::{session_title, status_label};
use crate::model::transcript::{MarkdownCache, Row, ToolState, Transcript, diff};
use crate::theme::{CODE_FONT, theme};
use crate::views::modal::modal_with_footer;
use crate::views::store_model::{ModelEvent, StoreModel};
use crate::widgets::input::focus_input;
use crate::widgets::{Kind, SelectableText, SelectionModel, Submitted, TextInput, button};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, FollowMode,
    FontWeight, HighlightStyle, IntoElement, ListAlignment, ListState, Render, SharedString,
    Subscription, UnderlineStyle, Window, actions, div, list, prelude::*, px, rgba,
};
use perry_client_core::session::SyncStatus;
use perry_client_core::{ClientStore, SessionKey, SessionView};
use perry_protocol::{PromptBehavior, SessionStatus};
use std::collections::HashSet;
use std::ops::Range;

actions!(perry_session, [CopySelection]);

/// What the pane asks of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneEvent {
    Rename(SessionKey),
    SetModel(SessionKey),
}

impl EventEmitter<PaneEvent> for SessionPane {}

struct ActiveDialog {
    dialog: UiDialog,
    input: Option<Entity<TextInput>>,
    error: Option<String>,
    answering: bool,
}

pub struct SessionPane {
    key: SessionKey,
    store: ClientStore,
    model: Entity<StoreModel>,
    transcript: Transcript,
    md_cache: MarkdownCache,
    list_state: ListState,
    selection: Entity<SelectionModel>,
    input: Entity<TextInput>,
    focus: FocusHandle,
    behavior: PromptBehavior,
    sending: bool,
    error: Option<String>,
    expanded: HashSet<String>,
    ui: Option<ActiveDialog>,
    _subscriptions: Vec<Subscription>,
}

impl Drop for SessionPane {
    fn drop(&mut self) {
        // Stop the live updates of the session when the view goes away.
        self.store.close_session(self.key);
    }
}

impl SessionPane {
    pub fn new(
        key: SessionKey,
        model: Entity<StoreModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let list_state = ListState::new(0, ListAlignment::Top, px(600.));
        list_state.set_follow_mode(FollowMode::Tail);
        let input = cx.new(|cx| {
            TextInput::multiline(
                "Message the agent. Enter sends. Shift+Enter adds a line.",
                3,
                cx,
            )
        });
        let selection = cx.new(|_| SelectionModel::default());
        let mut subs = vec![
            cx.subscribe_in(&input, window, |this, _, event: &Submitted, window, cx| {
                this.send(event.0.clone(), window, cx);
            }),
            cx.subscribe_in(
                &model,
                window,
                move |this, _, event: &ModelEvent, window, cx| match event {
                    ModelEvent::Session(k) if *k == this.key => this.refresh(cx),
                    ModelEvent::UiRequests(k) if *k == this.key => this.sync_dialog(window, cx),
                    ModelEvent::Lists => cx.notify(),
                    _ => {}
                },
            ),
        ];
        subs.push(cx.observe(&selection, |_, _, cx| cx.notify()));
        let mut pane = Self {
            key,
            store: model.read(cx).store.clone(),
            model: model.clone(),
            transcript: Transcript::default(),
            md_cache: MarkdownCache::default(),
            list_state,
            selection,
            input,
            focus: cx.focus_handle(),
            behavior: PromptBehavior::Prompt,
            sending: false,
            error: None,
            expanded: HashSet::new(),
            ui: None,
            _subscriptions: subs,
        };
        // Open the session: the view shows the cached entries and the actor syncs it.
        let store = model.read(cx).store.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = store.open_session(key).await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Cannot open the session: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
        pane.refresh(cx);
        pane.sync_dialog(window, cx);
        focus_input(&pane.input, window, cx);
        pane
    }

    /// The rows that the list shows now.
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    #[cfg(test)]
    pub(crate) fn selection_model(&self) -> Entity<SelectionModel> {
        self.selection.clone()
    }

    #[cfg(test)]
    pub(crate) fn copy_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(&CopySelection, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn focus_for_test(&self, window: &Window, cx: &App) -> (bool, bool) {
        (
            self.focus.is_focused(window),
            self.input.read(cx).focus_handle.is_focused(window),
        )
    }

    pub fn key(&self) -> SessionKey {
        self.key
    }

    fn view(&self, cx: &App) -> Option<SessionView> {
        self.model.read(cx).store.session_view(self.key)
    }

    fn running(&self, cx: &App) -> bool {
        self.model
            .read(cx)
            .snapshot
            .session(self.key)
            .is_some_and(|s| matches!(s.status, SessionStatus::Running | SessionStatus::WaitingUi))
            || self.view(cx).is_some_and(|v| v.running)
    }

    /// Build the rows again and tell the list what changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else {
            return;
        };
        let new = Transcript::build_with(&view, &mut self.md_cache);
        let d = diff(&self.transcript.rows, &new.rows);
        if !d.is_empty() {
            self.list_state
                .splice(d.start..d.start + d.removed, d.inserted);
        }
        // Block numbers can move when the markdown of a streamed message changes. Keep the
        // selection only if the text under it is the same, or only grew at the end.
        let sel = self.selection.read(cx).selection;
        if let Some(sel) = sel
            && !selection_survives(&self.transcript.blocks, &new.blocks, &sel)
        {
            self.selection.update(cx, |m, _| {
                m.selection = None;
                m.dragging = false;
            });
        }
        self.transcript = new;
        cx.notify();
    }

    fn sync_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let requests = self.model.read(cx).store.ui_requests(self.key);
        let current = dialog::current(&requests);
        match (&self.ui, current) {
            (Some(a), Some(d)) if a.dialog.id == d.id => {}
            (_, Some(d)) => {
                let input = match &d.kind {
                    DialogKind::Input { placeholder } => {
                        Some(cx.new(|cx| TextInput::single_line(placeholder, cx)))
                    }
                    DialogKind::Editor { prefill } => {
                        let input = cx.new(|cx| TextInput::multiline("", 8, cx));
                        let prefill = prefill.clone();
                        input.update(cx, |i, cx| i.set_text(&prefill, window, cx));
                        Some(input)
                    }
                    _ => None,
                };
                if let Some(i) = &input {
                    focus_input(i, window, cx);
                }
                self.ui = Some(ActiveDialog {
                    dialog: d,
                    input,
                    error: None,
                    answering: false,
                });
            }
            (_, None) => self.ui = None,
        }
        cx.notify();
    }

    fn send(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending || !prompt::can_send(&text) {
            return;
        }
        self.sending = true;
        self.error = None;
        let behavior = prompt::normalize(self.behavior, self.running(cx));
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn_in(window, async move |this, cx| {
            let result = store.send_prompt(key, &text, behavior, vec![]).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.sending = false;
                match result {
                    Ok(()) => {
                        let input = this.input.clone();
                        // Keep a new draft that the user typed while the request ran.
                        if input.read(cx).text() == text {
                            input.update(cx, |i, cx| i.set_text("", window, cx));
                        }
                        // Follow the new messages after the user sends.
                        this.list_state.set_follow_mode(FollowMode::Tail);
                    }
                    // Keep the text. The user decides about a second try.
                    Err(e) => this.error = Some(prompt::send_failure(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn abort(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            if let Err(e) = store.abort_session(key).await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Abort failed: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn archive(&mut self, archived: bool, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            if let Err(e) = store.archive_session(key, archived).await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Cannot change the archive state: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn answer(&mut self, response: perry_protocol::rest::UiResponse, cx: &mut Context<Self>) {
        let Some(active) = self.ui.as_mut() else {
            return;
        };
        if active.answering {
            return;
        }
        active.answering = true;
        active.error = None;
        let id = active.dialog.id.clone();
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.answer_ui_request(key, &id, response).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(a) = this.ui.as_mut()
                    && a.dialog.id == id
                {
                    a.answering = false;
                    // On success the store removes the request. The event closes the dialog.
                    if let Err(e) = result {
                        a.error = Some(format!("The answer was not sent: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn copy_selection(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.selection.read(cx).selection
            && !sel.is_empty()
        {
            let text = copy_text(&sel, &self.transcript.blocks);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    // ---- rendering ----

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = &self.model.read(cx).snapshot;
        let session = snap.session(self.key);
        let title = session.map_or_else(|| "Session".to_owned(), session_title);
        let context = snap
            .locate(self.key)
            .map(|(w, p)| {
                let server = snap.server(self.key.server).map_or("", |s| s.name.as_str());
                format!("{server} / {} / {}", w.name, p.name)
            })
            .unwrap_or_default();
        let (mode, archived, status, model, usage) = match session {
            Some(s) => (
                match &s.worktree {
                    Some(w) => format!("worktree {} (from {})", w.branch, w.base_branch),
                    None => "main checkout".to_owned(),
                },
                s.archived_at.is_some(),
                Some(s.status),
                s.model.clone(),
                format!(
                    "${:.4} · {} in · {} out",
                    s.cost_usd, s.tokens_in, s.tokens_out
                ),
            ),
            None => (String::new(), false, None, None, String::new()),
        };
        let sync = self.view(cx).map(|v| v.sync);
        let sync_text = match sync {
            Some(SyncStatus::Cached) => "Offline copy",
            Some(SyncStatus::Syncing) => "Syncing…",
            Some(SyncStatus::Live) => "Live",
            Some(SyncStatus::NeedsSync) => "Needs sync",
            None => "",
        };
        let server_status = snap
            .server(self.key.server)
            .map(|s| status_label(&s.status))
            .unwrap_or_default();
        let key = self.key;
        div()
            .flex_none()
            .px_4()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .border_b_1()
            .border_color(t.border)
            .bg(t.raised)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(title),
                    )
                    .child(
                        button("rename", "Rename", Kind::Plain, cx).on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(PaneEvent::Rename(key))),
                        ),
                    )
                    .child(button("model", "Model…", Kind::Plain, cx).on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(PaneEvent::SetModel(key))),
                    ))
                    .child(
                        button(
                            "archive",
                            if archived { "Restore" } else { "Archive" },
                            Kind::Plain,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.archive(!archived, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_3()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(context)
                    .child(mode)
                    .child(format!("model: {}", model.as_deref().unwrap_or("default")))
                    .child(usage)
                    .child(format!(
                        "status: {}",
                        status.map_or("unknown", |s| match s {
                            SessionStatus::Idle => "idle",
                            SessionStatus::Running => "running",
                            SessionStatus::WaitingUi => "waiting for you",
                            SessionStatus::Error => "error",
                            SessionStatus::Stopped => "stopped",
                        })
                    ))
                    .child(sync_text)
                    .child(server_status),
            )
            .into_any_element()
    }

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

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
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
                            .child(div().text_color(t.muted).child(if open {
                                "▾"
                            } else {
                                "▸"
                            })),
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

    fn render_ui_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.ui.as_ref()?;
        let t = theme(cx).clone();
        let d = &active.dialog;
        let title = if d.title.is_empty() {
            "The agent asks".to_owned()
        } else {
            d.title.clone()
        };
        let mut body = div().flex().flex_col().gap_3();
        let mut actions = div().flex().flex_row().gap_2().justify_end();
        let busy = active.answering;
        match &d.kind {
            DialogKind::Confirm { message } => {
                body = body.child(div().child(message.clone()));
                actions = actions
                    .child(button("ui-no", "No", Kind::Plain, cx).on_click(
                        cx.listener(|this, _, _, cx| this.answer(dialog::confirmed(false), cx)),
                    ))
                    .child(button("ui-yes", "Yes", Kind::Primary, cx).on_click(
                        cx.listener(|this, _, _, cx| this.answer(dialog::confirmed(true), cx)),
                    ));
            }
            DialogKind::Select { options } => {
                for (i, option) in options.iter().enumerate() {
                    let value = option.clone();
                    body = body.child(
                        button(("ui-opt", i), option.clone(), Kind::Plain, cx).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.answer(dialog::value(value.clone()), cx)
                            }),
                        ),
                    );
                }
            }
            DialogKind::Input { .. } | DialogKind::Editor { .. } => {
                if let Some(input) = &active.input {
                    body = body.child(input.clone());
                    let input = input.clone();
                    actions = actions.child(button("ui-send", "Send", Kind::Primary, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            let text = input.read(cx).text().to_owned();
                            this.answer(dialog::value(text), cx)
                        }),
                    ));
                }
            }
        }
        actions = actions.child(
            button("ui-cancel", "Cancel", Kind::Danger, cx)
                .on_click(cx.listener(|this, _, _, cx| this.answer(dialog::cancelled(), cx))),
        );
        if let Some(e) = &active.error {
            body = body.child(
                div()
                    .text_color(t.error)
                    .text_size(px(12.))
                    .child(e.clone()),
            );
        }
        if busy {
            body = body.child(
                div()
                    .text_color(t.muted)
                    .text_size(px(12.))
                    .child("Sending…"),
            );
        }
        Some(modal_with_footer(&title, body, actions, cx))
    }
}

impl Render for SessionPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let running = self.running(cx);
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
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_header(cx))
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_1()
                        .bg(t.raised)
                        .text_color(t.error)
                        .text_size(px(12.))
                        .child(e),
                )
            })
            .child(
                // The transcript takes the focus on a mouse down, so the copy key reaches
                // this action. The prompt input is outside this element and keeps its own
                // focus and its own copy binding.
                div()
                    .key_context("SessionPane")
                    .track_focus(&self.focus)
                    .on_action(cx.listener(Self::copy_selection))
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .child(
                        list(
                            self.list_state.clone(),
                            cx.processor(|this: &mut Self, ix, _window, cx| {
                                this.render_row(ix, cx)
                            }),
                        )
                        .size_full(),
                    ),
            )
            .child(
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
                                            button("abort", "Abort", Kind::Danger, cx).on_click(
                                                cx.listener(|this, _, _, cx| this.abort(cx)),
                                            ),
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
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                let text = this.input.read(cx).text().to_owned();
                                                this.send(text, window, cx);
                                            }),
                                        ),
                                    ),
                            ),
                    ),
            )
            .children(self.render_ui_dialog(cx))
    }
}
