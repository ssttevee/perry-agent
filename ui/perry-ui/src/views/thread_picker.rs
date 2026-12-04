//! The "Link thread" popover (WI-075, design-v5 section 8): a search field and the threads of
//! the workspace. The prompt box and the draft both use it. The picker does not change any
//! state. It emits [`ThreadPickerEvent::Picked`] and the owner adds the link.
//!
//! Since WI-148 the list has the own workspace first and then one group for each linked
//! workspace (design v9 section 10.4). Headings show only when a linked group has a match. The
//! keys move over the thread rows of all groups.

use crate::host;
use crate::model::links::{ThreadGroup, ThreadOption, thread_groups};
use crate::model::pick_list;
use crate::theme::theme;
use crate::views::settings::common::spawn_op;
use crate::views::store_model::StoreModel;
use crate::widgets::TextInput;
use crate::widgets::input::{Changed, Nav, NavKey, focus_input};
use gpui::{
    Context, Entity, EventEmitter, IntoElement, MouseButton, Render, Subscription, Window, div,
    prelude::*, px,
};
use perry_client_core::ServerId;
use perry_protocol::workspace_links::LinkedWorkspace;
use perry_protocol::{SessionId, SessionStatus, WorkspaceId};

/// What the picker tells its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadPickerEvent {
    /// The user picked a thread. `workspace` is set for a thread of a linked workspace.
    Picked(SessionId, Option<LinkedWorkspace>),
    /// The user pressed Escape in the search field.
    Closed,
}

impl EventEmitter<ThreadPickerEvent> for ThreadPicker {}

pub struct ThreadPicker {
    model: Entity<StoreModel>,
    scope: Option<(ServerId, WorkspaceId)>,
    /// The session that the prompt belongs to. It is not in the list.
    exclude: Option<SessionId>,
    /// The threads that the prompt has linked already. They are not in the list.
    skip: Vec<SessionId>,
    filter: Entity<TextInput>,
    selected: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl ThreadPicker {
    pub fn new(model: Entity<StoreModel>, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| TextInput::single_line("Search threads", cx).clearable());
        filter.update(cx, |f, cx| f.set_capture(true, cx));
        let subs = vec![
            cx.subscribe(&filter, |this, _, _: &Changed, cx| {
                this.selected = None;
                cx.notify();
            }),
            cx.subscribe(&filter, |this, _, event: &Nav, cx| this.on_nav(event.0, cx)),
            cx.observe(&model, |_, _, cx| cx.notify()),
        ];
        Self {
            model,
            scope: None,
            exclude: None,
            skip: Vec::new(),
            filter,
            selected: None,
            _subscriptions: subs,
        }
    }

    /// Set what the list shows. Call it before the popover opens, and when the links change.
    pub fn set_scope(
        &mut self,
        scope: Option<(ServerId, WorkspaceId)>,
        exclude: Option<SessionId>,
        skip: Vec<SessionId>,
        cx: &mut Context<Self>,
    ) {
        if self.scope == scope && self.exclude == exclude && self.skip == skip {
            return;
        }
        self.scope = scope;
        self.exclude = exclude;
        self.skip = skip;
        self.selected = None;
        cx.notify();
    }

