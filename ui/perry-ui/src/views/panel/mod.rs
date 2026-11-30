//! The right panel. The tab model is in `model::panel`. The panel has one render entry for each
//! tab kind, each in its own file:
//!
//! - `files.rs`: `PanelTab::Files` (WI-038)
//! - `file.rs`: `PanelTab::File(path)` (WI-038)
//! - `delegate.rs`: `PanelTab::Delegate(session)` (WI-036). It shows a read-only session pane.
//! - `terminal.rs`: `PanelTab::Terminal(id)` (WI-041)
//! - `chat.rs`: `PanelTab::Chat(session)` (WI-051). A side chat with a prompt box. It also has
//!   the "Side chat" action.
//! - `children.rs`: the helpers that open a child in a tab (the list is in the details popover).
//!
//! The entries show a placeholder text now. This file is the frame (WI-042): the tab bar, the
//! "+" menu, the resize handle and the sheets. It calls `render_tab` for the active tab. The
//! item of a tab kind fills in its own file and does not edit the others.
//!
//! `PerryApp` owns the `PanelModel` and the `PanelUi` (width, drag and menu state). The width
//! and the open flag are local settings (`model::panel::PanelWidthSetting` and
//! `PanelOpenSetting`). The layout of the panel depends on the window width
//! (`model::panel::PanelLayout`): docked column, overlay sheet or full-screen sheet.

mod chat;
mod children;
mod delegate;
mod file;
mod files;
mod tab_menu;
mod terminal;
#[cfg(test)]
mod tests;

use crate::host::local_settings;
use crate::model::panel::{
    PanelLayout, PanelOpenSetting, PanelTab, PanelWidthSetting, clamp_width,
};
use crate::model::snapshot::session_title;
use crate::theme::theme;
use crate::views::router::MainView;
use crate::views::shell::PerryApp;
use crate::widgets::icon;
use files::{FilesEvent, FilesPanel};
use gpui::{
    AnyElement, App, AppContext as _, Context, CursorStyle, Entity, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, SharedString, Window, div, prelude::*, px,
};
use perry_client_core::SessionKey;

/// The height of the tab bar. It equals the height of the title bar, so the two bottom borders
/// are on one line.
const TAB_BAR_HEIGHT: f32 = crate::views::shell::TOP_BAR_HEIGHT;
/// The height of one tab.
const TAB_HEIGHT: f32 = 24.;
/// The widest tab.
const TAB_MAX_WIDTH: f32 = 144.;
/// The width of the drag handle on the left edge.
const HANDLE_WIDTH: f32 = 4.;

/// A drag of the resize handle.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    start_x: f32,
    start_width: f32,
}

/// The state of the panel frame that is not part of the tab model.
#[derive(Debug)]
pub(crate) struct PanelUi {
    /// The width that the user chose. The layout clamps it to the window.
    pub(crate) width: f32,
    drag: Option<Drag>,
    menu_open: bool,
    /// The state of the Files and File tabs (WI-038). It is made when a tab needs it.
    files: Option<Entity<FilesPanel>>,
    /// The terminal tabs (WI-041).
    pub(crate) terminals: terminal::Terminals,
    /// The panes of the delegate tabs (WI-036).
    pub(crate) delegates: delegate::DelegatePanes,
    /// The panes of the side chat tabs (WI-051).
    pub(crate) chats: delegate::DelegatePanes,
    /// A "Side chat" call runs.
    pub(crate) side_chat_pending: bool,
    /// The last children call failed (the text of the error). The details popover shows it.
    pub(crate) children_error: Option<String>,
}

impl PanelUi {
    pub(crate) fn from_settings(cx: &App) -> Self {
        Self {
            width: local_settings(cx).get::<PanelWidthSetting>(),
            drag: None,
            menu_open: false,
            files: None,
            terminals: terminal::Terminals::default(),
            delegates: delegate::DelegatePanes::default(),
            chats: delegate::DelegatePanes::default(),
            side_chat_pending: false,
            children_error: None,
        }
    }

