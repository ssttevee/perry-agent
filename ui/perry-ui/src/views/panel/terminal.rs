//! A terminal tab: one terminal of the session (design-v2 section 8.3, WI-041).
//!
//! `Terminals` (owned by `PanelUi`) keeps one entry for each terminal that has a tab: the
//! `TerminalView` entity, the title, the exit state and the last size that was sent. The client
//! core queues the bytes and tracks the offsets. This file only moves them into the view:
//!
//! - `Change::Terminal` becomes `ModelEvent::Terminal`. `on_terminal_change` takes the events
//!   and feeds the view (`Replay` resets first, `Output` appends, `Exited` shows the end).
//! - The view sends `Input` and `Resize`. Input needs the `Edit` right and a running terminal.
//!   The `Resize` event is the fit size of the view. It goes to the server only while the view
//!   counts: the tab is the active tab of the open session, the panel is open, the page is
//!   visible and the user has the `Edit` right. When it stops to count, the client sends
//!   `terminal_hidden` (design-v6 section 12.2).
//! - The size of the model comes from the server: the start size and the resizes of a replay,
//!   and the live `Resize` events. The view never sets it.
//! - The list of the open terminals of the session (for the "+" menu) loads on a menu open, on
//!   `mod+j` and after a reconnect. A terminal that is not in the list has ended.

use crate::model::settings::caps;
use crate::theme::theme;
use crate::views::shell::PerryApp;
use crate::widgets::{Kind, button};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, IntoElement, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use perry_client_core::{
    ConnectionStatus, ServerId, SessionKey, TerminalEvent as StoreEvent, TerminalKey,
};
use perry_protocol::terminal::{MAX_COLS, MAX_INPUT_BYTES, MAX_ROWS, size_is_valid};
use perry_protocol::{Terminal, TerminalExitReason};
use perry_terminal::{TerminalEvent, TerminalView};
use std::collections::{HashMap, HashSet};

/// The size of the model of a new view, before its first paint. The size that the shell gets at
/// its start is `start_size`.
const START_COLS: u16 = 80;
const START_ROWS: u16 = 24;

/// The width that the terminal view loses in the panel: the border of the panel (1 px) and the
/// padding of the view (8 px on each side).
const VIEW_INSET_X: f32 = 17.;
/// The height of the panel above the view (the tab bar) and the padding of the view, in pixels.
const PANEL_CHROME_Y: f32 = 60.;
/// The height of the key bar below the view, in pixels. The bar shows on a touch device.
const KEY_BAR_Y: f32 = 80.;

/// The size in cells that a new terminal gets when its shell starts. A shell that starts with
/// another size than the view draws gets a resize at once. Bash then redraws its prompt, and a
/// prompt that fills the line exactly puts the next typed text on the wrong lines. So the size
/// must be the one that the view will measure. The columns are exact when the layout constants
/// are right. The rows may be off by one, which a shell takes without harm.
fn start_grid(
    panel_width: f32,
    window_height: f32,
    key_bar: bool,
    cell: gpui::Size<gpui::Pixels>,
) -> (u16, u16) {
    let area = gpui::size(
        px((panel_width - VIEW_INSET_X).max(0.)),
        px((window_height - PANEL_CHROME_Y - if key_bar { KEY_BAR_Y } else { 0. }).max(0.)),
    );
    let (cols, rows) = perry_terminal::grid_for(area, cell);
    (cols.min(MAX_COLS), rows.min(MAX_ROWS))
}

/// A question or an error that covers the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Overlay {
    /// The user asked to close a running terminal.
    Confirm(TerminalKey),
    /// A call failed.
    Error(String),
}

struct Entry {
    session: SessionKey,
    title: String,
    /// The name of the runner (executor) that holds the terminal. `None` on the home runner.
    runner: Option<String>,
    view: Entity<TerminalView>,
    /// A text for an ended terminal.
    ended: Option<String>,
    /// The fit size that the server counts for this client. `None` while the view does not
    /// count (or has not sent a size yet).
    sent: Option<(u16, u16)>,
    _subscription: Subscription,
}

/// The terminal state of the right panel.
#[derive(Default)]
pub(crate) struct Terminals {
    entries: HashMap<TerminalKey, Entry>,
    /// The open terminals of a session, as the server listed them.
    listed: HashMap<SessionKey, Vec<Terminal>>,
    overlay: Option<Overlay>,
    /// `GET /me` answers: the admin flag of a server.
    admin: HashMap<ServerId, bool>,
    /// The servers that were connected at the last change of the lists.
    connected: HashSet<ServerId>,
    /// The terminal tab that shows now.
    visible: Option<TerminalKey>,
    /// A create call runs.
    creating: bool,
    /// The page is visible (the web host tells; the desktop is always visible).
    hidden_page: bool,
}

