//! The prompt box of the session view and of the draft: a card with the text input, a footer
//! with controls, and a round send or stop button (design v2 section 6.2).

use super::SessionPane;
use super::transcript::column;
use crate::model::links::{chip_title, link_label};
use crate::model::prompt;
use crate::theme::theme;
use crate::views::store_model::StoreModel;
use crate::views::thread_picker::{ThreadPicker, ThreadPickerEvent};
use crate::widgets::input::focus_input;
use crate::widgets::{TextInput, icon, popover, tip};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, FocusHandle, IntoElement,
    SharedString, Stateful, Subscription, Window, div, prelude::*, px,
};
use perry_client_core::pi_parity::WidgetPlacement;
use perry_client_core::{QueuedPrompts, SessionKey};
use perry_protocol::{SessionId, SessionTrigger};

/// The width of the selector popovers.
const POPOVER_WIDTH: f32 = 380.;

/// The popovers of the prompt box of a session pane (WI-075). The model popover has its own
/// flag in the pane (`model_panel`).
pub(super) struct Popovers {
    /// The thread links popover is open.
    pub links_open: bool,
    pub links: Entity<ThreadPicker>,
    /// The popover and its fields share this handle. A loss of the focus closes the popover.
    pub focus: FocusHandle,
}

impl Popovers {
    pub fn new(
        model: &Entity<StoreModel>,
        window: &mut Window,
        cx: &mut Context<SessionPane>,
    ) -> (Self, Vec<Subscription>) {
        let links = cx.new(|cx| ThreadPicker::new(model.clone(), cx));
        let focus = cx.focus_handle();
        let subs = vec![
            cx.subscribe_in(&links, window, |this, _, event, window, cx| match event {
                ThreadPickerEvent::Picked(id, workspace) => {
                    this.add_link(*id, workspace.clone(), cx);
                    this.close_prompt_popovers(true, window, cx);
                }
                ThreadPickerEvent::Closed => {
                    this.close_prompt_popovers(true, window, cx);
                }
            }),
            cx.on_focus_out(&focus, window, |this, _, window, cx| {
                this.close_prompt_popovers(false, window, cx);
            }),
        ];
        (
            Self {
                links_open: false,
                links,
                focus,
            },
            subs,
        )
    }
}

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
        .debug_selector(|| "send".to_owned())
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

/// What a click on a chip does: open the thread `key` (of kind `SessionTrigger`).
pub(crate) type OpenLink<T> = fn(&mut T, SessionKey, SessionTrigger, &mut Context<T>);

/// One chip of a linked thread. `open` is set when a click can open the thread.
pub(crate) struct LinkChip {
    pub id: SessionId,
    /// "<workspace> / <title>" for a thread of another workspace, else the title.
    pub label: String,
    pub open: Option<(SessionKey, SessionTrigger)>,
}

/// The "Link thread" button of a prompt card. `active` shows that the popover is open.
pub(crate) fn link_button<T: 'static>(
    active: bool,
    cx: &mut Context<T>,
    on_click: fn(&mut T, &mut Window, &mut Context<T>),
) -> AnyElement {
    let t = theme(cx).clone();
    div()
        .id("link-thread")
        .debug_selector(|| "link-thread".to_owned())
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded_lg()
        .cursor_pointer()
        .hover(|d| d.bg(t.hover))
        .when(active, |d| d.bg(t.active))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(icon("link", t.muted).size(px(16.)))
        .tooltip(tip("Link a thread"))
        .into_any_element()
}

