//! The root view: sidebar (tree, merged views, servers), the session pane and the dialogs.

use crate::host::host;
use crate::model::forms::project_choices;
use crate::model::merged::{self, MergedRow};
use crate::model::snapshot::status_label;
use crate::model::tree::{NodeId, build_tree, toggle};
use crate::theme::theme;
use crate::views::dialogs::{
    AddServerDialog, ConfirmDialog, DialogEvent, ModelDialog, NewSessionDialog, RenameDialog,
};
use crate::views::session::{PaneEvent, SessionPane};
use crate::views::settings::{SettingsEvent, SettingsPane, SettingsTarget};
use crate::views::store_model::{ModelEvent, StoreModel};
use crate::widgets::{Kind, button};
use gpui::{
    AnyElement, AnyView, AppContext as _, Context, Entity, EventEmitter, FontWeight, IntoElement,
    Render, Rgba, Subscription, Window, div, prelude::*, px,
};
use perry_client_core::{ConnectionStatus, ServerId, SessionKey};
use perry_protocol::{ProjectId, SessionStatus, WorkspaceId};
use std::collections::HashSet;

const RECENT_LIMIT: usize = 50;

/// Below this window width (in logical pixels) the sidebar is a panel that the user opens and
/// closes, not a fixed column. This applies to a phone and to a narrow desktop window.
pub const NARROW_WIDTH: f32 = 700.;
/// The width of the sidebar.
const SIDEBAR_WIDTH: f32 = 300.;

/// `true` if a window of this width uses the narrow layout.
pub fn is_narrow(width: f32) -> bool {
    width < NARROW_WIDTH
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Tree,
    Active,
    Recent,
    Servers,
}

struct ModalState {
    view: AnyView,
    _subscription: Subscription,
}

/// A move to another main view. It waits for the answer when the settings pane has unsaved text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nav {
    Session(SessionKey),
    Settings(SettingsTarget),
}

enum Notice {
    Info(String),
    Error(String),
}

