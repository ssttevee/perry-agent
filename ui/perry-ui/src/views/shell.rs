//! The root view: sidebar (tree, merged views, servers), the session pane and the dialogs.

use crate::host::host;
use crate::model::panel::{PanelLayout, PanelModel, PanelOpenSetting};
use crate::model::snapshot::session_title;
use crate::theme::theme;
use crate::views::dialogs::{
    AddServerDialog, ConfirmDialog, DialogEvent, NewWorkspaceDialog, RenameDialog,
};
use crate::views::draft::{DraftEvent, DraftPane};
use crate::views::panel::PanelUi;
use crate::views::router::MainView;
use crate::views::session::{PaneEvent, SessionPane};
use crate::views::settings::{Section, SettingsEvent, SettingsPane, SettingsTarget};
use crate::views::sidebar;
use crate::views::store_model::{ModelEvent, StoreModel};
use crate::views::worktree_status::WorktreeStatusModel;
use crate::views::{
    CloseOverlay, CloseSettings, NewSession, OpenSettings, SettleSession, ShowTerminal,
    ToggleRightPanel,
};
use crate::widgets::{Kind, button, icon};
use gpui::{
    AnyElement, AnyView, AppContext as _, Context, Entity, EventEmitter, FocusHandle, FontWeight,
    IntoElement, MouseButton, MouseMoveEvent, Render, Subscription, Window, div, prelude::*, px,
};
use perry_client_core::{ServerId, SessionKey};
use perry_protocol::ProjectId;
use std::collections::HashSet;

/// Below this window width (in logical pixels) the sidebar is a panel that the user opens and
/// closes, not a fixed column. This applies to a phone and to a narrow desktop window.
pub const NARROW_WIDTH: f32 = 700.;
/// The width of the sidebar.
pub const SIDEBAR_WIDTH: f32 = 256.;
/// The height of the top bar.
pub const TOP_BAR_HEIGHT: f32 = 52.;
/// The size of a button in the top bar and in the tab bar of the panel.
pub const TOP_BAR_BUTTON: f32 = 28.;

/// The part of the window that the user can see, in window coordinates. On the web, a software
/// keyboard shrinks the visual viewport but the canvas keeps its height (see `gpui_web`
/// `viewport.rs`). The layout follows this area. It falls back to the whole window when the
/// platform reports an empty or an unrelated area.
pub fn visible_area(window: &Window) -> gpui::Bounds<gpui::Pixels> {
    clamp_visible(window.visual_viewport_bounds(), window.viewport_size())
}

/// Clamp the visible area to the window. An area that is empty gives the whole window.
pub fn clamp_visible(
    visible: gpui::Bounds<gpui::Pixels>,
    window: gpui::Size<gpui::Pixels>,
) -> gpui::Bounds<gpui::Pixels> {
    let whole = gpui::Bounds::new(gpui::point(px(0.), px(0.)), window);
    let area = visible.intersect(&whole);
    if f32::from(area.size.width) < 1. || f32::from(area.size.height) < 1. {
        whole
    } else {
        area
    }
}

/// `true` if a window of this width uses the narrow layout.
pub fn is_narrow(width: f32) -> bool {
    width < NARROW_WIDTH
}

struct ModalState {
    view: AnyView,
    _subscription: Subscription,
}

enum Notice {
    Info(String),
    Error(String),
}