    pub(crate) fn close_menu(&mut self) {
        self.menu_open = false;
    }
}

/// A centered muted text. The tab kinds use it until their items fill in the content.
fn placeholder(text: &str, cx: &mut Context<PerryApp>) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .text_center()
        .text_size(px(12.))
        .text_color(theme(cx).muted)
        .child(text.to_owned())
        .into_any_element()
}

/// Render the content of one tab. This is the one place that maps a tab kind to its view.
pub(crate) fn render_tab(
    tab: &PanelTab,
    key: SessionKey,
    files: &Entity<FilesPanel>,
    app: &PerryApp,
    cx: &mut Context<PerryApp>,
) -> AnyElement {
    match tab {
        PanelTab::Files => files.update(cx, |files, cx| files.render_files(key, cx)),
        PanelTab::File(path) => files.update(cx, |files, cx| files.render_file(key, path, cx)),
        PanelTab::Delegate(session) => delegate::render(*session, app, cx),
        PanelTab::Terminal(id) => terminal::render(id, cx),
        PanelTab::Chat(session) => chat::render(*session, app, cx),
    }
}

impl PerryApp {
    /// The state of the Files and File tabs. The first call makes it. A `file:` tab that the
    /// Files tab asks for opens in the tab model of the session.
    fn files_panel(&mut self, cx: &mut Context<Self>) -> Entity<FilesPanel> {
        if let Some(files) = &self.panel_ui.files {
            return files.clone();
        }
        let model = self.model.clone();
        let files = cx.new(|cx| FilesPanel::new(model, cx));
        cx.observe(&files, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&files, |this, _, event: &FilesEvent, cx| match event {
            FilesEvent::OpenFile { key, path } => {
                this.panel_mut()
                    .open_tab(*key, PanelTab::File(path.clone()));
                this.panel_ui.menu_open = false;
                cx.notify();
            }
        })
        .detach();
        self.panel_ui.files = Some(files.clone());
        files
    }

    /// Drop the Files state of a `file:` tab that the user closed.
    fn forget_file_state(&mut self, key: SessionKey, tab: &PanelTab, cx: &mut Context<Self>) {
        if let (PanelTab::File(path), Some(files)) = (tab, &self.panel_ui.files) {
            files.update(cx, |files, cx| files.forget_file(key, path, cx));
        }
    }

    /// The session whose tabs the panel shows. The panel exists only for a session view.
    pub fn panel_session(&self, cx: &App) -> Option<SessionKey> {
        match self.main_view(cx) {
            Some(MainView::Session(key)) => Some(key),
            _ => None,
        }
    }

    /// The panel is open and a session view shows it.
    pub fn panel_visible(&self, cx: &App) -> bool {
        self.panel().is_open() && self.panel_session(cx).is_some()
    }