pub struct PerryApp {
    model: Entity<StoreModel>,
    tab: Tab,
    collapsed: HashSet<NodeId>,
    selected: Option<SessionKey>,
    pane: Option<(Entity<SessionPane>, Subscription)>,
    settings: Option<(Entity<SettingsPane>, Subscription)>,
    pending_nav: Option<Nav>,
    modal: Option<ModalState>,
    notice: Option<Notice>,
    signing_in: HashSet<ServerId>,
    confirm_remove: Option<ServerId>,
    /// The sidebar panel is open. It matters only in the narrow layout.
    sidebar_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<()> for PerryApp {}

fn status_color(status: SessionStatus, cx: &gpui::App) -> Rgba {
    let t = theme(cx);
    match status {
        SessionStatus::Running => t.ok,
        SessionStatus::WaitingUi => t.warn,
        SessionStatus::Error => t.error,
        SessionStatus::Idle | SessionStatus::Stopped => t.muted,
    }
}

fn connection_color(status: &ConnectionStatus, cx: &gpui::App) -> Rgba {
    let t = theme(cx);
    match status {
        ConnectionStatus::Connected => t.ok,
        ConnectionStatus::Connecting => t.muted,
        ConnectionStatus::Disconnected { .. } => t.error,
        ConnectionStatus::AuthRequired => t.warn,
    }
}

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
                    this.close_settings_if_gone(cx);
                }
                cx.notify();
            },
        );
        let has_servers = !model.read(cx).snapshot.servers.is_empty();
        Self {
            model,
            tab: if has_servers { Tab::Tree } else { Tab::Servers },
            collapsed: HashSet::new(),
            selected: None,
            pane: None,
            settings: None,
            pending_nav: None,
            modal: None,
            notice: None,
            signing_in: HashSet::new(),
            confirm_remove: None,
            sidebar_open: false,
            _subscriptions: vec![sub],
        }
    }

    #[cfg(test)]
    pub(crate) fn test_has_modal(&self) -> bool {
        self.modal.is_some()
    }

    /// The settings pane, if it is open.
    pub fn settings(&self) -> Option<&Entity<SettingsPane>> {
        self.settings.as_ref().map(|(p, _)| p)
    }

    /// Close the settings pane when its server or workspace is gone from the lists.
    fn close_settings_if_gone(&mut self, cx: &mut Context<Self>) {
        let Some((pane, _)) = &self.settings else {
            return;
        };
        let target = pane.read(cx).target();
        let snap = &self.model.read(cx).snapshot;
        let gone = match target {
            SettingsTarget::Global(server) => snap.server(server).is_none(),
            SettingsTarget::Workspace(server, ws) => snap
                .server(server)
                .is_none_or(|s| !s.workspaces.iter().any(|w| w.id == ws)),
        };
        if gone {
            self.settings = None;
            cx.notify();
        }
    }

    /// The session pane, if a session is open.
    pub fn pane(&self) -> Option<&Entity<SessionPane>> {
        self.pane.as_ref().map(|(p, _)| p)
    }

    fn store(&self, cx: &gpui::App) -> perry_client_core::ClientStore {
        self.model.read(cx).store.clone()
    }

    /// Go to a session or to the settings. Ask first if the settings have unsaved text.
    fn navigate(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        let leaves_settings = match (&self.settings, nav) {
            (Some((pane, _)), Nav::Settings(target)) => pane.read(cx).target() != target,
            (Some(_), Nav::Session(_)) => true,
            (None, _) => false,
        };
        let unsaved = self
            .settings
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).has_unsaved(cx));
        if leaves_settings && unsaved {
            self.pending_nav = Some(nav);
            let dialog = cx.new(|_| {
                ConfirmDialog::new(
                    "Unsaved changes",
                    "The config editor has changes that are not saved. Discard them?",
                    "Discard changes",
                )
            });
            self.show_dialog(dialog, window, cx);
            return;
        }
        self.go(nav, window, cx);
    }

    fn go(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        match nav {
            Nav::Session(key) => self.select(key, window, cx),
            Nav::Settings(target) => self.open_settings_now(target, window, cx),
        }
    }

    /// Open the settings of a workspace, or the global config of a server.
    pub fn open_settings(
        &mut self,
        target: SettingsTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Nav::Settings(target), window, cx);
    }

    fn open_settings_now(
        &mut self,
        target: SettingsTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .settings
            .as_ref()
            .is_some_and(|(p, _)| p.read(cx).target() == target)
        {
            self.close_sidebar(cx);
            return;
        }
        // Dropping the old pane closes its session view.
        self.pane = None;
        self.selected = None;
        let model = self.model.clone();
        let pane = cx.new(|cx| SettingsPane::new(model, target, window, cx));
        let sub = cx.subscribe_in(
            &pane,
            window,
            |this, _, event: &SettingsEvent, window, cx| match event {
                SettingsEvent::OpenSession(key) => this.navigate(Nav::Session(*key), window, cx),
            },
        );
        self.settings = Some((pane, sub));
        self.sidebar_open = false;
        cx.notify();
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

    #[cfg(test)]
    pub(crate) fn test_toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    /// Open a session in the main area.
    pub fn select(&mut self, key: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = false;
        if self.selected == Some(key) && self.settings.is_none() {
            cx.notify();
            return;
        }
        self.settings = None;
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
                    PaneEvent::SetModel(key) => this.open_model(*key, window, cx),
                },
            );
        self.pane = Some((pane, sub));
        self.selected = Some(key);
        cx.notify();
    }

    fn show_dialog<D>(&mut self, dialog: Entity<D>, window: &mut Window, cx: &mut Context<Self>)
    where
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
        match event {
            DialogEvent::Close => self.pending_nav = None,
            DialogEvent::Confirmed => {
                if let Some(nav) = self.pending_nav.take() {
                    // The user chose to discard the text. Close the pane at once.
                    self.settings = None;
                    self.go(nav, window, cx);
                }
            }
            DialogEvent::ServerAdded(id) => {
                self.tab = Tab::Servers;
                self.start_sign_in(*id, cx);
            }
            DialogEvent::SessionCreated(key) => {
                self.model.update(cx, |m, cx| m.refresh(cx));
                self.select(*key, window, cx);
            }
        }
        cx.notify();
    }

    fn open_add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store(cx);
        let dialog = cx.new(|cx| AddServerDialog::new(store, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    fn open_new_session(
        &mut self,
        project: Option<(ServerId, ProjectId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store(cx);
        let choices = project_choices(&self.model.read(cx).snapshot);
        let selected = project
            .and_then(|(s, p)| {
                choices
                    .iter()
                    .position(|c| c.server == s && c.project.id == p)
            })
            .or_else(|| {
                // The project of the open session, if any.
                let key = self.selected?;
                let session = self.model.read(cx).snapshot.session(key)?.clone();
                choices
                    .iter()
                    .position(|c| c.server == key.server && c.project.id == session.project_id)
            })
            .unwrap_or(0);
        let dialog = cx.new(|cx| NewSessionDialog::new(store, choices, selected, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    fn open_rename(&mut self, key: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.model.read(cx).snapshot.session(key).cloned() else {
            return;
        };
        let store = self.store(cx);
        let dialog = cx.new(|cx| RenameDialog::new(store, key, &session, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    fn open_model(&mut self, key: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store(cx);
        let dialog = cx.new(|cx| ModelDialog::new(store, key, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    fn start_sign_in(&mut self, server: ServerId, cx: &mut Context<Self>) {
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

    fn remove_server(&mut self, server: ServerId, cx: &mut Context<Self>) {
        self.confirm_remove = None;
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = store.remove_server(server).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.notice = Some(Notice::Error(format!("Cannot remove the server: {e}")));
                }
                this.model.update(cx, |m, cx| m.refresh(cx));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ---- sidebar ----

    fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let mut row = div().flex().flex_row().gap_1().px_2().pb_2();
        for (i, (tab, label)) in [
            (Tab::Tree, "Tree"),
            (Tab::Active, "Active"),
            (Tab::Recent, "Recent"),
            (Tab::Servers, "Servers"),
        ]
        .into_iter()
        .enumerate()
        {
            let on = self.tab == tab;
            row = row.child(
                div()
                    .id(("tab", i))
                    .flex_1()
                    .py_1()
                    .flex()
                    .justify_center()
                    .rounded_md()
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t.accent_bg).font_weight(FontWeight::SEMIBOLD))
                    .hover(|d| d.bg(t.hover))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    })),
            );
        }
        row.into_any_element()
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let rows = build_tree(&snap, &self.collapsed, false);
        if rows.is_empty() {
            return vec![
                div()
                    .p_3()
                    .text_color(t.muted)
                    .child("No servers yet. Open the Servers tab.")
                    .into_any_element(),
            ];
        }
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| {
                let node = row.node;
                let selected = matches!(node, NodeId::Session(k) if Some(k) == self.selected);
                let marker = if row.expandable {
                    if row.expanded { "▾" } else { "▸" }
                } else {
                    ""
                };
                let dot = row.status.map(|s| status_color(s, cx));
                let server_status = match node {
                    NodeId::Server(id) => snap.server(id).map(|s| s.status.clone()),
                    _ => None,
                };
                let project = match node {
                    NodeId::Project(s, p) => Some((s, p)),
                    _ => None,
                };
                let workspace: Option<(ServerId, WorkspaceId)> = match node {
                    NodeId::Workspace(s, w) => Some((s, w)),
                    _ => None,
                };
                div()
                    .id(("tree", i))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .pl(px(8. + 14. * row.depth as f32))
                    .pr_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(t.accent_bg))
                    .when(row.depth == 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .hover(|d| d.bg(t.hover))
                    .child(
                        div()
                            .w(px(12.))
                            .flex_none()
                            .text_color(t.muted)
                            .child(marker),
                    )
                    .when_some(dot, |d, c| {
                        d.child(div().size(px(7.)).flex_none().rounded_full().bg(c))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(row.label),
                    )
                    .when_some(server_status, |d, s| {
                        d.child(
                            div()
                                .size(px(8.))
                                .flex_none()
                                .rounded_full()
                                .bg(connection_color(&s, cx)),
                        )
                    })
                    .when_some(project, |d, (s, p)| {
                        d.child(
                            button(("newp", i), "+", Kind::Plain, cx).on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_new_session(Some((s, p)), window, cx);
                                },
                            )),
                        )
                    })
                    .when_some(workspace, |d, (s, w)| {
                        d.child(button(("wsset", i), "Settings", Kind::Plain, cx).on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_settings(SettingsTarget::Workspace(s, w), window, cx);
                            }),
                        ))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| match node {
                        NodeId::Session(key) => this.navigate(Nav::Session(key), window, cx),
                        other => {
                            toggle(&mut this.collapsed, other);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn render_merged(
        &self,
        rows: Vec<MergedRow>,
        empty: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        if rows.is_empty() {
            return vec![
                div()
                    .p_3()
                    .text_color(t.muted)
                    .child(empty.to_owned())
                    .into_any_element(),
            ];
        }
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| {
                let key = row.key;
                let selected = Some(key) == self.selected;
                div()
                    .id(("merged", i))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .when(selected, |d| d.bg(t.accent_bg))
                    .hover(|d| d.bg(t.hover))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .size(px(7.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(status_color(row.status, cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(row.title),
                            ),
                    )
                    .child(
                        div()
                            .pl(px(12.))
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .child(row.context),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.navigate(Nav::Session(key), window, cx)
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn render_servers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let single = host(cx).single_server();
        let mut out: Vec<AnyElement> = Vec::new();
        if !single {
            out.push(
                div()
                    .px_2()
                    .pb_2()
                    .child(
                        button("add-server", "+ Add server", Kind::Primary, cx).on_click(
                            cx.listener(|this, _, window, cx| this.open_add_server(window, cx)),
                        ),
                    )
                    .into_any_element(),
            );
        }
        for (i, s) in snap.servers.iter().enumerate() {
            let id = s.id;
            let signing = self.signing_in.contains(&id);
            let confirming = self.confirm_remove == Some(id);
            let needs_sign_in = matches!(s.status, ConnectionStatus::AuthRequired);
            out.push(
                div()
                    .px_2()
                    .py_2()
                    .mx_2()
                    .mb_2()
                    .rounded_md()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.raised)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .size(px(8.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(connection_color(&s.status, cx)),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(s.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .child(s.base_url.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(connection_color(&s.status, cx))
                            .child(status_label(&s.status)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_1()
                            .child(
                                button(
                                    ("signin", i),
                                    if signing { "Signing in…" } else { "Sign in" },
                                    if needs_sign_in {
                                        Kind::Primary
                                    } else {
                                        Kind::Plain
                                    },
                                    cx,
                                )
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.start_sign_in(id, cx)),
                                ),
                            )
                            .child(
                                button(("globalcfg", i), "Global config", Kind::Plain, cx)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_settings(SettingsTarget::Global(id), window, cx)
                                    })),
                            )
                            .child(
                                button(("reconnect", i), "Reconnect", Kind::Plain, cx).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.store(cx).reconnect(id);
                                    }),
                                ),
                            )
                            .when(!single, |d| {
                                d.child(
                                    button(
                                        ("remove", i),
                                        if confirming {
                                            "Confirm remove"
                                        } else {
                                            "Remove"
                                        },
                                        Kind::Danger,
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if this.confirm_remove == Some(id) {
                                                this.remove_server(id, cx);
                                            } else {
                                                this.confirm_remove = Some(id);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            }),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn render_sidebar(&self, width: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let content = match self.tab {
            Tab::Tree => self.render_tree(cx),
            Tab::Active => {
                let rows = merged::active(&snap);
                self.render_merged(rows, "No session is running.", cx)
            }
            Tab::Recent => {
                let rows = merged::recent(&snap, RECENT_LIMIT);
                self.render_merged(rows, "No sessions yet.", cx)
            }
            Tab::Servers => self.render_servers(cx),
        };
        div()
            .w(width)
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(t.panel)
            .border_r_1()
            .border_color(t.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child("Perry"),
                    )
                    .child(
                        button("new-session", "New session", Kind::Primary, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_new_session(None, window, cx)
                            }),
                        ),
                    ),
            )
            .child(self.render_tabs(cx))
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(content),
            )
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let none = self.model.read(cx).snapshot.servers.is_empty() && !host(cx).single_server();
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
                d.child(
                    button("empty-add", "Add server", Kind::Primary, cx).on_click(
                        cx.listener(|this, _, window, cx| this.open_add_server(window, cx)),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for PerryApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let viewport = window.viewport_size().width;
        let narrow = is_narrow(f32::from(viewport));
        let sidebar_width = px(SIDEBAR_WIDTH).min(viewport);
        let notice = self.notice.as_ref().map(|n| match n {
            Notice::Info(s) => (s.clone(), t.muted),
            Notice::Error(s) => (s.clone(), t.error),
        });
        let main = match (&self.settings, &self.pane) {
            (Some((settings, _)), _) => settings.clone().into_any_element(),
            (None, Some((pane, _))) => pane.clone().into_any_element(),
            (None, None) => self.render_empty(cx),
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_row()
            .font_family(crate::theme::UI_FONT)
            .text_size(px(14.))
            .text_color(t.text)
            .bg(t.bg)
            .when(!narrow, |d| {
                d.child(self.render_sidebar(px(SIDEBAR_WIDTH), cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .when(narrow, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .py_1()
                                .bg(t.panel)
                                .border_b_1()
                                .border_color(t.border)
                                .child(button("sidebar-toggle", "Menu", Kind::Plain, cx).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.sidebar_open = !this.sidebar_open;
                                        cx.notify();
                                    }),
                                ))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(16.))
                                        .child("Perry"),
                                ),
                        )
                    })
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
                                .bg(t.raised)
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
                    .child(main),
            )
            .when(narrow && self.sidebar_open, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_row()
                        .child(self.render_sidebar(sidebar_width, cx))
                        .child(
                            div()
                                .id("sidebar-scrim")
                                .flex_1()
                                .h_full()
                                .bg(gpui::hsla(0., 0., 0., 0.3))
                                .on_click(cx.listener(|this, _, _, cx| this.close_sidebar(cx))),
                        ),
                )
            })
            .children(self.modal.as_ref().map(|m| m.view.clone()))
    }
}