    /// Clear the search field and focus it. Call it when the popover opens.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| f.clear(window, cx));
        self.selected = None;
        focus_input(&self.filter, window, cx);
        // Load the linked workspaces. The store tells the picker when the groups change. A
        // failure keeps the groups that the picker has (an old server has none).
        if let Some((server, workspace)) = self.scope {
            let store = self.model.read(cx).store.clone();
            spawn_op(
                window,
                cx,
                async move { store.refresh_linked_workspaces(server, workspace).await },
                |_, _, _, _| {},
            );
        }
        cx.notify();
    }

    fn groups(&self, cx: &gpui::App) -> Vec<ThreadGroup> {
        let Some((server, workspace)) = self.scope else {
            return Vec::new();
        };
        let model = self.model.read(cx);
        thread_groups(
            &model.snapshot,
            &model.store.linked_groups(server, workspace),
            server,
            workspace,
            self.exclude,
            &self.skip,
            self.filter.read(cx).text(),
            host::now_ms(cx) as i64,
        )
    }

    /// The thread rows of all groups, in the order of the screen.
    fn options(&self, cx: &gpui::App) -> Vec<ThreadOption> {
        self.groups(cx)
            .into_iter()
            .flat_map(|g| g.options)
            .collect()
    }

    fn on_nav(&mut self, key: NavKey, cx: &mut Context<Self>) {
        let options = self.options(cx);
        match key {
            NavKey::Up => self.selected = pick_list::step(self.selected, -1, options.len()),
            NavKey::Down => self.selected = pick_list::step(self.selected, 1, options.len()),
            NavKey::Escape => cx.emit(ThreadPickerEvent::Closed),
            NavKey::Enter | NavKey::Tab => {
                let row = pick_list::clamp(self.selected, options.len()).unwrap_or(0);
                if let Some(o) = options.get(row) {
                    cx.emit(ThreadPickerEvent::Picked(o.id, o.workspace.clone()));
                }
            }
            NavKey::AltEnter | NavKey::ShiftEnter => {}
        }
        cx.notify();
    }
}

impl Render for ThreadPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let groups = self.groups(cx);
        let headings = groups.iter().any(|g| g.workspace.is_some());
        // One flat list of rows. The first row of a group has the heading.
        let mut rows: Vec<(Option<String>, ThreadOption)> = Vec::new();
        for g in groups {
            for (n, o) in g.options.into_iter().enumerate() {
                rows.push(((headings && n == 0).then(|| g.name.clone()), o));
            }
        }
        let selected = pick_list::clamp(self.selected, rows.len());
        let mut list = div()
            .id("thread-list")
            .max_h(px(240.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if rows.is_empty() {
            list = list.child(div().text_size(px(12.)).text_color(t.muted).child(
                if self.scope.is_none() {
                    "There is no workspace for the links."
                } else {
                    "No thread matches."
                },
            ));
        }
        for (i, (heading, o)) in rows.into_iter().enumerate() {
            if let Some(name) = heading {
                list = list.child(
                    div()
                        .id(("thread-group", i))
                        .debug_selector({
                            let name = name.clone();
                            move || format!("thread-group-{name}")
                        })
                        .px_2()
                        .pt_1()
                        .text_size(px(11.))
                        .text_color(t.muted)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(name),
                );
            }
            let dot = match o.status {
                SessionStatus::Running | SessionStatus::WaitingUi => t.warn,
                SessionStatus::Error => t.error,
                SessionStatus::Idle => t.ok,
                SessionStatus::Stopped => t.muted,
            };
            let id = o.id;
            let workspace = o.workspace.clone();
            let selector = format!("thread-row-{id}");
            list = list.child(
                div()
                    .id(("thread-row", i))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .px_2()
                    .rounded_lg()
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(o.archived, |d| d.opacity(0.6))
                    .when(selected == Some(i), |d| d.bg(t.active))
                    .hover(|d| d.bg(t.hover))
                    .child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.text)
                            .child(o.title.clone()),
                    )
                    .children(o.project.clone().map(|p| {
                        div()
                            .flex_none()
                            .max_w(px(110.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.muted)
                            .child(p)
                    }))
                    .child(div().flex_none().text_color(t.muted).child(if o.archived {
                        format!("archived · {}", o.age)
                    } else {
                        o.age.clone()
                    }))
                    // A mouse down, so that a change of the focus cannot close the popover
                    // before the pick.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(ThreadPickerEvent::Picked(id, workspace.clone()))
                        }),
                    ),
            );
        }
        div()
            .debug_selector(|| "thread-picker".to_owned())
            .w_full()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.filter.clone())
            .child(list)
    }
}

#[cfg(test)]
impl ThreadPicker {
    pub(crate) fn test_set_filter(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| f.set_text(text, window, cx));
    }
}