    /// Open or close the panel, and store the flag in the local settings.
    pub fn set_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.panel_mut().set_open(open);
        self.panel_ui.menu_open = false;
        self.panel_ui.drag = None;
        if !open {
            self.panel_ui.terminals.hide();
        }
        local_settings(cx).set::<PanelOpenSetting>(&open);
        cx.notify();
    }

    /// Close the panel without a change of the stored flag. A phone-width window uses this when
    /// a session opens: the full-screen sheet must not hide the transcript.
    pub fn close_panel_sheet(&mut self, cx: &mut Context<Self>) {
        if !self.panel().is_open() {
            return;
        }
        self.panel_mut().set_open(false);
        self.panel_ui.menu_open = false;
        self.panel_ui.drag = None;
        self.panel_ui.terminals.hide();
        cx.notify();
    }

    /// Show or hide the panel (`mod+alt+b`). It does nothing outside a session view.
    pub fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        if self.panel_session(cx).is_none() {
            return;
        }
        let open = !self.panel().is_open();
        self.set_panel_open(open, cx);
    }

    /// The width of the docked panel in a window of this width.
    pub fn panel_width(&self, window_width: f32) -> f32 {
        clamp_width(self.panel_ui.width, window_width)
    }

    /// Start a drag of the resize handle at this x position.
    pub fn begin_panel_resize(&mut self, x: f32, window_width: f32) {
        self.panel_ui.drag = Some(Drag {
            start_x: x,
            start_width: self.panel_width(window_width),
        });
    }

    /// Move the handle to this x position. The panel is on the right, so a move to the left
    /// makes it wider. The width stays between the limits.
    pub fn resize_panel_to(&mut self, x: f32, window_width: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.panel_ui.drag else {
            return;
        };
        self.panel_ui.width = clamp_width(drag.start_width + (drag.start_x - x), window_width);
        cx.notify();
    }

    /// End the drag and store the width. It is safe to call it when no drag runs.
    pub fn end_panel_resize(&mut self, cx: &mut Context<Self>) {
        if self.panel_ui.drag.take().is_some() {
            local_settings(cx).set::<PanelWidthSetting>(&self.panel_ui.width);
            cx.notify();
        }
    }

    pub fn is_resizing_panel(&self) -> bool {
        self.panel_ui.drag.is_some()
    }

    fn open_panel_tab(&mut self, tab: PanelTab, cx: &mut Context<Self>) {
        if let Some(key) = self.panel_session(cx) {
            self.panel_mut().open_tab(key, tab);
        }
        self.panel_ui.menu_open = false;
        cx.notify();
    }

    /// Ask the server for the children of a session. The list can miss a child that started
    /// while the client was offline. The store puts the answer into the snapshot.
    pub(crate) fn refresh_children(&mut self, session: SessionKey, cx: &mut Context<Self>) {
        self.panel_ui.children_error = None;
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = store.load_children(session, false).await;
            let _ = this.update(cx, |this, cx| {
                // The menu keeps the children that the client knows. The tab shows the error.
                // The user can open another session while the call runs.
                if this.panel_session(cx) == Some(session) {
                    this.panel_ui.children_error = result.err().map(|e| e.to_string());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The label of a tab.
    fn tab_label(&self, tab: &PanelTab, cx: &App) -> SharedString {
        match tab {
            PanelTab::Files => "Files".into(),
            PanelTab::File(path) => path.rsplit('/').next().unwrap_or(path).to_owned().into(),
            PanelTab::Delegate(key) => self
                .model
                .read(cx)
                .snapshot
                .any_session(*key)
                .map(session_title)
                .unwrap_or_else(|| "Delegate".to_owned())
                .into(),
            PanelTab::Terminal(id) => self.panel_ui.terminals.label(id),
            PanelTab::Chat(key) => self
                .model
                .read(cx)
                .snapshot
                .any_session(*key)
                .map(|s| match s.title.as_deref().map(str::trim) {
                    Some(t) if !t.is_empty() => t.to_owned(),
                    _ => "Side chat".to_owned(),
                })
                .unwrap_or_else(|| "Side chat".to_owned())
                .into(),
        }
    }

    /// Close the "+" menu (`Escape`). Returns `true` if it was open.
    pub(crate) fn close_plus_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panel_ui.menu_open {
            return false;
        }
        self.panel_ui.menu_open = false;
        cx.notify();
        true
    }

    fn render_tab_bar(
        &self,
        key: SessionKey,
        touchish: bool,
        full_screen: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let tabs = self.panel().session(key).cloned().unwrap_or_default();
        let mut row = div()
            .id("panel-tabs")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .overflow_x_scroll();
        for (i, tab) in tabs.tabs.iter().enumerate() {
            let active = tabs.active.as_ref() == Some(tab);
            let kind_icon = match tab {
                PanelTab::Files => "folder",
                PanelTab::File(_) => "file",
                PanelTab::Delegate(_) => "bot",
                PanelTab::Terminal(_) => "terminal",
                PanelTab::Chat(_) => "messages-square",
            };
            let group: SharedString = format!("panel-tab-{i}").into();
            let (open_tab, close_tab) = (tab.clone(), tab.clone());
            // A phone has no hover: the active tab always shows its close button.
            let show_close = touchish && active;
            let menu_tab = tab.clone();
            let app = cx.entity();
            let tab_div = div()
                .debug_selector(move || format!("panel-tab-{i}"))
                .id(("panel-tab", i))
                .group(group.clone())
                .flex_none()
                .max_w(px(TAB_MAX_WIDTH))
                .h(px(TAB_HEIGHT))
                .px_1p5()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(if active { t.text } else { t.secondary })
                .when(active, |d| d.bg(t.active))
                .hover(|d| d.bg(t.hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(key) = this.panel_session(cx) {
                        this.panel_mut().activate(key, &open_tab);
                    }
                    this.panel_ui.menu_open = false;
                    cx.notify();
                }))
                .child(
                    // The kind icon and the close "x" share one 16 px slot. The "x" lies
                    // over the icon and shows on hover. A hover must not change `display`
                    // (see the note in `sidebar/mailbox.rs`), so both stay in the layout.
                    div()
                        .id(("panel-tab-slot", i))
                        .relative()
                        .size(px(16.))
                        .flex_none()
                        .child(
                            div()
                                .group_hover(group.clone(), |s| s.invisible())
                                .when(show_close, |d| d.invisible())
                                .child(icon(kind_icon, t.secondary)),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("panel-tab-close-{i}"))
                                .id(("panel-tab-close", i))
                                .absolute()
                                .top_0()
                                .left_0()
                                .size(px(16.))
                                .when(!show_close, |d| d.invisible())
                                .group_hover(group, |s| s.visible())
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|d| d.bg(t.border))
                                .child(icon("x", t.secondary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_tab_request(close_tab.clone(), cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(self.tab_label(tab, cx)),
                );
            row = row.child(crate::widgets::context_menu::open_on(
                tab_div,
                move |position, _, cx| {
                    let menu_tab = menu_tab.clone();
                    app.update(cx, |this, cx| this.open_tab_menu(menu_tab, position, cx));
                },
            ));
        }
        let icon_button = |id: &'static str, name: &'static str| {
            div()
                .debug_selector(move || id.to_owned())
                .id(id)
                .flex_none()
                .size(px(crate::views::shell::TOP_BAR_BUTTON))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .text_color(t.secondary)
                .hover(|d| d.bg(t.hover))
                .child(icon(name, t.secondary))
        };
        div()
            .debug_selector(|| "panel-tab-bar".to_owned())
            .flex_none()
            .h(px(TAB_BAR_HEIGHT))
            .pl_2()
            .pr_4()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(t.border)
            // A full-screen panel (a phone) has a Back button in the top left. It does the
            // same as the back step of the host: it goes to the thread view (WI-085).
            .when(full_screen, |d| {
                d.child(
                    icon_button("panel-back", "arrow-left")
                        .on_click(cx.listener(|this, _, window, cx| this.nav_up(window, cx))),
                )
            })
            .child(row)
            .child(
                icon_button("panel-add", "plus").on_click(cx.listener(|this, _, _, cx| {
                    this.panel_ui.menu_open = !this.panel_ui.menu_open;
                    if this.panel_ui.menu_open
                        && let Some(key) = this.panel_session(cx)
                    {
                        this.refresh_terminals(key, cx);
                        this.refresh_children(key, cx);
                        this.refresh_runners(key, cx);
                    }
                    cx.notify();
                })),
            )
            .child(
                icon_button("panel-close", "x")
                    .on_click(cx.listener(|this, _, _, cx| this.set_panel_open(false, cx))),
            )
            .into_any_element()
    }

    /// The "+" menu: Files, Terminal, the terminals to reopen, Side chat and Terminal on each
    /// online runner.
    fn render_plus_menu(&self, key: SessionKey, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let item = |id: (&'static str, usize), name: &'static str, label: SharedString| {
            div()
                .id(id)
                .h(px(28.))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(12.))
                .hover(|d| d.bg(t.hover))
                .child(div().flex_none().child(icon(name, t.secondary)))
                // A long title gets an ellipsis inside the menu width.
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                )
        };
        let mut menu = div()
            .debug_selector(|| "panel-menu".to_owned())
            .id("panel-menu")
            .absolute()
            .top(px(TAB_BAR_HEIGHT - 4.))
            .right(px(8.))
            .w(px(200.))
            .max_h(px(320.))
            .overflow_y_scroll()
            .p_1()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(t.border)
            .bg(t.card)
            .shadow_lg()
            .occlude()
            .child(
                item(("panel-menu-item", 0), "folder", "Files".into()).on_click(
                    cx.listener(|this, _, _, cx| this.open_panel_tab(PanelTab::Files, cx)),
                ),
            );
        if self.can_edit_terminal(key, cx) {
            menu = menu.child(
                item(("panel-menu-item", 1), "terminal", "Terminal".into())
                    .debug_selector(|| "panel-menu-item-terminal".to_owned())
                    .on_click(cx.listener(|this, _, window, cx| this.new_terminal(window, cx))),
            );
        }
        let open = self
            .panel()
            .session(key)
            .map(|s| s.tabs.clone())
            .unwrap_or_default();
        for (i, term) in self
            .panel_ui
            .terminals
            .reopenable(key, &open)
            .into_iter()
            .enumerate()
        {
            let label: SharedString =
                terminal::display_title(&term.title, term.executor_name.as_deref()).into();
            menu = menu.child(
                item(("panel-menu-terminal", i), "terminal", label).on_click(cx.listener(
                    move |this, _, window, cx| this.reopen_terminal(term.clone(), window, cx),
                )),
            );
        }
        if self.can_start_side_chat(key, cx) {
            menu = menu.child(
                item(
                    ("panel-menu-item", 2),
                    "messages-square",
                    "Side chat".into(),
                )
                .debug_selector(|| "panel-menu-side-chat".to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panel_ui.menu_open = false;
                    this.start_side_chat(key, cx);
                })),
            );
        }
        // The runners come last. The list loads after the menu opens, and a new entry must not
        // move the entries above it.
        if self.can_edit_terminal(key, cx) {
            for (i, runner) in self.online_runners(key, cx).into_iter().enumerate() {
                let label: SharedString = format!("Terminal on {}", runner.name).into();
                let os =
                    crate::model::runners::os_icon(crate::model::runners::executor_os(&runner));
                menu = menu.child(
                    item(("panel-menu-runner", i), os, label)
                        .debug_selector(move || format!("panel-menu-runner-{i}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.new_terminal_on(runner.clone(), window, cx)
                        })),
                );
            }
        }
        div()
            .absolute()
            .size_full()
            .child(
                div()
                    .id("panel-menu-away")
                    .absolute()
                    .size_full()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panel_ui.menu_open = false;
                        cx.notify();
                    })),
            )
            .child(menu)
            .into_any_element()
    }

    /// The actions of an empty panel as large buttons in the middle (Files, Terminal, Side chat).
    fn render_empty_panel(&self, key: SessionKey, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let button = |id: &'static str, name: &'static str, label: &'static str| {
            div()
                .debug_selector(move || id.to_owned())
                .id(id)
                .w(px(160.))
                .h(px(64.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .rounded_lg()
                .border_1()
                .border_color(t.border)
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(t.text)
                .hover(|d| d.bg(t.hover))
                .child(icon(name, t.secondary))
                .child(label)
        };
        let mut col =
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .child(button("panel-empty-files", "folder", "Files").on_click(
                    cx.listener(|this, _, _, cx| this.open_panel_tab(PanelTab::Files, cx)),
                ));
        if self.can_edit_terminal(key, cx) {
            col = col.child(
                button("panel-empty-terminal", "terminal", "Terminal")
                    .on_click(cx.listener(|this, _, window, cx| this.new_terminal(window, cx))),
            );
        }
        if self.can_start_side_chat(key, cx) {
            col = col.child(
                button("panel-empty-side-chat", "messages-square", "Side chat")
                    .on_click(cx.listener(move |this, _, _, cx| this.start_side_chat(key, cx))),
            );
        }
        col.into_any_element()
    }

    /// The panel column for a window of this width, or `None` when the panel is hidden. The
    /// shell puts it next to the main column (docked) or over it (sheets).
    pub(super) fn render_panel(
        &mut self,
        window_width: f32,
        layout: PanelLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(key) = self.panel_session(cx).filter(|_| self.panel().is_open()) else {
            terminal::forget_keyboards(self, cx);
            return None;
        };
        let t = theme(cx).clone();
        let width = match layout {
            PanelLayout::Docked => px(self.panel_width(window_width)),
            PanelLayout::Overlay => px(self.panel_width(window_width).min(window_width)),
            PanelLayout::FullScreen => px(window_width),
        };
        let active = self.panel().session(key).and_then(|s| s.active.clone());
        let files = self.files_panel(cx);
        match &active {
            Some(PanelTab::Delegate(delegate)) => self.ensure_delegate_pane(*delegate, window, cx),
            Some(PanelTab::Chat(chat)) => self.ensure_chat_pane(*chat, window, cx),
            _ => {}
        }
        let content = match &active {
            Some(PanelTab::Terminal(id)) => div()
                .id("panel-content")
                .flex_1()
                .min_h_0()
                .child(terminal::render_tab_view(self, id, window_width, cx)),
            Some(tab) => div()
                .id("panel-content")
                .flex_1()
                .min_h_0()
                .child(render_tab(tab, key, &files, self, cx)),
            None => div()
                .id("panel-content")
                .flex_1()
                .min_h_0()
                .child(self.render_empty_panel(key, cx)),
        };
        let active_terminal = match &active {
            Some(PanelTab::Terminal(id)) => Some(id.as_str()),
            _ => None,
        };
        terminal::after_render(self, active_terminal, cx);
        let overlay = terminal::render_overlay(self, cx);
        Some(
            div()
                .debug_selector(|| "right-panel".to_owned())
                .id("right-panel")
                .relative()
                .flex_none()
                .w(width)
                .h_full()
                .flex()
                .flex_col()
                .bg(t.bg)
                .border_l_1()
                .border_color(t.border)
                .when(layout == PanelLayout::Overlay, |d| d.shadow_lg())
                .occlude()
                .child(self.render_tab_bar(
                    key,
                    window.last_input_was_touch()
                        || window_width < crate::views::shell::NARROW_WIDTH,
                    layout == PanelLayout::FullScreen,
                    cx,
                ))
                .child(content)
                .when(layout != PanelLayout::FullScreen, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "panel-handle".to_owned())
                            .id("panel-handle")
                            .absolute()
                            .top_0()
                            .left(px(-HANDLE_WIDTH / 2.))
                            .w(px(HANDLE_WIDTH))
                            .h_full()
                            .cursor(CursorStyle::ResizeLeftRight)
                            .hover(|d| d.bg(t.primary))
                            .when(self.is_resizing_panel(), |d| d.bg(t.primary))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                    this.begin_panel_resize(f32::from(e.position.x), window_width);
                                    cx.notify();
                                }),
                            ),
                    )
                })
                .when(self.panel_ui.menu_open, |d| {
                    d.child(self.render_plus_menu(key, cx))
                })
                .children(overlay)
                .into_any_element(),
        )
    }

    /// Handle a mouse move of the window for a running drag.
    pub(super) fn on_panel_drag(
        &mut self,
        event: &MouseMoveEvent,
        window_width: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.is_resizing_panel() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // The release was lost, for example outside the window.
            self.end_panel_resize(cx);
        } else {
            self.resize_panel_to(f32::from(event.position.x), window_width, cx);
        }
    }
}

#[cfg(test)]
impl PerryApp {
    pub(crate) fn panel_menu_open_for_test(&self) -> bool {
        self.panel_ui.menu_open
    }

    pub(crate) fn panel_open_tab_for_test(&mut self, tab: PanelTab, cx: &mut Context<Self>) {
        self.open_panel_tab(tab, cx);
    }
}