impl std::fmt::Debug for Terminals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terminals")
            .field("entries", &self.entries.len())
            .finish()
    }
}

impl Terminals {
    pub(crate) fn find(&self, id: &str) -> Option<TerminalKey> {
        self.entries
            .keys()
            .find(|k| k.id.to_string() == id)
            .copied()
    }

    /// The terminals of a session that have a view here.
    pub(crate) fn of_session(&self, session: SessionKey) -> Vec<TerminalKey> {
        self.entries
            .iter()
            .filter(|(_, e)| e.session == session)
            .map(|(k, _)| *k)
            .collect()
    }

    /// Set the page visibility at start.
    pub(crate) fn set_page_visible(&mut self, visible: bool) {
        self.hidden_page = !visible;
    }

    /// The label of a terminal tab.
    pub(crate) fn label(&self, id: &str) -> SharedString {
        self.find(id)
            .and_then(|k| self.entries.get(&k))
            .map(|e| display_title(&e.title, e.runner.as_deref()))
            .unwrap_or_else(|| "Terminal".to_owned())
            .into()
    }
}

/// The title of a terminal tab. A terminal on a runner starts with the runner name.
pub(crate) fn display_title(title: &str, runner: Option<&str>) -> String {
    let title = if title.is_empty() { "Terminal" } else { title };
    match runner {
        Some(runner) => format!("{runner} · {title}"),
        None => title.to_owned(),
    }
}

fn exit_text(code: Option<i32>, reason: TerminalExitReason) -> String {
    match reason {
        TerminalExitReason::Exited => match code {
            Some(code) => format!("The shell ended with code {code}."),
            None => "The shell ended.".to_owned(),
        },
        TerminalExitReason::Closed => "The terminal was closed.".to_owned(),
        TerminalExitReason::SessionArchived => "The session was archived.".to_owned(),
        TerminalExitReason::Timeout => "The terminal had no watcher for 24 hours.".to_owned(),
        TerminalExitReason::RunnerRestarted => "The workspace container restarted.".to_owned(),
        TerminalExitReason::ExecutorLost => "The executor lost its connection.".to_owned(),
    }
}

/// Used by `render_tab` when no entry exists for the tab.
pub(super) fn render(_id: &str, cx: &mut Context<PerryApp>) -> AnyElement {
    super::placeholder("This terminal is not available.", cx)
}

/// The content of an active terminal tab.
pub(super) fn render_tab_view(
    app: &PerryApp,
    id: &str,
    window_width: f32,
    cx: &mut Context<PerryApp>,
) -> AnyElement {
    let t = theme(cx).clone();
    let terminals = &app.panel_ui.terminals;
    let Some(entry) = terminals.find(id).and_then(|k| terminals.entries.get(&k)) else {
        return render(id, cx);
    };
    // The terminal takes its colors from the theme. A theme change reaches it at the next
    // render. The call does nothing when the palette is the same.
    let palette = t.terminal_palette();
    entry.view.update(cx, |v, cx| v.set_palette(palette, cx));
    // The key bar shows while the terminal has the focus on a narrow window or a touch device
    // (a phone). A wide window with a keyboard does not need it.
    let narrow = crate::views::shell::is_narrow(window_width);
    let touch = narrow || crate::host::touch_device(cx);
    entry
        .view
        .update(cx, |v, cx| v.set_key_bar(touch, false, cx));
    div()
        .id("terminal-tab")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(t.bg)
        .child(
            div()
                .id("terminal-view")
                .flex_1()
                .min_h_0()
                .px_2()
                .py_1()
                .child(entry.view.clone()),
        )
        .when_some(entry.ended.clone(), |d, text| {
            d.child(
                div()
                    .id("terminal-ended")
                    .flex_none()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(t.border)
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(text),
            )
        })
        .into_any_element()
}