pub struct PerryApp {
    pub(super) model: Entity<StoreModel>,
    pub(super) sidebar: sidebar::SidebarState,
    pub(super) selected: Option<SessionKey>,
    pane: Option<(Entity<SessionPane>, Subscription)>,
    settings: Option<(Entity<SettingsPane>, Subscription)>,
    pending_nav: Option<MainView>,
    /// The draft view is open. The inner value is the project that it starts with.
    draft: Option<Option<(ServerId, ProjectId)>>,
    draft_pane: Option<(Entity<DraftPane>, Subscription)>,
    /// The tabs of the right panel for each session.
    panel: PanelModel,
    pub(super) panel_ui: PanelUi,
    /// The ahead, behind and changed counts of the open worktree session (top bar).
    pub(crate) worktree_status: Entity<WorktreeStatusModel>,
    /// The view to show again when the settings close.
    back: Option<MainView>,
    /// The user wants to close the settings, and the confirm dialog for unsaved text is open.
    pending_close: bool,
    /// The width of the window at the last render. A drag of the panel uses it.
    viewport_width: f32,
    focus: FocusHandle,
    /// The open context menu (right-click or long press), if any.
    pub(super) context_menu: Option<crate::widgets::ContextMenu>,
    /// The open context menu is the More menu of the title bar (WI-083).
    pub(super) more_menu_open: bool,
    modal: Option<ModalState>,
    notice: Option<Notice>,
    pub(super) signing_in: HashSet<ServerId>,
    /// A fork call runs (WI-064). Only one runs at a time.
    pub(super) fork_pending: bool,
    /// The thread list is the view that shows (a full-screen view in the narrow layout, as the
    /// right panel is). It is `true` after a load. The wide layout ignores it.
    pub(super) sidebar_open: bool,
    /// The thread details popover (WI-073).
    pub(crate) details: crate::views::session::details::DetailsUi,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<()> for PerryApp {}

impl PerryApp {
    pub fn new(model: Entity<StoreModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe_in(
            &model,
            window,
            |this, _, event: &ModelEvent, _window, cx| {
                if matches!(event, ModelEvent::Lists) {
                    // Drop the session view when its server is gone.
                    if let Some(key) = this.selected
                        && this.model.read(cx).snapshot.server(key.server).is_none()
                    {
                        this.selected = None;
                        this.pane = None;
                    }
                    if let Some(Some((server, _))) = this.draft
                        && this.model.read(cx).snapshot.server(server).is_none()
                    {
                        this.clear_draft();
                    }
                    // A move that waits for the answer of the guard must not open a view of a
                    // server that is gone.
                    let snap = &this.model.read(cx).snapshot;
                    if this
                        .pending_nav
                        .and_then(|v| v.server())
                        .is_some_and(|s| snap.server(s).is_none())
                    {
                        this.pending_nav = None;
                    }
                    this.sync_sidebar(cx);
                    this.mark_open_seen(cx);
                    this.on_terminal_lists(cx);
                    this.prune_dead_panel_tabs(cx);
                    this.flush_all_panel_tabs(cx);
                }
                if let ModelEvent::Terminal(key) = event {
                    this.on_terminal_change(*key, cx);
                }
                if let ModelEvent::PanelTabs(key) = event {
                    this.on_panel_tabs_event(*key, cx);
                }
                cx.notify();
            },
        );
        // `System` follows the appearance of the window. The theme changes when the OS does.
        let appearance = window.observe_window_appearance(|window, cx| {
            let choice = crate::theme::choice(cx);
            if choice == crate::theme::ThemeChoice::System {
                crate::theme::apply(choice, window.appearance(), cx);
            }
        });
        let mut panel = PanelModel::with_settings(crate::views::local_settings(cx));
        panel.set_open(crate::views::local_settings(cx).get::<PanelOpenSetting>());
        // The model tells the app about each local change that waits for a write (WI-097).
        let (panel_tx, mut panel_rx) = futures::channel::mpsc::unbounded();
        panel.set_notifier(panel_tx);
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(key) = panel_rx.next().await {
                if this
                    .update(cx, |this, cx| this.flush_panel_tabs(key, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let panel_ui = PanelUi::from_settings(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let (sidebar_state, sidebar_subs) = sidebar::SidebarState::new(window, cx);
        let mut subscriptions = vec![sub, appearance];
        subscriptions.extend(sidebar_subs);
        let worktree_status = cx.new(|cx| WorktreeStatusModel::new(model.clone(), cx));
        subscriptions.push(cx.observe(&worktree_status, |_, _, cx| cx.notify()));
        let mut app = Self {
            model,
            sidebar: sidebar_state,
            selected: None,
            pane: None,
            settings: None,
            pending_nav: None,
            draft: None,
            draft_pane: None,
            panel,
            panel_ui,
            worktree_status,
            back: None,
            pending_close: false,
            viewport_width: 0.,
            focus,
            modal: None,
            notice: None,
            signing_in: HashSet::new(),
            fork_pending: false,
            context_menu: None,
            more_menu_open: false,
            sidebar_open: true,
            details: Default::default(),
            _subscriptions: subscriptions,
        };
        app.sync_sidebar(cx);
        app.listen_for_nav_pops(window, cx);
        app.listen_for_page_visibility(window, cx);
        app
    }

    /// Follow the visibility of the page: a hidden page does not count for the terminal size.
    fn listen_for_page_visibility(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use futures::StreamExt as _;
        self.panel_ui
            .terminals
            .set_page_visible(crate::host::page_visible(cx));
        let Some(mut changes) = crate::host::visibility_changes(cx) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            while let Some(visible) = changes.next().await {
                if this
                    .update(cx, |this, cx| this.on_page_visibility(visible, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Follow the back steps of the host (the browser history on the web, WI-085).
    fn listen_for_nav_pops(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use futures::StreamExt as _;
        let Some(mut pops) = crate::host::nav_pops(cx) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            while let Some(depth) = pops.next().await {
                if this
                    .update_in(cx, |this, window, cx| this.on_nav_pop(depth, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// How deep the narrow layout is: `0` the thread list, `1` a thread, a draft or Settings
    /// that the list opened, `2` the right panel or Settings that a thread opened. The wide
    /// layout is always `0`.
    pub(crate) fn nav_depth(&self) -> usize {
        if !is_narrow(self.viewport_width) || (self.sidebar_open && self.settings.is_none()) {
            return 0;
        }
        if self.settings.is_some() {
            return if self.back.is_some() { 2 } else { 1 };
        }
        if self.panel_sheet_visible() { 2 } else { 1 }
    }

    #[cfg(test)]
    pub(crate) fn panel_sheet_visible_for_test(&self) -> bool {
        self.panel_sheet_visible()
    }

    /// The right panel shows as a full-screen sheet.
    fn panel_sheet_visible(&self) -> bool {
        self.panel().is_open()
            && PanelLayout::for_window(self.viewport_width) == PanelLayout::FullScreen
    }

    /// Go one level up in the narrow layout. The top-left Back button and the back step of the
    /// host use it. It closes an overlay first.
    pub(crate) fn nav_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_overlay(window, cx) {
            return;
        }
        if self.panel_sheet_visible() {
            self.close_panel_sheet(cx);
            return;
        }
        self.show_list(window, cx);
    }

    /// Show the thread list (the narrow layout).
    pub(crate) fn show_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        self.focus_root(window, cx);
        cx.notify();
    }

    /// The host went back in its history to this depth. Go up until the app is as deep.
    fn on_nav_pop(&mut self, depth: usize, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            let before = self.nav_depth();
            if before <= depth {
                break;
            }
            self.nav_up(window, cx);
            if self.nav_depth() >= before {
                break;
            }
        }
        // A step that did not finish (a confirm dialog) leaves the host one level up. The
        // render sets the host to the real depth again.
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_worktree_label(&self, key: SessionKey, cx: &gpui::App) -> Option<String> {
        self.worktree_status.read(cx).label(key)
    }

    #[cfg(test)]
    pub(crate) fn test_model(&self) -> Entity<StoreModel> {
        self.model.clone()
    }

    #[cfg(test)]
    pub(crate) fn set_back_for_test(&mut self, view: Option<MainView>) {
        self.back = view;
    }

    #[cfg(test)]
    pub(crate) fn test_pending_nav(&self) -> Option<MainView> {
        self.pending_nav
    }

    #[cfg(test)]
    pub(crate) fn test_close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal = None;
        self.focus_root(window, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_modal_view(&self) -> Option<gpui::AnyView> {
        self.modal.as_ref().map(|m| m.view.clone())
    }

    #[cfg(test)]
    pub(crate) fn test_snapshot(&self, cx: &gpui::App) -> crate::model::snapshot::Snapshot {
        self.model.read(cx).snapshot.clone()
    }

    #[cfg(test)]
    /// The text of the notice bar and whether it is an error.
    pub(crate) fn test_notice(&self) -> Option<(String, bool)> {
        self.notice.as_ref().map(|n| match n {
            Notice::Info(s) => (s.clone(), false),
            Notice::Error(s) => (s.clone(), true),
        })
    }

    #[cfg(test)]
    pub(crate) fn test_has_modal(&self) -> bool {
        self.modal.is_some()
    }

    /// The settings pane, if it is open.
    pub fn settings(&self) -> Option<&Entity<SettingsPane>> {
        self.settings.as_ref().map(|(p, _)| p)
    }

    /// The session pane, if a session is open.
    pub fn pane(&self) -> Option<&Entity<SessionPane>> {
        self.pane.as_ref().map(|(p, _)| p)
    }

    pub(crate) fn store(&self, cx: &gpui::App) -> perry_client_core::ClientStore {
        self.model.read(cx).store.clone()
    }

    /// The tab model of the right panel.
    pub fn panel(&self) -> &PanelModel {
        &self.panel
    }

    /// The tab model of the right panel, for changes.
    pub fn panel_mut(&mut self) -> &mut PanelModel {
        &mut self.panel
    }

    /// The main view that is open now, or `None` for the empty state.
    pub fn main_view(&self, cx: &gpui::App) -> Option<MainView> {
        if let Some((pane, _)) = &self.settings {
            let pane = pane.read(cx);
            return Some(MainView::Settings {
                target: pane.target(),
                section: Some(pane.section()),
            });
        }
        if let Some(project) = self.draft {
            return Some(MainView::Draft(project));
        }
        self.selected.map(MainView::Session)
    }

    /// Go to another main view. Ask first if the settings have unsaved text.
    pub(super) fn navigate(&mut self, to: MainView, window: &mut Window, cx: &mut Context<Self>) {
        let leaves_settings = match (&self.settings, to) {
            (Some((pane, _)), MainView::Settings { target, .. }) => {
                pane.read(cx).target() != target
            }
            (Some(_), _) => true,
            (None, _) => false,
        };
        let unsaved = self
            .settings
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).has_unsaved(cx));
        if leaves_settings && unsaved {
            self.pending_nav = Some(to);
            self.confirm_discard(window, cx);
            return;
        }
        self.go(to, window, cx);
    }

    fn confirm_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|_| {
            ConfirmDialog::new(
                "Unsaved changes",
                "The config editor has changes that are not saved. Discard them?",
                "Discard changes",
            )
        });
        self.show_dialog(dialog, window, cx);
    }

    /// The settings target for the button and for `mod+,`: the workspace that the sidebar shows,
    /// else the first workspace, else the app settings (they work without a server).
    pub(super) fn default_settings_target(&self, cx: &gpui::App) -> Option<SettingsTarget> {
        // The workspace that the sidebar shows. It follows the open session.
        if let Some(ws) = self.current_workspace() {
            return Some(SettingsTarget::Workspace(ws.server, ws.workspace));
        }
        let snap = &self.model.read(cx).snapshot;
        Some(
            snap.servers
                .iter()
                .find_map(|s| {
                    s.workspaces
                        .first()
                        .map(|w| SettingsTarget::Workspace(s.id, w.id))
                })
                // A server without a workspace keeps its Instance group and the "Make a
                // workspace" row. With no server the app settings need no target.
                .or_else(|| snap.servers.first().map(|s| SettingsTarget::Global(s.id)))
                .unwrap_or(SettingsTarget::App),
        )
    }

    /// Open the settings with the default target (the button and `mod+,`).
    pub fn open_default_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        if let Some(target) = self.default_settings_target(cx) {
            self.open_settings(target, None, window, cx);
        }
    }

    /// Close the topmost dialog or popover (`Escape`). The order is: a dialog of the shell, the
    /// request dialog of the agent, the terminal question, a popover of the sidebar, the "+" menu
    /// of the panel, a list of the draft, the sidebar sheet of a narrow window, and last the
    /// settings. Returns `false` when nothing was open.
    /// Open a context menu. It replaces an open one.
    pub fn open_context_menu(&mut self, menu: crate::widgets::ContextMenu, cx: &mut Context<Self>) {
        self.context_menu = Some(menu);
        self.more_menu_open = false;
        cx.notify();
    }

    /// Close the context menu (`Escape`, a pick or a click outside). Returns `true` if one was
    /// open.
    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) -> bool {
        self.more_menu_open = false;
        if self.context_menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.close_context_menu(cx) {
            return true;
        }
        if self.modal.is_none()
            && self.settings.is_none()
            && self.draft.is_none()
            && self.close_details(cx)
        {
            return true;
        }
        if self.modal.is_some() {
            self.modal = None;
            self.cancel_thread_action();
            self.pending_nav = None;
            self.pending_close = false;
            self.focus_root(window, cx);
            cx.notify();
            return true;
        }
        if self.settings.is_none()
            && self.draft.is_none()
            && let Some((pane, _)) = &self.pane
            && pane.update(cx, |p, cx| p.dismiss_dialog(cx))
        {
            return true;
        }
        if self.close_terminal_question(cx) {
            return true;
        }
        if self.sidebar.popover_open() {
            self.close_popover(cx);
            return true;
        }
        if self.end_select(cx) {
            return true;
        }
        if let Some((pane, _)) = &self.settings
            && pane.update(cx, |p, cx| p.close_switcher(cx))
        {
            return true;
        }
        if self.close_plus_menu(cx) {
            return true;
        }
        if self.settings.is_none()
            && let Some((pane, _)) = &self.draft_pane
            && self.draft.is_some()
            && pane.update(cx, |d, cx| d.close_panel(cx))
        {
            return true;
        }
        if let Some((pane, _)) = &self.settings
            && pane.update(cx, |p, cx| p.dismiss(window, cx))
        {
            return true;
        }
        if self.settings.is_some() {
            self.close_settings(window, cx);
            return true;
        }
        false
    }

    /// Close the settings and go back to the view that was open before (`Escape`). The
    /// unsaved-text guard applies.
    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_none() || self.modal.is_some() {
            return;
        }
        let snap = &self.model.read(cx).snapshot;
        let back = self
            .back
            .filter(|v| v.server().is_none_or(|s| snap.server(s).is_some()))
            .filter(|v| match v {
                MainView::Session(key) => snap.any_session(*key).is_some(),
                _ => true,
            });
        if let Some(view) = back {
            self.navigate(view, window, cx);
            return;
        }
        let unsaved = self
            .settings
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).has_unsaved(cx));
        if unsaved {
            self.pending_close = true;
            self.confirm_discard(window, cx);
        } else {
            self.settings = None;
            self.back = None;
            // Nothing opened the settings but the thread list.
            self.sidebar_open = true;
            cx.notify();
        }
    }

    fn go(&mut self, to: MainView, window: &mut Window, cx: &mut Context<Self>) {
        match to {
            MainView::Session(key) => self.select(key, window, cx),
            MainView::Draft(project) => self.open_draft_now(project, window, cx),
            MainView::Settings { target, section } => {
                self.open_settings_now(target, section, window, cx)
            }
        }
    }

    /// `true` if the window of the last render used the narrow layout (a phone). The sidebar
    /// rows use it.
    pub(super) fn narrow_layout(&self) -> bool {
        is_narrow(self.viewport_width)
    }

    /// Open a session in the main view. The unsaved-text guard of the settings applies.
    pub fn open_session(&mut self, key: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(MainView::Session(key), window, cx);
    }

    /// Open a draft session in the main view, with a project if the caller has one. No UI
    /// reaches this call yet (WI-034 adds the entry and the draft view).
    pub fn open_draft(
        &mut self,
        project: Option<(ServerId, ProjectId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(MainView::Draft(project), window, cx);
    }

    /// Open the settings of a workspace, or the global config layer of a server. `section` is
    /// the page to show; `None` keeps the default page. The unsaved-text guard applies.
    pub fn open_settings(
        &mut self,
        target: SettingsTarget,
        section: Option<Section>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(MainView::Settings { target, section }, window, cx);
    }

    /// Close the open session and the draft, and show the empty state. The settings stay.
    pub(super) fn clear_main_view(&mut self, cx: &mut Context<Self>) {
        // The view to go back to (from the settings) belongs to the old workspace.
        self.back = None;
        if self.settings.is_none() {
            self.pane = None;
            self.selected = None;
            self.clear_draft();
            self.sidebar_open = true;
            cx.notify();
        }
    }

    fn clear_draft(&mut self) {
        self.draft = None;
        self.draft_pane = None;
    }

    /// The draft pane, if the draft view is open.
    pub fn draft_pane(&self) -> Option<&Entity<DraftPane>> {
        self.draft_pane.as_ref().map(|(p, _)| p)
    }

    fn open_draft_now(
        &mut self,
        project: Option<(ServerId, ProjectId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_open = false;
        // The ID `chats_id()` is the target "No project (chat)".
        let chat_server = project
            .filter(|(_, p)| *p == crate::model::mailbox::chats_id())
            .map(|(server, _)| server);
        let project = project.filter(|(_, p)| *p != crate::model::mailbox::chats_id());
        // A draft that is open stays (the user keeps the text). A project that the caller
        // gives replaces the choice of the draft.
        if let Some((pane, _)) = &self.draft_pane
            && self.draft.is_some()
            && self.settings.is_none()
        {
            let pane = pane.clone();
            if let Some(project) = project {
                pane.update(cx, |p, cx| p.set_project(project, cx));
            } else if let Some(ws) = self.current_workspace() {
                pane.update(cx, |p, cx| p.set_workspace((ws.server, ws.workspace), cx));
                if chat_server.is_some() {
                    pane.update(cx, |p, cx| p.set_chat(cx));
                }
            }
            pane.update(cx, |p, cx| p.focus(window, cx));
            cx.notify();
            return;
        }
        self.focus_root(window, cx);
        self.back = None;
        // The draft starts with the project of the session that is open, if the caller gives none.
        let mut chat = chat_server.is_some();
        let project = project.or_else(|| {
            if chat {
                return None;
            }
            let key = self.selected?;
            let session = self.model.read(cx).snapshot.session(key)?;
            // A session of another workspace gives no project: the draft shows the
            // projects of the workspace of the sidebar only.
            if self
                .current_workspace()
                .is_some_and(|ws| ws.server != key.server || ws.workspace != session.workspace_id)
            {
                return None;
            }
            // An open chat starts a chat.
            chat = session.project_id.is_none();
            Some((key.server, session.project_id?))
        });
        // Dropping the old panes closes their sessions.
        self.settings = None;
        self.pane = None;
        self.selected = None;
        let model = self.model.clone();
        let pane = cx.new(|cx| DraftPane::new(model, project, window, cx));
        // Without a project, the list shows the workspace that the sidebar shows.
        if project.is_none()
            && let Some(ws) = self.current_workspace()
        {
            pane.update(cx, |p, cx| p.set_workspace((ws.server, ws.workspace), cx));
        }
        if chat {
            pane.update(cx, |p, cx| p.set_chat(cx));
        }
        let sub =
            cx.subscribe_in(
                &pane,
                window,
                |this, _, event: &DraftEvent, window, cx| match event {
                    DraftEvent::Created { key, restore } => {
                        this.model.update(cx, |m, cx| m.refresh(cx));
                        this.clear_draft();
                        this.open_session(*key, window, cx);
                        if let Some((text, error)) = restore
                            && let Some((pane, _)) = &this.pane
                        {
                            pane.update(cx, |p, cx| {
                                p.restore_prompt(text, error.as_deref(), window, cx)
                            });
                        }
                    }
                    DraftEvent::ManageProjects(server, workspace) => this.open_settings(
                        SettingsTarget::Workspace(*server, *workspace),
                        Some(Section::Projects),
                        window,
                        cx,
                    ),
                },
            );
        self.draft = Some(project);
        self.draft_pane = Some((pane, sub));
        cx.notify();
    }

    fn open_settings_now(
        &mut self,
        target: SettingsTarget,
        section: Option<Section>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((pane, _)) = &self.settings
            && pane.read(cx).target() == target
        {
            if let Some(section) = section {
                pane.update(cx, |p, cx| p.show_section(section, window, cx));
            }
            self.close_sidebar(cx);
            return;
        }
        if self.settings.is_none() {
            // The thread list opened the settings when it shows: Back returns to the list.
            self.back = if self.sidebar_open && is_narrow(self.viewport_width) {
                None
            } else {
                self.main_view(cx)
            };
        }
        // The sidebar follows the workspace of the settings, so that "Back" and the
        // sidebar switcher show the same workspace.
        if let SettingsTarget::Workspace(server, workspace) = target {
            let key = crate::model::mailbox::WorkspaceKey { server, workspace };
            if self.current_workspace() != Some(key) {
                self.set_workspace(key, cx);
            }
        }
        // Dropping the old pane closes its session view.
        self.pane = None;
        self.selected = None;
        self.clear_draft();
        let model = self.model.clone();
        let pane = cx.new(|cx| {
            let mut pane = SettingsPane::new(model, target, window, cx);
            if let Some(section) = section {
                pane.show_section(section, window, cx);
            }
            pane
        });
        let sub = cx.subscribe_in(
            &pane,
            window,
            |this, _, event: &SettingsEvent, window, cx| match event {
                SettingsEvent::OpenSession(key) => this.open_session(*key, window, cx),
                SettingsEvent::AddServer => this.open_add_server(window, cx),
                SettingsEvent::NewWorkspace(server) => this.open_new_workspace(*server, window, cx),
                SettingsEvent::Open(target, section) => {
                    this.open_settings(*target, *section, window, cx)
                }
            },
        );
        self.settings = Some((pane, sub));
        self.focus_root(window, cx);
        self.sidebar_open = false;
        cx.notify();
    }

    /// Give the focus to the root view, so that the keys of the shell work when no other
    /// element has the focus.
    fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn close_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_open {
            self.sidebar_open = false;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn test_sidebar_open(&self) -> bool {
        self.sidebar_open
    }

    /// Open a session in the main area. This call has no guard. Use `open_session` in a handler.
    pub fn select(&mut self, key: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = false;
        if self.selected != Some(key) {
            self.details = Default::default();
            if self.more_menu_open {
                self.close_context_menu(cx);
            }
        }
        // In a phone-width window the panel is a full-screen sheet. An open sheet would hide
        // the transcript of the new session. Close it, but keep the stored flag.
        if PanelLayout::for_window(f32::from(window.viewport_size().width))
            == PanelLayout::FullScreen
        {
            self.close_panel_sheet(cx);
        }
        if self.selected == Some(key) && self.settings.is_none() && self.draft.is_none() {
            cx.notify();
            return;
        }
        self.settings = None;
        self.back = None;
        self.clear_draft();
        // The old focus can be in a view that goes away. The key bindings of the shell need
        // the focus inside the root. The new pane takes the focus after this.
        self.focus_root(window, cx);
        // Dropping the old pane closes its session.
        self.pane = None;
        let model = self.model.clone();
        let pane = cx.new(|cx| SessionPane::new(key, model, window, cx));
        let sub =
            cx.subscribe_in(
                &pane,
                window,
                |this, _, event: &PaneEvent, window, cx| match event {
                    PaneEvent::Rename(key) => this.open_rename(*key, window, cx),
                    PaneEvent::OpenInMain(key) => this.open_session(*key, window, cx),
                    PaneEvent::OpenDelegate(key) => this.open_delegate_tab(*key, cx),
                    PaneEvent::OpenThread(key, kind) => this.open_thread(*key, *kind, window, cx),
                    PaneEvent::StartSideChat(key) => this.start_side_chat_action(*key, cx),
                    PaneEvent::Fork {
                        key,
                        entry_id,
                        edit,
                    } => this.fork_from_message(*key, entry_id.clone(), *edit, window, cx),
                },
            );
        self.pane = Some((pane, sub));
        self.selected = Some(key);
        self.worktree_status
            .update(cx, |status, cx| status.watch_session(key, cx));
        // The list of the workspace has no children. Load those of the opened session. A test
        // build skips this: the answer would wake the GPUI test scheduler from a tokio thread
        // (see `store_model.rs`). The tests get children from the live events.
        #[cfg(not(test))]
        {
            let store = self.store(cx);
            cx.spawn(async move |_, _| {
                let _ = store.load_children(key, false).await;
            })
            .detach();
        }
        // The shared tab list of the session (WI-097). A test build skips the call for the same
        // reason as above. The tests that need the list call `load_panel_tabs`.
        #[cfg(not(test))]
        self.load_panel_tabs(key, cx);
        self.follow_session(key, cx);
        self.mark_open_seen(cx);
        cx.notify();
    }

    pub(crate) fn show_dialog<D>(
        &mut self,
        dialog: Entity<D>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        D: Render + EventEmitter<DialogEvent>,
    {
        let sub = cx.subscribe_in(&dialog, window, Self::on_dialog);
        self.modal = Some(ModalState {
            view: dialog.into(),
            _subscription: sub,
        });
        cx.notify();
    }

    fn on_dialog(
        &mut self,
        _: &Entity<impl Render>,
        event: &DialogEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.modal = None;
        self.focus_root(window, cx);
        match event {
            DialogEvent::Close => {
                self.cancel_thread_action();
                self.pending_nav = None;
                self.pending_close = false;
            }
            DialogEvent::Confirmed => {
                if self.has_thread_action() {
                    self.run_thread_action(window, cx);
                } else if let Some(nav) = self.pending_nav.take() {
                    // The user chose to discard the text. Close the pane at once.
                    self.settings = None;
                    self.go(nav, window, cx);
                } else if self.pending_close {
                    self.pending_close = false;
                    self.settings = None;
                    self.back = None;
                    self.sidebar_open = true;
                }
            }
            DialogEvent::ServerAdded(id) => {
                self.start_sign_in(*id, cx);
            }
            DialogEvent::WorkspaceCreated(server, ws) => {
                // Open the settings of the new workspace. The guard of the settings applies,
                // and the sidebar follows the workspace when the settings open (after the
                // guard, so a "Keep editing" leaves both views as they were).
                self.open_settings(
                    SettingsTarget::Workspace(*server, *ws),
                    Some(Section::WorkspaceGeneral),
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    pub(super) fn open_add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store(cx);
        let dialog = cx.new(|cx| AddServerDialog::new(store, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    /// Open the "New workspace" dialog for a server.
    pub(super) fn open_new_workspace(
        &mut self,
        server: ServerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .model
            .read(cx)
            .snapshot
            .server(server)
            .map(|s| s.name.clone())
        else {
            return;
        };
        let store = self.store(cx);
        let dialog = cx.new(|cx| NewWorkspaceDialog::new(store, server, name, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    pub(crate) fn open_rename(
        &mut self,
        key: SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.model.read(cx).snapshot.any_session(key).cloned() else {
            return;
        };
        let store = self.store(cx);
        let dialog = cx.new(|cx| RenameDialog::new(store, key, &session, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    pub(super) fn start_sign_in(&mut self, server: ServerId, cx: &mut Context<Self>) {
        if !self.signing_in.insert(server) {
            return;
        }
        self.notice = Some(Notice::Info(
            "Waiting for the sign-in in your browser…".to_owned(),
        ));
        let host = host(cx);
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = host.sign_in(store, server).await;
            let _ = this.update(cx, |this, cx| {
                this.signing_in.remove(&server);
                this.notice = Some(match result {
                    Ok(()) => Notice::Info("Signed in.".to_owned()),
                    Err(e) => Notice::Error(format!("Sign-in failed: {e}")),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Show a note in the notice bar.
    pub(super) fn show_info(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice = Some(Notice::Info(text));
        cx.notify();
    }

    /// Show an error in the notice bar.
    pub(super) fn show_error(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice = Some(Notice::Error(text));
        cx.notify();
    }

    /// Close the session view and show the empty state. The panes close with their sessions.
    pub(super) fn close_session_view(&mut self, cx: &mut Context<Self>) {
        if self.settings.is_none() && self.draft.is_none() {
            self.pane = None;
            self.selected = None;
            self.sidebar_open = true;
            cx.notify();
        }
    }

    pub(super) fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let none = self.model.read(cx).snapshot.servers.is_empty();
        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .items_center()
            .justify_center()
            .text_color(t.muted)
            .child(if none {
                "Add a Perry server to start."
            } else {
                "Select a session, or start a new one."
            })
            .when(none, |d| {
                // The settings work without a server (App > General has the theme).
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            button("empty-add", "Add server", Kind::Primary, cx).on_click(
                                cx.listener(|this, _, window, cx| this.open_add_server(window, cx)),
                            ),
                        )
                        .child(
                            button("empty-settings", "Settings", Kind::Plain, cx).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.open_default_settings(window, cx)
                                }),
                            ),
                        ),
                )
            })
            .into_any_element()
    }
}

impl PerryApp {
    /// The top bar: the session title, the project and the branch, and the panel toggle.
    fn render_top_bar(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let in_settings = self.settings.is_some();
        let view = self.main_view(cx);
        let mut left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .overflow_hidden();
        if in_settings {
            left = left
                .child(
                    div()
                        .id("settings-back")
                        .flex_none()
                        .h(px(28.))
                        .px_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(t.secondary)
                        .hover(|d| d.bg(t.hover))
                        .child(icon("arrow-left", t.secondary))
                        .child("Back")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                        ),
                )
                .child(div().font_weight(FontWeight::MEDIUM).child("Settings"));
        } else {
            if narrow {
                left = left.child(
                    div()
                        .id("nav-back")
                        .flex_none()
                        .size(px(TOP_BAR_BUTTON))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(t.secondary)
                        .hover(|d| d.bg(t.hover))
                        .child(icon("arrow-left", t.secondary))
                        .on_click(cx.listener(|this, _, window, cx| this.nav_up(window, cx))),
                );
            }
            match view {
                Some(MainView::Session(key)) => {
                    let snap = &self.model.read(cx).snapshot;
                    let session = snap.any_session(key);
                    let title = session.map_or_else(|| "Session".to_owned(), session_title);
                    let private = session.is_some_and(|s| s.private);
                    left = left
                        .child(
                            div()
                                .flex_none()
                                .max_w(px(360.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .when(private, |d| {
                            d.child(
                                div()
                                    .id("header-private")
                                    .debug_selector(|| "header-private".to_owned())
                                    .flex_none()
                                    .child(icon("lock", t.secondary).size(px(14.))),
                            )
                        });
                }
                Some(MainView::Draft(_)) => {
                    left = left.child(div().font_weight(FontWeight::MEDIUM).child("New session"));
                }
                _ => {
                    left = left.child(div().font_weight(FontWeight::MEDIUM).child("Perry"));
                }
            }
        }
        let open = self.panel().is_open();
        let toggle = self.panel_session(cx).is_some();
        let details = matches!(view, Some(MainView::Session(_))) && !in_settings && toggle;
        div()
            .debug_selector(|| "top-bar".to_owned())
            .id("top-bar")
            .flex_none()
            .h(px(TOP_BAR_HEIGHT))
            .px_4()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(t.border)
            .bg(t.bg)
            .child(left)
            .when(details, |d| d.child(self.render_details_button(cx)))
            .when(details, |d| d.child(self.render_more_button(cx)))
            .when(toggle && !open, |d| {
                d.child(
                    div()
                        .debug_selector(|| "panel-toggle".to_owned())
                        .id("panel-toggle")
                        .flex_none()
                        .size(px(TOP_BAR_BUTTON))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(if open { t.text } else { t.secondary })
                        .when(open, |d| d.bg(t.active))
                        .hover(|d| d.bg(t.hover))
                        .child(icon("panel-right", if open { t.text } else { t.secondary }))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(cx))),
                )
            })
            .into_any_element()
    }
}

impl Render for PerryApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let viewport = window.viewport_size().width;
        let window_width = f32::from(viewport);
        self.viewport_width = window_width;
        let narrow = is_narrow(window_width);
        let in_settings = self.settings.is_some();
        let list_view = narrow && self.sidebar_open && !in_settings;
        let layout = PanelLayout::for_window(window_width);
        let notice = self.notice.as_ref().map(|n| match n {
            Notice::Info(s) => (s.clone(), t.muted),
            Notice::Error(s) => (s.clone(), t.error),
        });
        let main = match (&self.settings, &self.pane, self.draft) {
            (Some((settings, _)), _, _) => settings.clone().into_any_element(),
            (None, _, Some(_)) => match &self.draft_pane {
                Some((pane, _)) => pane.clone().into_any_element(),
                None => self.render_empty(cx),
            },
            (None, Some((pane, _)), None) => pane.clone().into_any_element(),
            (None, None, None) => self.render_empty(cx),
        };
        let panel = self.render_panel(window_width, layout, window, cx);
        // The thread list is a full-screen view of its own. The sheet of the panel waits.
        let panel = panel.filter(|_| !list_view);
        let (docked, sheet) = match layout {
            PanelLayout::Docked => (panel, None),
            _ => (None, panel),
        };
        crate::host::set_nav_depth(cx, self.nav_depth());
        let area = visible_area(window);
        let content = div()
            .absolute()
            .left(area.origin.x)
            .top(area.origin.y)
            .w(area.size.width)
            .h(area.size.height)
            .flex()
            .flex_row()
            .key_context(if in_settings {
                "PerryApp Settings"
            } else {
                "PerryApp"
            })
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ToggleRightPanel, _, cx| this.toggle_panel(cx)))
            .on_action(
                cx.listener(|this, _: &ShowTerminal, window, cx| this.show_terminal(window, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_default_settings(window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_draft(window, cx)))
            .on_action(cx.listener(|this, _: &SettleSession, window, cx| {
                this.settle_open_session(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &CloseSettings, window, cx| this.close_settings(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                if !this.close_overlay(window, cx) {
                    // Nothing to close: let the focused view see the key.
                    cx.propagate();
                }
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                this.on_panel_drag(e, f32::from(window.viewport_size().width), cx);
                this.on_sidebar_drag(e, f32::from(window.viewport_size().width), cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.end_panel_resize(cx);
                    this.end_sidebar_resize(cx);
                }),
            )
            .font_family(crate::theme::UI_FONT)
            .text_size(px(crate::theme::size::TEXT))
            .text_color(t.text)
            .bg(t.bg)
            .when(!narrow && !in_settings, |d| {
                d.child(sidebar::render(
                    self,
                    px(self.sidebar_width(window_width)),
                    true,
                    cx,
                ))
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.render_top_bar(narrow, cx))
                    .when_some(notice, |d, (text, color)| {
                        d.child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .px_4()
                                .py_1()
                                .bg(t.card)
                                .border_b_1()
                                .border_color(t.border)
                                .text_color(color)
                                .text_size(px(12.))
                                .child(text)
                                .child(
                                    div()
                                        .id("dismiss-notice")
                                        .cursor_pointer()
                                        .child("Dismiss")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.notice = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .child(div().flex_1().min_h_0().flex().flex_col().child(main))
                    // The popover comes last and is deferred, so it paints over the
                    // transcript and takes its mouse and scroll events.
                    .when(!in_settings, |d| {
                        d.children(
                            self.render_details(narrow, window, cx)
                                .map(|el| gpui::deferred(el).with_priority(1)),
                        )
                        .children(
                            self.render_details_confirm(narrow, cx)
                                .map(|el| gpui::deferred(el).with_priority(1)),
                        )
                    }),
            )
            .children(docked)
            .when_some(sheet, |d, panel| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .when(layout == PanelLayout::Overlay, |d| {
                            d.child(
                                div()
                                    .id("panel-scrim")
                                    .flex_1()
                                    .h_full()
                                    .bg(t.scrim)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.set_panel_open(false, cx)
                                        }),
                                    ),
                            )
                        })
                        .child(panel),
                )
            })
            .when(list_view, |d| {
                d.child(
                    div()
                        .id("thread-list-view")
                        .absolute()
                        .inset_0()
                        // The list takes every mouse, touch and scroll event. Without this, a
                        // drag on the list scrolls the transcript below it.
                        .occlude()
                        .bg(t.bg)
                        .child(sidebar::render(self, viewport, false, cx)),
                )
            })
            // While the user drags the handle, a layer over the window gets the mouse events.
            // The panel hides the parts of the window under it from the root otherwise.
            .when(
                self.is_resizing_panel() || self.is_resizing_sidebar(),
                |d| {
                    d.child(
                        div()
                            .id("panel-drag-layer")
                            .absolute()
                            .inset_0()
                            .cursor(gpui::CursorStyle::ResizeLeftRight)
                            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                                this.on_panel_drag(e, f32::from(window.viewport_size().width), cx);
                                this.on_sidebar_drag(
                                    e,
                                    f32::from(window.viewport_size().width),
                                    cx,
                                );
                            }))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.end_panel_resize(cx);
                                    this.end_sidebar_resize(cx);
                                }),
                            ),
                    )
                },
            )
            .children(sidebar::render_overlay(self, cx))
            .children(self.context_menu.as_ref().map(|menu| {
                // The menu coordinates are window coordinates. `content` starts at `area`.
                let mut menu = menu.clone();
                menu.anchor -= area.origin;
                let app = cx.entity();
                crate::widgets::context_menu::render(
                    &menu,
                    gpui::Bounds::new(gpui::point(px(0.), px(0.)), area.size),
                    &t,
                    std::rc::Rc::new(move |_, cx| {
                        app.update(cx, |this, cx| {
                            this.close_context_menu(cx);
                        })
                    }),
                )
            }))
            .children(self.modal.as_ref().map(|m| m.view.clone()))
            // The selector dialogs of the new session view are centered over the whole window,
            // like the rename dialog. The draft makes the element, so its keys and picks stay
            // in the draft.
            .children(
                self.draft_pane
                    .as_ref()
                    .and_then(|(pane, _)| pane.update(cx, |d, cx| d.render_dialog(cx))),
            );
        // The wrapper keeps the full window size. `content` follows the visible part of it, so
        // that a software keyboard does not cover the prompt box.
        div().relative().size_full().child(content)
    }
}