/// The chips of linked threads. Each has an "x" that calls `remove`.
pub(crate) fn link_chips<T: 'static>(
    items: Vec<LinkChip>,
    cx: &mut Context<T>,
    remove: fn(&mut T, SessionId, &mut Context<T>),
    open: Option<OpenLink<T>>,
) -> Option<AnyElement> {
    if items.is_empty() {
        return None;
    }
    let t = theme(cx).clone();
    let chips: Vec<AnyElement> = items
        .into_iter()
        .enumerate()
        .map(
            |(
                i,
                LinkChip {
                    id,
                    label: title,
                    open: target,
                },
            )| {
                let selector = format!("link-chip-{id}");
                let remove_selector = format!("link-remove-{id}");
                div()
                    .id(("link-chip", i))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(28.))
                    .pl_2()
                    .pr_1()
                    .max_w(px(260.))
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.card)
                    .text_size(px(12.))
                    .child(icon("link", t.muted).size(px(14.)))
                    .child({
                        let open_selector = format!("link-chip-open-{id}");
                        let text = div()
                            .id(("link-chip-text", i))
                            .debug_selector(move || open_selector)
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.text)
                            .child(title);
                        match (open, target) {
                            (Some(open), Some((key, kind))) => text
                                .cursor_pointer()
                                .tooltip(tip("Open the thread"))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| open(this, key, kind, cx)),
                                ),
                            _ => text,
                        }
                    })
                    .child(
                        div()
                            .id(("link-remove", i))
                            .debug_selector(move || remove_selector)
                            .flex_none()
                            .p_1()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|d| d.bg(t.hover))
                            .child(icon("x", t.muted).size(px(12.)))
                            .tooltip(tip("Remove the link"))
                            .on_click(cx.listener(move |this, _, _, cx| remove(this, id, cx))),
                    )
                    .into_any_element()
            },
        )
        .collect();
    Some(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .pb_2()
            .children(chips)
            .into_any_element(),
    )
}

/// The note that a viewer sees in place of the prompt box.
pub const VIEWER_NOTE: &str =
    "You have read-only access to this workspace. You cannot send prompts.";

impl SessionPane {
    /// `true` when a popover of the prompt box is open.
    pub(super) fn prompt_popover_open(&self) -> bool {
        self.model_panel || self.popovers.links_open
    }

    /// Close the model and link popovers. `refocus` gives the focus back to the prompt field
    /// (a pick or Escape). A close because of a loss of the focus must not take it back.
    pub(super) fn close_prompt_popovers(
        &mut self,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let was_open = self.prompt_popover_open();
        if !was_open {
            return false;
        }
        self.model_panel = false;
        self.popovers.links_open = false;
        if refocus {
            focus_input(&self.input, window, cx);
        }
        cx.notify();
        true
    }