/// The overlay for a close question or an error, or `None`.
pub(super) fn render_overlay(app: &PerryApp, cx: &mut Context<PerryApp>) -> Option<AnyElement> {
    let t = theme(cx).clone();
    let overlay = app.panel_ui.terminals.overlay.clone()?;
    let (message, confirm) = match overlay {
        Overlay::Confirm(key) => {
            let title = app
                .panel_ui
                .terminals
                .entries
                .get(&key)
                .map(|e| e.title.clone())
                .unwrap_or_default();
            (
                format!("Close \"{title}\"? The shell is still running and it will end."),
                Some(key),
            )
        }
        Overlay::Error(text) => (text, None),
    };
    let mut footer = div().flex().flex_row().gap_2().justify_end().child(
        button(
            "terminal-close-cancel",
            if confirm.is_some() {
                "Keep open"
            } else {
                "Dismiss"
            },
            Kind::Plain,
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.panel_ui.terminals.overlay = None;
            cx.notify();
        })),
    );
    if let Some(key) = confirm {
        footer = footer.child(
            button("terminal-close-confirm", "Close terminal", Kind::Danger, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.close_terminal_now(key, cx))),
        );
    }
    Some(
        div()
            .debug_selector(|| "terminal-overlay".to_owned())
            .id("terminal-overlay")
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.bg.opacity(0.7))
            .occlude()
            .child(
                div()
                    .w(px(300.))
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.card)
                    .shadow_lg()
                    .text_size(px(13.))
                    .child(message)
                    .child(footer),
            )
            .into_any_element(),
    )
}

/// A defer from `render_panel`: tell the controller which terminal tab shows (or none).
pub(super) fn after_render(app: &PerryApp, active: Option<&str>, cx: &mut Context<PerryApp>) {
    let key = active.and_then(|id| app.panel_ui.terminals.find(id));
    if key.is_none() {
        forget_keyboards(app, cx);
    }
    if app.panel_ui.terminals.visible == key
        && key.is_none_or(|k| {
            !app.panel_ui.terminals.needs_size(k, cx) && !app.fit_without_right(k, cx)
        })
    {
        return;
    }
    let weak = cx.weak_entity();
    cx.defer(move |cx| {
        let _ = weak.update(cx, |this, cx| this.set_visible_terminal(key, cx));
    });
}

/// No terminal shows (another tab, or a closed panel). A view keeps no old idea of a soft
/// keyboard that it saw before it left the screen.
pub(super) fn forget_keyboards(app: &PerryApp, cx: &mut App) {
    for entry in app.panel_ui.terminals.entries.values() {
        entry.view.update(cx, |v, _| v.forget_keyboard());
    }
}

impl Terminals {
    /// The fit size of the view is not the size that the server counts for this client.
    fn needs_size(&self, key: TerminalKey, cx: &App) -> bool {
        !self.hidden_page
            && self.entries.get(&key).is_some_and(|e| {
                e.ended.is_none()
                    && e.view
                        .read(cx)
                        .fit_size()
                        .is_some_and(|fit| e.sent != Some(fit))
            })
    }
}

fn chunked(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.chunks(MAX_INPUT_BYTES / 2)
}

impl PerryApp {
    /// The view has a counted fit size, but the user lost the `Edit` right.
    fn fit_without_right(&self, key: TerminalKey, cx: &App) -> bool {
        self.panel_ui
            .terminals
            .entries
            .get(&key)
            .is_some_and(|e| e.sent.is_some() && !self.can_edit_terminal(e.session, cx))
    }

    /// The user has the `Edit` right in the workspace of the session.
    pub(crate) fn can_edit_terminal(&self, session: SessionKey, cx: &App) -> bool {
        let model = self.model.read(cx);
        let Some((ws, _)) = model.snapshot.locate(session) else {
            return false;
        };
        let admin = self
            .panel_ui
            .terminals
            .admin
            .get(&session.server)
            .copied()
            .unwrap_or(false);
        caps(ws, admin).manage_content
    }

    /// Ask the server whether the user is an admin (an admin edits without a membership).
    fn ensure_admin(&mut self, server: ServerId, cx: &mut Context<Self>) {
        if self.panel_ui.terminals.admin.contains_key(&server) {
            return;
        }
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            // Keep only an answer. A failure is tried again at the next refresh.
            let Ok(user) = store.me(server).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.panel_ui.terminals.admin.insert(server, user.is_admin);
                cx.notify();
            });
        })
        .detach();
    }

    /// Load the open terminals of a session. A terminal with a tab that the list does not
    /// have has ended while the client was away.
    pub(crate) fn refresh_terminals(&mut self, session: SessionKey, cx: &mut Context<Self>) {
        // An offline server cannot answer. The list loads again when the connection returns.
        if !matches!(
            self.store(cx).connection_status(session.server),
            Some(ConnectionStatus::Connected)
        ) {
            return;
        }
        self.ensure_admin(session.server, cx);
        let known: Vec<TerminalKey> = self
            .panel_ui
            .terminals
            .entries
            .iter()
            .filter(|(_, e)| e.session == session && e.ended.is_none())
            .map(|(k, _)| *k)
            .collect();
        // Only the tabs that exist now can close because of this answer. A tab that comes
        // while the call runs may be of a terminal that the answer does not have.
        let before: HashSet<String> = self.panel().terminal_tabs(session).into_iter().collect();
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let Ok(list) = store.terminals(session).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let alive: HashSet<_> = list.iter().map(|t| t.id).collect();
                // A terminal tab that came from the shared list gets its view. A tab whose
                // terminal the server does not have closes (for all users, WI-097).
                let wanted: Vec<String> = this.panel().terminal_tabs(session);
                for id in wanted {
                    if this.panel_ui.terminals.find(&id).is_some() {
                        continue;
                    }
                    if !before.contains(&id) && !list.iter().any(|t| t.id.to_string() == id) {
                        // New tab, old answer. The event of the tab loads the list again.
                        continue;
                    }
                    match list.iter().find(|t| t.id.to_string() == id) {
                        Some(terminal) => {
                            let _ = this.attach_terminal(session, terminal, cx);
                        }
                        None => this
                            .panel_mut()
                            .close_tab(session, &crate::model::panel::PanelTab::Terminal(id)),
                    }
                }
                this.panel_ui.terminals.listed.insert(session, list);
                // A terminal that ended while the client was away closes its tab.
                for key in known {
                    // An exit event can come first: it sets the reason, so keep that tab.
                    if !alive.contains(&key.id)
                        && this
                            .panel_ui
                            .terminals
                            .entries
                            .get(&key)
                            .is_some_and(|e| e.ended.is_none())
                    {
                        this.drop_terminal_tab(key, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The model changed its lists. Drop the terminals of sessions that are gone. After a
    /// connection returns, load the terminals again.
    pub(crate) fn on_terminal_lists(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<TerminalKey> = {
            let snap = &self.model.read(cx).snapshot;
            self.panel_ui
                .terminals
                .entries
                .iter()
                .filter(|(_, e)| snap.session(e.session).is_none())
                .map(|(k, _)| *k)
                .collect()
        };
        // A server that is only offline keeps its sessions in the cache, so a missing
        // session is really gone.
        for key in gone {
            self.drop_terminal_tab(key, cx);
        }
        self.panel_ui
            .terminals
            .listed
            .retain(|s, _| self.model.read(cx).snapshot.session(*s).is_some());
        let store = self.store(cx);
        let now: HashSet<ServerId> = self
            .model
            .read(cx)
            .snapshot
            .servers
            .iter()
            .filter(|s| matches!(s.status, ConnectionStatus::Connected))
            .map(|s| s.id)
            .collect();
        let _ = store;
        let returned: Vec<ServerId> = now
            .difference(&self.panel_ui.terminals.connected)
            .copied()
            .collect();
        self.panel_ui.terminals.connected = now;
        if returned.is_empty() {
            return;
        }
        let mut sessions: HashSet<SessionKey> = self
            .panel_ui
            .terminals
            .entries
            .values()
            .map(|e| e.session)
            .collect();
        if let Some(key) = self.panel_session(cx) {
            sessions.insert(key);
        }
        for session in sessions
            .into_iter()
            .filter(|s| returned.contains(&s.server))
        {
            self.refresh_terminals(session, cx);
        }
    }

    /// Make the entry and the view of a terminal, and watch it. It does nothing for a terminal
    /// that has an entry.
    fn attach_terminal(
        &mut self,
        session: SessionKey,
        terminal: &Terminal,
        cx: &mut Context<Self>,
    ) -> Option<TerminalKey> {
        let key = TerminalKey::new(session.server, terminal.id);
        if self.panel_ui.terminals.entries.contains_key(&key) {
            return Some(key);
        }
        // `cx.new` cannot return an error. A probe model finds a failure of libghostty first.
        if let Err(e) = perry_terminal::TerminalModel::new(START_COLS, START_ROWS) {
            self.panel_ui.terminals.overlay = Some(Overlay::Error(format!(
                "Cannot start the terminal view: {e}"
            )));
            return None;
        }
        let view = cx.new(|cx| {
            let mut view =
                TerminalView::new(START_COLS, START_ROWS, cx).expect("the probe model was made");
            view.set_font(
                perry_terminal::DEFAULT_FONT,
                px(perry_terminal::FONT_SIZE),
                cx,
            );
            // The server decides the size of the grid (design-v6 section 12.2).
            view.set_shared_size(true);
            view
        });
        let sub = cx.subscribe(&view, move |this, _, event: &TerminalEvent, cx| {
            this.on_terminal_view_event(key, event, cx)
        });
        let mut entry = Entry {
            session,
            title: terminal.title.clone(),
            runner: terminal.executor_name.clone(),
            view,
            ended: None,
            sent: None,
            _subscription: sub,
        };
        if terminal.exited {
            entry.ended = Some("The terminal ended.".to_owned());
        }
        let exited = terminal.exited;
        self.panel_ui.terminals.entries.insert(key, entry);
        if !exited && let Err(e) = self.store(cx).watch_terminal(key) {
            self.panel_ui.terminals.overlay =
                Some(Overlay::Error(format!("Cannot watch the terminal: {e}")));
        }
        Some(key)
    }

    /// Open the tab of a listed terminal.
    pub(crate) fn reopen_terminal(
        &mut self,
        terminal: Terminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.panel_session(cx) else {
            return;
        };
        if self.attach_terminal(session, &terminal, cx).is_some() {
            self.open_terminal_tab(session, &terminal, window, cx);
        }
    }

    fn open_terminal_tab(
        &mut self,
        session: SessionKey,
        terminal: &Terminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = TerminalKey::new(session.server, terminal.id);
        self.panel_mut().open_tab(
            session,
            crate::model::panel::PanelTab::Terminal(terminal.id.to_string()),
        );
        self.panel_ui.close_menu();
        if let Some(entry) = self.panel_ui.terminals.entries.get(&key) {
            let handle = entry.view.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// "Terminal" in the "+" menu: make a terminal on the home runner and open its tab.
    pub(crate) fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create_terminal(None, window, cx);
    }

    /// "Terminal on <runner>" in the "+" menu: make a terminal on an executor.
    pub(crate) fn new_terminal_on(
        &mut self,
        executor: perry_protocol::executor::ExecutorInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_terminal(Some(executor), window, cx);
    }

    fn create_terminal(
        &mut self,
        executor: Option<perry_protocol::executor::ExecutorInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.panel_session(cx) else {
            return;
        };
        if self.panel_ui.terminals.creating || !self.can_edit_terminal(session, cx) {
            return;
        }
        self.panel_ui.terminals.creating = true;
        self.panel_ui.close_menu();
        let (cols, rows) = self.start_size(window, cx);
        let store = self.store(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = match &executor {
                None => store.create_terminal(session, cols, rows).await,
                Some(e) => {
                    store
                        .create_executor_terminal(session, cols, rows, e.id)
                        .await
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.panel_ui.terminals.creating = false;
                match result {
                    Ok(terminal) => {
                        this.attach_terminal(session, &terminal, cx);
                        // The open panel shows the new tab.
                        this.open_panel_for_terminal(cx);
                        this.open_terminal_tab(session, &terminal, window, cx);
                        this.refresh_terminals(session, cx);
                    }
                    Err(e) => {
                        let text = match (&e, &executor) {
                            (
                                perry_client_core::Error::Api {
                                    status: 409, code, ..
                                },
                                Some(runner),
                            ) if code == "executor_offline" => {
                                // The list was old. Load it again so that the entry goes.
                                this.refresh_runners(session, cx);
                                crate::model::runners::offline_text(&runner.name)
                            }
                            (_, Some(runner)) => {
                                format!("Cannot make a terminal on {}: {e}", runner.name)
                            }
                            _ => format!("Cannot make a terminal: {e}"),
                        };
                        this.panel_ui.terminals.overlay = Some(Overlay::Error(text));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// The size that the view of a new terminal will have (see `start_grid`).
    fn start_size(&self, window: &Window, cx: &App) -> (u16, u16) {
        let area = window.viewport_size();
        let width = f32::from(area.width);
        let panel = match crate::model::panel::PanelLayout::for_window(width) {
            crate::model::panel::PanelLayout::Docked => self.panel_width(width),
            crate::model::panel::PanelLayout::Overlay => self.panel_width(width).min(width),
            crate::model::panel::PanelLayout::FullScreen => width,
        };
        let touch = crate::views::shell::is_narrow(width) || crate::host::touch_device(cx);
        let cell = perry_terminal::cell_size(
            window,
            perry_terminal::DEFAULT_FONT.into(),
            px(perry_terminal::FONT_SIZE),
        );
        let (cols, rows) = start_grid(panel, f32::from(area.height), touch, cell);
        if size_is_valid(cols, rows) {
            (cols, rows)
        } else {
            (START_COLS, START_ROWS)
        }
    }

    /// Load the runners that the workspace of the session can use. The menu shows the online
    /// ones. The `executor_status` event keeps them current after that.
    pub(crate) fn refresh_runners(&mut self, session: SessionKey, cx: &mut Context<Self>) {
        if !matches!(
            self.store(cx).connection_status(session.server),
            Some(ConnectionStatus::Connected)
        ) {
            return;
        }
        let Some(workspace) = self
            .model
            .read(cx)
            .snapshot
            .locate(session)
            .map(|(w, _)| w.id)
        else {
            return;
        };
        let store = self.store(cx);
        cx.spawn(async move |_, _| {
            // A failure (an old server has no such call) leaves the list as it is.
            let _ = store
                .load_workspace_executors(session.server, workspace)
                .await;
        })
        .detach();
    }

    /// The online runners of the workspace of the session, sorted by name.
    pub(crate) fn online_runners(
        &self,
        session: SessionKey,
        cx: &App,
    ) -> Vec<perry_protocol::executor::ExecutorInfo> {
        let Some((workspace, _)) = self.model.read(cx).snapshot.locate(session) else {
            return Vec::new();
        };
        let all = self
            .model
            .read(cx)
            .store
            .workspace_executors(session.server, workspace.id);
        crate::model::runners::online_sorted(&all)
    }

    /// `mod+j`: show the terminal tab. Use the open terminal tab, else the first listed
    /// terminal, else make one.
    pub(crate) fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.panel_session(cx) else {
            return;
        };
        self.open_panel_for_terminal(cx);
        let tabs = self.panel().session(session).cloned().unwrap_or_default();
        let open = |t: &&crate::model::panel::PanelTab| {
            matches!(t, crate::model::panel::PanelTab::Terminal(_))
        };
        if let Some(tab) = tabs
            .active
            .iter()
            .find(open)
            .or_else(|| tabs.tabs.iter().find(open))
        {
            let tab = tab.clone();
            self.panel_mut().activate(session, &tab);
            if let crate::model::panel::PanelTab::Terminal(id) = &tab
                && let Some(key) = self.panel_ui.terminals.find(id)
                && let Some(entry) = self.panel_ui.terminals.entries.get(&key)
            {
                let handle = entry.view.focus_handle(cx);
                window.focus(&handle, cx);
            }
            cx.notify();
            return;
        }
        // Ask the server first. The cached list can be old or empty, and a second terminal
        // that nobody asked for would be wrong.
        let store = self.store(cx);
        let open_tabs = tabs.tabs.clone();
        cx.spawn_in(window, async move |this, cx| {
            let list = store.terminals(session).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.panel_session(cx) != Some(session) {
                    return;
                }
                // Another press may have opened a tab while the call ran.
                let tabs_now = this.panel().session(session).cloned().unwrap_or_default();
                if tabs_now.tabs.len() != open_tabs.len() {
                    return;
                }
                match list {
                    Ok(list) => {
                        let first = list.iter().find(|t| {
                            !t.exited
                                && !tabs_now.tabs.contains(
                                    &crate::model::panel::PanelTab::Terminal(t.id.to_string()),
                                )
                        });
                        this.panel_ui.terminals.listed.insert(session, list.clone());
                        match first.cloned() {
                            Some(first) => this.reopen_terminal(first, window, cx),
                            None => this.new_terminal(window, cx),
                        }
                    }
                    // The list failed: do not guess. The error shows in the panel.
                    Err(e) => {
                        this.panel_ui.terminals.overlay =
                            Some(Overlay::Error(format!("Cannot list the terminals: {e}")));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn open_panel_for_terminal(&mut self, cx: &mut Context<Self>) {
        if !self.panel().is_open() {
            self.set_panel_open(true, cx);
        }
    }

    /// The tab "x". A running terminal asks first. A viewer and an ended terminal close the
    /// tab on this client only.
    /// Close the close question or the error of a terminal (`Escape`). Returns `true` if one
    /// was open.
    pub(crate) fn close_terminal_question(&mut self, cx: &mut Context<Self>) -> bool {
        if self.panel_ui.terminals.overlay.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn close_tab_request(
        &mut self,
        tab: crate::model::panel::PanelTab,
        cx: &mut Context<Self>,
    ) {
        use crate::model::panel::PanelTab;
        if let PanelTab::Terminal(id) = &tab
            && let Some(key) = self.panel_ui.terminals.find(id)
        {
            let running = self
                .panel_ui
                .terminals
                .entries
                .get(&key)
                .is_some_and(|e| e.ended.is_none());
            let can_edit = self
                .panel_ui
                .terminals
                .entries
                .get(&key)
                .is_some_and(|e| self.can_edit_terminal(e.session, cx));
            if running && can_edit {
                self.panel_ui.terminals.overlay = Some(Overlay::Confirm(key));
                cx.notify();
                return;
            }
            self.drop_terminal_tab(key, cx);
            return;
        }
        if let Some(session) = self.panel_session(cx) {
            self.panel_mut().close_tab(session, &tab);
            self.forget_file_state(session, &tab, cx);
            match &tab {
                PanelTab::Delegate(delegate) => self.panel_ui.delegates.forget(*delegate),
                PanelTab::Chat(chat) => self.panel_ui.chats.forget(*chat),
                _ => {}
            }
        }
        cx.notify();
    }

    /// Remove the tab and the local state of a terminal. It does not end the shell.
    pub(crate) fn drop_terminal_tab(&mut self, key: TerminalKey, cx: &mut Context<Self>) {
        if let Some(entry) = self.panel_ui.terminals.entries.remove(&key) {
            self.store(cx).unwatch_terminal(key);
            self.panel_mut().close_tab(
                entry.session,
                &crate::model::panel::PanelTab::Terminal(key.id.to_string()),
            );
        }
        if self.panel_ui.terminals.visible == Some(key) {
            self.panel_ui.terminals.visible = None;
        }
        cx.notify();
    }

    /// The user confirmed to close a running terminal: end it on the server.
    fn close_terminal_now(&mut self, key: TerminalKey, cx: &mut Context<Self>) {
        self.panel_ui.terminals.overlay = None;
        self.close_terminal_tab(key, cx);
    }

    /// Close the tab of a terminal and end its shell. A terminal that has ended, and a user
    /// who cannot edit, close the tab on this client only. When the call fails, the tab stays
    /// and an error shows.
    pub(crate) fn close_terminal_tab(&mut self, key: TerminalKey, cx: &mut Context<Self>) {
        // The state can have changed while a question was open.
        match self.panel_ui.terminals.entries.get(&key) {
            None => {
                cx.notify();
                return;
            }
            Some(e) if e.ended.is_some() || !self.can_edit_terminal(e.session, cx) => {
                self.drop_terminal_tab(key, cx);
                return;
            }
            Some(_) => {}
        }
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = store.close_terminal(key).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => this.drop_terminal_tab(key, cx),
                    Err(e) => {
                        this.panel_ui.terminals.overlay =
                            Some(Overlay::Error(format!("Cannot close the terminal: {e}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Events of a watched terminal are ready: move them into the view.
    pub(crate) fn on_terminal_change(&mut self, key: TerminalKey, cx: &mut Context<Self>) {
        let events = self.store(cx).take_terminal_events(key);
        let Some(entry) = self.panel_ui.terminals.entries.get_mut(&key) else {
            return;
        };
        let mut close_tab = false;
        let mut resend_fit = false;
        for event in events {
            match event {
                StoreEvent::Replay {
                    data,
                    start_size,
                    resizes,
                } => {
                    // A server that sends no sizes: the view keeps the old behavior and
                    // follows its own size.
                    let sized = start_size.is_some();
                    let resizes: Vec<(usize, u16, u16)> =
                        resizes.iter().map(|r| (r.at, r.cols, r.rows)).collect();
                    entry.view.update(cx, |v, cx| {
                        v.set_shared_size(sized);
                        v.replay_sized(&data, start_size, &resizes, cx)
                    });
                    // A shell that ran before is running again for the replay: no end state.
                    entry.ended = None;
                    // A new subscribe has no fit size at the server. Send it again.
                    entry.sent = None;
                    resend_fit = true;
                }
                StoreEvent::Resize { cols, rows } => {
                    entry.view.update(cx, |v, cx| v.set_grid(cols, rows, cx));
                }
                StoreEvent::Output { data } => entry.view.update(cx, |v, cx| v.feed(&data, cx)),
                StoreEvent::Exited { code, reason } => {
                    entry.ended = Some(exit_text(code, reason));
                    // The shell ended (Ctrl-D, `exit`, or a close on another client): the
                    // tab closes. The other reasons keep the tab to show why.
                    close_tab = matches!(
                        reason,
                        TerminalExitReason::Exited | TerminalExitReason::Closed
                    );
                    let session = entry.session;
                    if let Some(list) = self.panel_ui.terminals.listed.get_mut(&session) {
                        list.retain(|t| t.id != key.id);
                    }
                    break;
                }
            }
        }
        if close_tab {
            self.drop_terminal_tab(key, cx);
        } else if resend_fit {
            self.sync_terminal_fits(cx);
        }
        cx.notify();
    }

    /// The view has input (a key, a paste, or a reply) or a new size.
    fn on_terminal_view_event(
        &mut self,
        key: TerminalKey,
        event: &TerminalEvent,
        cx: &mut Context<Self>,
    ) {
        if let TerminalEvent::Title(title) = event {
            // A program set a title: the tab shows it. An empty title keeps the old one.
            if !title.is_empty()
                && let Some(entry) = self.panel_ui.terminals.entries.get_mut(&key)
            {
                entry.title = title.clone();
                cx.notify();
            }
            return;
        }
        let Some(entry) = self.panel_ui.terminals.entries.get(&key) else {
            return;
        };
        if entry.ended.is_some() || !self.can_edit_terminal(entry.session, cx) {
            return;
        }
        let store = self.store(cx);
        match event {
            TerminalEvent::Input(bytes) => {
                for chunk in chunked(bytes) {
                    if let Err(e) = store.terminal_input(key, chunk) {
                        tracing::warn!("cannot send terminal input: {e}");
                        break;
                    }
                }
            }
            TerminalEvent::Resize { cols, rows } => {
                // The fit size of the view changed. The model keeps the size of the PTY.
                if self.panel_ui.terminals.visible == Some(key)
                    && !self.panel_ui.terminals.hidden_page
                {
                    self.send_size(key, (*cols, *rows), cx);
                }
            }
            TerminalEvent::Title(_) => {}
        }
    }

    fn send_size(&mut self, key: TerminalKey, size: (u16, u16), cx: &mut Context<Self>) {
        let (cols, rows) = (size.0.min(MAX_COLS), size.1.min(MAX_ROWS));
        if !size_is_valid(cols, rows) {
            return;
        }
        if self.store(cx).terminal_resize(key, cols, rows).is_ok()
            && let Some(entry) = self.panel_ui.terminals.entries.get_mut(&key)
        {
            entry.sent = Some(size);
        }
    }

    /// Make the server count the fit size of the one view that shows now, and only that one.
    /// A view that stopped to count tells the server with `terminal_hidden`.
    pub(crate) fn sync_terminal_fits(&mut self, cx: &mut Context<Self>) {
        let showing = self
            .panel_ui
            .terminals
            .visible
            .filter(|_| !self.panel_ui.terminals.hidden_page);
        let store = self.store(cx);
        let editable: HashSet<TerminalKey> = self
            .panel_ui
            .terminals
            .entries
            .iter()
            .filter(|(_, e)| self.can_edit_terminal(e.session, cx))
            .map(|(k, _)| *k)
            .collect();
        for (key, entry) in self.panel_ui.terminals.entries.iter_mut() {
            // A client that lost the `Edit` right does not count at the server. Forget the
            // size, so that it is sent again when the right returns.
            if (Some(*key) != showing || !editable.contains(key)) && entry.sent.take().is_some() {
                let _ = store.terminal_hidden(*key);
            }
        }
        let Some(key) = showing else {
            return;
        };
        let Some(entry) = self.panel_ui.terminals.entries.get(&key) else {
            return;
        };
        if entry.ended.is_some() || !self.can_edit_terminal(entry.session, cx) {
            return;
        }
        if let Some(fit) = entry.view.read(cx).fit_size()
            && entry.sent != Some(fit)
        {
            self.send_size(key, fit, cx);
        }
    }

    /// The panel is hidden or closed: no terminal view counts now.
    pub(crate) fn hide_terminals(&mut self, cx: &mut Context<Self>) {
        self.panel_ui.terminals.visible = None;
        self.sync_terminal_fits(cx);
    }

    /// The page became visible or hidden (the web host tells).
    pub(crate) fn on_page_visibility(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.panel_ui.terminals.hidden_page == !visible {
            return;
        }
        self.panel_ui.terminals.hidden_page = !visible;
        self.sync_terminal_fits(cx);
    }

    /// The terminal tab that shows changed. Count the view of the tab that shows now.
    fn set_visible_terminal(&mut self, key: Option<TerminalKey>, cx: &mut Context<Self>) {
        self.panel_ui.terminals.visible = key;
        self.sync_terminal_fits(cx);
    }
}

#[cfg(test)]
pub(in crate::views::panel) mod tests;