    /// Show or hide the model popover.
    fn toggle_model_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = !self.model_panel;
        self.close_prompt_popovers(false, window, cx);
        if open {
            self.model_panel = true;
            self.picker.update(cx, |p, cx| {
                p.ensure_loaded(cx);
                p.focus_filter(window, cx);
            });
        }
        cx.notify();
    }

    /// Show or hide the thread link popover.
    fn toggle_links_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = !self.popovers.links_open;
        self.close_prompt_popovers(false, window, cx);
        if open {
            let workspace = self
                .model
                .read(cx)
                .snapshot
                .any_session(self.key)
                .map(|s| s.workspace_id)
                .map(|w| (self.key.server, w));
            let skip = self.link_ids(cx);
            let exclude = Some(self.key.id);
            self.popovers.links.update(cx, |p, cx| {
                p.set_scope(workspace, exclude, skip, cx);
                p.open(window, cx);
            });
            self.popovers.links_open = true;
        }
        cx.notify();
    }

    /// The threads that the next prompt links (the pending links of the store).
    pub(super) fn link_ids(&self, cx: &App) -> Vec<SessionId> {
        self.model.read(cx).store.pending_links(self.key)
    }

    fn add_link(
        &mut self,
        target: SessionId,
        workspace: Option<perry_protocol::workspace_links::LinkedWorkspace>,
        cx: &mut Context<Self>,
    ) {
        self.model
            .read(cx)
            .store
            .add_pending_link_in(self.key, target, workspace);
        cx.notify();
    }

    /// The "Link thread" button of the footer.
    fn link_button(&self, cx: &mut Context<Self>) -> AnyElement {
        link_button(
            self.popovers.links_open,
            cx,
            |this: &mut Self, window, cx| this.toggle_links_popover(window, cx),
        )
    }

    /// The chips of the pending links: label and the target that a click opens.
    pub(super) fn link_chip_items(&self, cx: &App) -> Vec<LinkChip> {
        let model = self.model.read(cx);
        let snap = &model.snapshot;
        let server = self.key.server;
        let linked = snap
            .any_session(self.key)
            .map(|s| model.store.linked_groups(server, s.workspace_id))
            .unwrap_or_default();
        model
            .store
            .pending_link_entries(self.key)
            .into_iter()
            .map(|l| {
                let title = chip_title(snap, &linked, server, l.id);
                let key = SessionKey::new(server, l.id);
                LinkChip {
                    id: l.id,
                    label: link_label(l.workspace.as_ref().map(|w| w.name.as_str()), &title),
                    // A click opens a thread of another workspace if the client can show it.
                    open: l
                        .workspace
                        .and(snap.any_session(key))
                        .map(|s| (key, s.trigger)),
                }
            })
            .collect()
    }

    /// The chips of the linked threads, above the card. Each has an "x".
    pub(super) fn links_slot(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items = self.link_chip_items(cx);
        link_chips(
            items,
            cx,
            |this: &mut Self, id, cx| {
                this.model.read(cx).store.remove_pending_link(this.key, id);
                cx.notify();
            },
            Some(|_: &mut Self, key, kind, cx: &mut Context<Self>| {
                cx.emit(super::PaneEvent::OpenThread(key, kind));
            }),
        )
    }

    /// `true` when the user is a viewer in the workspace of the session. When the client does
    /// not know the role yet, the prompt box stays and the server answers 403 if needed.
    pub(super) fn is_viewer(&self, cx: &App) -> bool {
        self.model
            .read(cx)
            .snapshot
            .locate(self.key)
            .is_some_and(|(ws, _)| ws.my_role == Some(perry_protocol::Role::Viewer))
    }

    /// The read-only note of a viewer.
    fn render_viewer_note(&self, cx: &App) -> AnyElement {
        let t = theme(cx);
        div()
            .debug_selector(|| "viewer-note".to_owned())
            .flex_none()
            .w_full()
            .px_4()
            .pb_3()
            .child(
                column()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.card)
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(VIEWER_NOTE),
            )
            .into_any_element()
    }

    /// The box under the transcript. `running` is `true` while the agent works.
    pub(super) fn render_prompt_box(
        &self,
        running: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.is_viewer(cx) {
            return self.render_viewer_note(cx);
        }
        let t = theme(cx).clone();
        let _ = window;
        let behavior = prompt::normalize(self.behavior, running);
        let empty =
            !(prompt::can_send(self.input.read(cx).text()) || !self.attach.items.is_empty());
        let mut controls: Vec<AnyElement> = vec![self.attach_button(cx), self.link_button(cx)];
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
                .on_click(cx.listener(|this, _, window, cx| this.toggle_model_popover(window, cx)))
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
                    .children(queued)
                    .children(self.render_widgets(WidgetPlacement::AboveEditor, cx))
                    .children(self.render_status_chips(cx))
                    .children(self.render_command_menu(cx))
                    // The chips of the linked threads and of the attached files, above the card.
                    .children(self.links_slot(cx))
                    .children(self.attachment_slot(cx))
                    .child(
                        // The popovers float over the top edge of the card. They do not
                        // change the height of the box.
                        div()
                            .relative()
                            .w_full()
                            .child(prompt_card(&self.input, controls, action, cx))
                            .when(self.model_panel, |d| {
                                d.child(popover::above(
                                    "model-popover",
                                    &self.popovers.focus,
                                    POPOVER_WIDTH,
                                    self.picker.clone(),
                                    &t,
                                ))
                            })
                            .when(self.popovers.links_open, |d| {
                                d.child(popover::above(
                                    "links-popover",
                                    &self.popovers.focus,
                                    POPOVER_WIDTH,
                                    self.popovers.links.clone(),
                                    &t,
                                ))
                            }),
                    )
                    .children(self.render_widgets(WidgetPlacement::BelowEditor, cx)),
            )
            .into_any_element()
    }
}
