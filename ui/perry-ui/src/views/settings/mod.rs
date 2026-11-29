//! The settings view (design section 5): a left navigation and one section at a time.
//!
//! - App: General (theme) and Servers (add, rename, remove, sign in, sign out). No server is needed.
//! - Workspace: General (name, runner state, recreate), Members, Projects, Schedules, Config
//!   files and Secrets.
//! - Instance (instance admins): the global config layer of the server.
//!
//! On a narrow window the navigation is a list page and a section is a second page with "Back".
//!
//! The pane reads the role of the user from the workspace (`my_role`) and the admin flag from
//! `GET /me`. It hides or disables the actions that the role does not allow (design section 7).
//! The server is the final check: its error shows if the UI was wrong.

pub mod common;
pub mod config;
pub mod members;
pub mod projects;
pub mod schedules;
pub mod secrets;
pub mod servers;

use crate::model::settings::{Caps, caps, error_text};
use crate::theme::theme;
use crate::views::store_model::StoreModel;
use crate::widgets::{Kind, button};
use common::{Ctx, Flash, SectionEvent, choice, muted, spawn_op};
use config::ConfigView;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FontWeight, IntoElement, Render,
    Subscription, Window, div, prelude::*, px,
};
use members::MembersView;
use perry_client_core::{ConfigTarget, ServerId, SessionKey};
use perry_protocol::{Role, Workspace, WorkspaceId};
use projects::ProjectsView;
use schedules::SchedulesView;
use secrets::SecretsView;
use servers::ServersView;

/// What the settings pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTarget {
    /// The app settings only. No server is needed.
    App,
    /// The settings of one workspace (and the app settings).
    Workspace(ServerId, WorkspaceId),
    /// The global config layer of one server (instance admins), and the app settings.
    Global(ServerId),
}

impl SettingsTarget {
    /// The server of the target, if it has one.
    pub fn server(self) -> Option<ServerId> {
        match self {
            SettingsTarget::App => None,
            SettingsTarget::Workspace(s, _) | SettingsTarget::Global(s) => Some(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsEvent {
    OpenSession(SessionKey),
    /// The user wants the "Add server" dialog.
    AddServer,
    /// Open other settings (the shell applies the unsaved-text guard).
    Open(SettingsTarget, Option<Section>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// App > General: the theme.
    AppGeneral,
    /// App > Servers.
    Servers,
    /// Workspace > General: name, runner state, recreate.
    WorkspaceGeneral,
    Members,
    Projects,
    Schedules,
    Config,
    Secrets,
    /// Instance > Global config (instance admins).
    GlobalConfig,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::AppGeneral | Section::WorkspaceGeneral => "General",
            Section::Servers => "Servers",
            Section::Members => "Members",
            Section::Projects => "Projects",
            Section::Schedules => "Schedules",
            Section::Config => "Config files",
            Section::Secrets => "Secrets",
            Section::GlobalConfig => "Global config",
        }
    }

    fn is_app(self) -> bool {
        matches!(self, Section::AppGeneral | Section::Servers)
    }
}

/// One group of the navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavGroup {
    pub title: String,
    pub items: Vec<Section>,
}

pub struct SettingsPane {
    model: Entity<StoreModel>,
    target: SettingsTarget,
    /// The server of the target. `None` for the app settings.
    ctx: Option<Ctx>,
    /// `None` until `GET /me` answers (and for the app settings, which do not ask).
    is_admin: Option<bool>,
    me_error: Option<String>,
    section: Section,
    /// In the narrow layout: the navigation list is the page that shows.
    show_list: bool,
    servers: Option<Entity<ServersView>>,
    members: Option<Entity<MembersView>>,
    projects: Option<Entity<ProjectsView>>,
    schedules: Option<Entity<SchedulesView>>,
    /// The config files of the workspace.
    config: Option<Entity<ConfigView>>,
    /// The global config layer.
    global: Option<Entity<ConfigView>>,
    secrets: Option<Entity<SecretsView>>,
    flash: Option<Flash>,
    recreating: bool,
    confirm_recreate: bool,
    /// The connection count of the server at the last change. A new connection (after a
    /// sign-in) asks `GET /me` again, because the user can be another one.
    seen_connections: u64,
    _subs: Vec<Subscription>,
    child_subs: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsPane {}

impl SettingsPane {
    pub fn new(
        model: Entity<StoreModel>,
        target: SettingsTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = model.read(cx).store.clone();
        let mut pane = Self {
            ctx: target.server().map(|server| Ctx { store, server }),
            is_admin: None,
            me_error: None,
            section: match target {
                SettingsTarget::App => Section::AppGeneral,
                SettingsTarget::Workspace(..) => Section::WorkspaceGeneral,
                SettingsTarget::Global(_) => Section::GlobalConfig,
            },
            show_list: true,
            servers: None,
            members: None,
            projects: None,
            schedules: None,
            config: None,
            global: None,
            secrets: None,
            flash: None,
            recreating: false,
            confirm_recreate: false,
            seen_connections: 0,
            _subs: vec![cx.observe_in(&model, window, |this, _, window, cx| {
                this.retarget_if_gone(window, cx);
                this.refresh_me_on_connect(window, cx);
                this.push_caps(window, cx);
                cx.notify();
            })],
            child_subs: Vec::new(),
            model,
            target,
        };
        pane.seen_connections = pane.server_connections(cx);
        pane.ask_me(window, cx);
        pane.ensure_section(window, cx);
        pane
    }

    /// The connection count of the target server (0 without a server).
    fn server_connections(&self, cx: &gpui::App) -> u64 {
        self.target
            .server()
            .and_then(|s| {
                self.model
                    .read(cx)
                    .snapshot
                    .server(s)
                    .map(|s| s.connections)
            })
            .unwrap_or(0)
    }

    /// After a sign-in or a reconnect the user can be another one: ask `GET /me` again. The
    /// connection count tells about a new connection also when two snapshots both say
    /// `Connected`.
    fn refresh_me_on_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connections = self.server_connections(cx);
        if connections > self.seen_connections {
            self.ask_me(window, cx);
        }
        self.seen_connections = connections;
    }

    /// Ask the server who the user is. The app settings have no server and do not ask.
    fn ask_me(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ctx) = &self.ctx else {
            return;
        };
        let (store, server) = (ctx.store.clone(), ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.me(server).await.map(|user| (server, user)) },
            move |this, result, window, cx| {
                // The answer of an old target does not count.
                if this.ctx.as_ref().map(|c| c.server) != Some(server) {
                    return;
                }
                match result {
                    Ok((_, user)) => {
                        this.is_admin = Some(user.is_admin);
                        this.me_error = None;
                    }
                    Err(e) => {
                        // Without the answer the pane acts as for a user who is not an admin.
                        this.is_admin = Some(false);
                        this.me_error = Some(error_text(&e));
                    }
                }
                this.after_me(window, cx);
            },
        );
    }

    pub fn target(&self) -> SettingsTarget {
        self.target
    }

    pub fn section(&self) -> Section {
        self.section
    }

    fn workspace(&self, cx: &gpui::App) -> Option<Workspace> {
        let SettingsTarget::Workspace(server, ws) = self.target else {
            return None;
        };
        self.model
            .read(cx)
            .snapshot
            .server(server)?
            .workspaces
            .iter()
            .find(|w| w.id == ws)
            .cloned()
    }

    /// What the user can do now.
    pub fn caps(&self, cx: &gpui::App) -> Caps {
        match self.workspace(cx) {
            Some(ws) => caps(&ws, self.is_admin.unwrap_or(false)),
            None => Caps::NONE,
        }
    }

    /// `true` if the config editor has text that is not saved.
    pub fn has_unsaved(&self, cx: &gpui::App) -> bool {
        [&self.config, &self.global]
            .into_iter()
            .flatten()
            .any(|c| c.read(cx).is_dirty(cx))
    }

    /// The navigation: App always, the workspace of the target, and the instance group for an
    /// instance admin.
    pub fn nav_groups(&self, cx: &gpui::App) -> Vec<NavGroup> {
        let mut groups = vec![NavGroup {
            title: "App".to_owned(),
            items: vec![Section::AppGeneral, Section::Servers],
        }];
        if let Some(ws) = self.workspace(cx) {
            let mut items = vec![
                Section::WorkspaceGeneral,
                Section::Members,
                Section::Projects,
                Section::Schedules,
                Section::Config,
            ];
            if self.caps(cx).manage_secrets {
                items.push(Section::Secrets);
            }
            groups.push(NavGroup {
                title: ws.name,
                items,
            });
        }
        if self.target.server().is_some() && self.is_admin == Some(true) {
            groups.push(NavGroup {
                title: "Instance".to_owned(),
                items: vec![Section::GlobalConfig],
            });
        }
        groups
    }

    /// `true` if the user can open the section now.
    fn allowed(&self, section: Section, cx: &gpui::App) -> bool {
        if section.is_app() {
            return true;
        }
        if section == Section::GlobalConfig {
            return self.target.server().is_some() && self.is_admin != Some(false);
        }
        self.workspace(cx).is_some()
            && (section != Section::Secrets || self.caps(cx).manage_secrets)
    }

    /// The server or the workspace of the target is gone (the user removed the server): fall
    /// back to the app settings.
    fn retarget_if_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snap = &self.model.read(cx).snapshot;
        let gone = match self.target {
            SettingsTarget::App => false,
            SettingsTarget::Global(server) => snap.server(server).is_none(),
            SettingsTarget::Workspace(server, ws) => snap
                .server(server)
                .is_none_or(|s| !s.workspaces.iter().any(|w| w.id == ws)),
        };
        if !gone {
            return;
        }
        self.target = SettingsTarget::App;
        self.ctx = None;
        self.is_admin = None;
        self.me_error = None;
        self.servers = None;
        self.members = None;
        self.projects = None;
        self.schedules = None;
        self.config = None;
        self.global = None;
        self.secrets = None;
        self.child_subs.clear();
        self.recreating = false;
        self.confirm_recreate = false;
        if !self.section.is_app() {
            self.section = Section::AppGeneral;
        }
        self.ensure_section(window, cx);
    }

    fn after_me(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_section(window, cx);
        self.push_caps(window, cx);
        cx.notify();
    }

    fn push_caps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let caps = self.caps(cx);
        let write = caps.manage_content;
        if let Some(v) = &self.members {
            v.update(cx, |v, cx| v.set_caps(caps, cx));
        }
        if let Some(v) = &self.projects {
            v.update(cx, |v, cx| v.set_caps(caps, cx));
        }
        if let Some(v) = &self.schedules {
            v.update(cx, |v, cx| v.set_caps(caps, cx));
        }
        if let Some(v) = &self.config {
            v.update(cx, |v, cx| v.set_can_write(write, cx));
        }
        if let Some(v) = &self.global {
            let admin = self.is_admin == Some(true);
            v.update(cx, |v, cx| v.set_can_write(admin, cx));
        }
        if let Some(v) = &self.secrets {
            v.update(cx, |v, cx| v.set_caps(caps, window, cx));
        }
        // The secrets page goes away when the role loses the right.
        if self.section == Section::Secrets && !caps.manage_secrets {
            self.section = Section::WorkspaceGeneral;
        }
    }

    fn forward(&mut self, event: &SectionEvent, cx: &mut Context<Self>) {
        match event {
            SectionEvent::Flash(flash) => {
                self.flash = Some(flash.clone());
                cx.notify();
            }
            SectionEvent::OpenSession(key) => cx.emit(SettingsEvent::OpenSession(*key)),
            SectionEvent::AddServer => cx.emit(SettingsEvent::AddServer),
            SectionEvent::OpenSettings(target, section) => {
                cx.emit(SettingsEvent::Open(*target, *section))
            }
        }
    }

    /// Build the view of the open section if it does not exist.
    fn ensure_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.ctx.clone();
        let caps = self.caps(cx);
        let ws = match self.target {
            SettingsTarget::Workspace(_, ws) => Some(ws),
            _ => None,
        };
        match (self.section, ctx, ws) {
            (Section::Servers, _, _) if self.servers.is_none() => {
                let model = self.model.clone();
                let view = cx.new(|cx| ServersView::new(model, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.servers = Some(view);
            }
            (Section::Members, Some(ctx), Some(ws)) if self.members.is_none() => {
                let view = cx.new(|cx| MembersView::new(ctx, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.members = Some(view);
            }
            (Section::Projects, Some(ctx), Some(ws)) if self.projects.is_none() => {
                let model = self.model.clone();
                let view = cx.new(|cx| ProjectsView::new(ctx, model, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.projects = Some(view);
            }
            (Section::Schedules, Some(ctx), Some(ws)) if self.schedules.is_none() => {
                let model = self.model.clone();
                let view = cx.new(|cx| SchedulesView::new(ctx, model, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.schedules = Some(view);
            }
            (Section::Config, Some(ctx), Some(ws)) if self.config.is_none() => {
                let write = caps.manage_content;
                let view = cx
                    .new(|cx| ConfigView::new(ctx, ConfigTarget::Workspace(ws), write, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.config = Some(view);
            }
            (Section::Secrets, Some(ctx), Some(ws))
                if self.secrets.is_none() && caps.manage_secrets =>
            {
                let view = cx.new(|cx| SecretsView::new(ctx, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.secrets = Some(view);
            }
            // The global layer needs an admin. Do not ask the server for a non-admin.
            (Section::GlobalConfig, Some(ctx), _)
                if self.global.is_none() && self.is_admin == Some(true) =>
            {
                let view =
                    cx.new(|cx| ConfigView::new(ctx, ConfigTarget::Global, true, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.global = Some(view);
            }
            _ => {}
        }
    }

    /// Open a section of the navigation. A section that the user cannot open is ignored.
    pub fn show_section(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        if !self.allowed(section, cx) {
            return;
        }
        // A secret value that the user typed does not stay when the user leaves the section.
        if self.section == Section::Secrets
            && section != Section::Secrets
            && let Some(v) = &self.secrets
        {
            v.update(cx, |v, cx| v.clear_value(window, cx));
        }
        self.section = section;
        self.show_list = false;
        self.ensure_section(window, cx);
        self.push_caps(window, cx);
        cx.notify();
    }

    /// In the narrow layout: go from a section back to the navigation list.
    pub fn back_to_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.section == Section::Secrets
            && let Some(v) = &self.secrets
        {
            v.update(cx, |v, cx| v.clear_value(window, cx));
        }
        self.show_list = true;
        cx.notify();
    }

    /// Replace the runner container (instance admins). Two presses: ask, then do it.
    fn recreate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let SettingsTarget::Workspace(server, ws) = self.target else {
            return;
        };
        if self.is_admin != Some(true) || self.recreating {
            return;
        }
        if !self.confirm_recreate {
            self.confirm_recreate = true;
            cx.notify();
            return;
        }
        self.confirm_recreate = false;
        self.recreating = true;
        let store = self.model.read(cx).store.clone();
        spawn_op(
            window,
            cx,
            async move { store.recreate_runner(server, ws).await },
            |this, result, _, cx| {
                this.recreating = false;
                this.flash = Some(match result {
                    Ok(_) => Flash::Info("The runner is recreated.".to_owned()),
                    Err(e) => {
                        Flash::Error(format!("Cannot recreate the runner: {}", error_text(&e)))
                    }
                });
                cx.notify();
            },
        );
        cx.notify();
    }

    fn page_title(&self, cx: &gpui::App) -> String {
        let group = if self.section.is_app() {
            "App".to_owned()
        } else if self.section == Section::GlobalConfig {
            "Instance".to_owned()
        } else {
            self.workspace(cx)
                .map_or_else(|| "Workspace".to_owned(), |w| w.name)
        };
        format!("{group} · {}", self.section.label())
    }

    fn render_nav(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let mut list = div().flex().flex_col().gap_px().px_2().py_2();
        let mut index = 0usize;
        for group in self.nav_groups(cx) {
            list = list.child(
                div()
                    .px_2()
                    .pt_3()
                    .pb_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.muted)
                    .child(group.title),
            );
            for section in group.items {
                let active = !narrow && self.section == section;
                list = list.child(
                    div()
                        .id(("settings-nav", index))
                        .h(px(32.))
                        .px_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .rounded_md()
                        .cursor_pointer()
                        .text_size(px(14.))
                        .text_color(if active { t.text } else { t.secondary })
                        .when(active, |d| d.bg(t.active))
                        .hover(|d| d.bg(t.hover))
                        .child(section.label())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_section(section, window, cx)
                        })),
                );
                index += 1;
            }
        }
        div()
            .id("settings-nav")
            .flex_none()
            .h_full()
            .bg(t.sidebar)
            .when(narrow, |d| d.w_full())
            .when(!narrow, |d| {
                d.w(px(common::NAV_WIDTH))
                    .border_r_1()
                    .border_color(t.border)
            })
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }

    fn render_header(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        div()
            .flex_none()
            .h(px(48.))
            .px_4()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(t.border)
            .when(narrow, |d| {
                d.child(
                    div()
                        .id("settings-list-back")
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
                        .child(crate::widgets::icon("arrow-left", t.secondary))
                        .child("Back")
                        .on_click(cx.listener(|this, _, window, cx| this.back_to_list(window, cx))),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.page_title(cx)),
            )
            .into_any_element()
    }

    fn render_flash(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = theme(cx).clone();
        let (text, color) = match self.flash.as_ref()? {
            Flash::Info(s) => (s.clone(), t.ok),
            Flash::Warn(s) => (s.clone(), t.warn),
            Flash::Error(s) => (s.clone(), t.error),
        };
        Some(
            div()
                .mx_4()
                .mt_2()
                .px_3()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(color)
                .bg(t.card)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .text_size(px(12.))
                .text_color(color)
                .child(div().flex_1().child(text))
                .child(
                    button("dismiss-flash", "Dismiss", Kind::Plain, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.flash = None;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    fn render_app_general(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let current = crate::theme::choice(cx);
        let mut options = common::button_row();
        for (i, option) in crate::theme::ThemeChoice::ALL.into_iter().enumerate() {
            options = options.child(
                choice(("theme-choice", i), option.label(), current == option, cx).on_click(
                    cx.listener(move |_, _, window, cx| {
                        crate::views::set_theme_choice(option, window, cx);
                    }),
                ),
            );
        }
        let row = common::settings_row(
            "Theme",
            Some(muted("Light, dark, or the setting of your device.", cx).into_any_element()),
            options,
            stack,
        );
        common::section_card("Appearance", vec![row.into_any_element()], cx).into_any_element()
    }

    fn render_workspace_general(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let Some(ws) = self.workspace(cx) else {
            return muted("This workspace is not available.", cx).into_any_element();
        };
        let (state, color) = match ws.runner_state {
            perry_protocol::RunnerState::Running => ("Running", t.ok),
            perry_protocol::RunnerState::Starting => ("Starting", t.warn),
            perry_protocol::RunnerState::Stopped => ("Stopped", t.muted),
            perry_protocol::RunnerState::Error => ("Error", t.error),
        };
        let value = |text: String| div().text_size(px(14.)).child(text);
        let role = match ws.my_role {
            Some(Role::Owner) => "Owner",
            Some(Role::Editor) => "Editor",
            Some(Role::Viewer) => "Viewer",
            None => "Not a member",
        };
        let role = if self.is_admin == Some(true) {
            format!("{role} · instance admin")
        } else {
            role.to_owned()
        };
        let mut rows = vec![
            common::settings_row("Name", None, value(ws.name.clone()), stack).into_any_element(),
            common::settings_row("Your role", None, value(role), stack).into_any_element(),
            common::settings_row(
                "Runner",
                (ws.runner_image.is_some() || image_outdated_text(&ws).is_some()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(
                            ws.runner_image
                                .clone()
                                .map(|i| muted(format!("Image: {i}"), cx).into_any_element()),
                        )
                        .children(image_outdated_text(&ws).map(|text| {
                            div()
                                .id("runner-image-outdated")
                                .text_size(px(13.))
                                .text_color(t.warn)
                                .child(text)
                                .into_any_element()
                        }))
                        .into_any_element()
                }),
                div().text_size(px(14.)).text_color(color).child(state),
                stack,
            )
            .into_any_element(),
        ];
        if self.is_admin == Some(true) {
            let label = if self.recreating {
                "Recreating…"
            } else if self.confirm_recreate {
                "Confirm recreate"
            } else {
                "Recreate runner"
            };
            rows.push(
                common::settings_row(
                    "Recreate runner",
                    Some(
                        muted(
                            "Replace the runner container with a new one from the current image. The files stay. Running sessions end.",
                            cx,
                        )
                        .into_any_element(),
                    ),
                    button("recreate-runner", label, Kind::Danger, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.recreate(window, cx))),
                    stack,
                )
                .into_any_element(),
            );
        }
        common::section_card("Workspace", rows, cx).into_any_element()
    }

    fn render_body(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let loading = |cx: &mut Context<Self>| muted("Loading…", cx).into_any_element();
        match self.section {
            Section::AppGeneral => self.render_app_general(stack, cx),
            Section::Servers => self
                .servers
                .clone()
                .map_or_else(|| loading(cx), IntoElement::into_any_element),
            Section::GlobalConfig => match (self.is_admin, &self.global) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted(
                    "Only instance admins can read or change the global config.",
                    cx,
                )
                .into_any_element(),
                (None, _) => loading(cx),
            },
            section => {
                if self.workspace(cx).is_none() {
                    return muted("This workspace is not available.", cx).into_any_element();
                }
                match section {
                    Section::WorkspaceGeneral => {
                        return self.render_workspace_general(stack, cx);
                    }
                    Section::Members => self.members.clone().map(IntoElement::into_any_element),
                    Section::Projects => self.projects.clone().map(IntoElement::into_any_element),
                    Section::Schedules => self.schedules.clone().map(IntoElement::into_any_element),
                    Section::Config => self.config.clone().map(IntoElement::into_any_element),
                    Section::Secrets => self.secrets.clone().map(IntoElement::into_any_element),
                    _ => None,
                }
                .unwrap_or_else(|| loading(cx))
            }
        }
    }
}

impl Render for SettingsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let narrow = crate::views::shell::is_narrow(f32::from(window.viewport_size().width));
        let stack = common::rows_stack(window);
        let root = div().size_full().flex().flex_row().bg(t.bg);
        if narrow && self.show_list {
            return root
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .h(px(48.))
                        .px_4()
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(t.border)
                        .font_weight(FontWeight::MEDIUM)
                        .child("Settings"),
                )
                .child(div().flex_1().min_h_0().child(self.render_nav(true, cx)));
        }
        let me_error = self.me_error.clone();
        let body = self.render_body(stack, cx);
        root.when(!narrow, |d| d.child(self.render_nav(false, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.render_header(narrow, cx))
                    .children(self.render_flash(cx))
                    .children(me_error.map(|e| {
                        div()
                            .px_4()
                            .pt_2()
                            .text_size(px(12.))
                            .text_color(t.warn)
                            .child(format!("Could not read your account: {e}"))
                    }))
                    .child(
                        div()
                            .id("settings-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .mx_auto()
                                    .w_full()
                                    .max_w(px(common::COLUMN_WIDTH))
                                    .px_4()
                                    .py_4()
                                    .child(body),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl SettingsPane {
    pub(crate) fn test_servers(&self) -> Option<Entity<ServersView>> {
        self.servers.clone()
    }
    pub(crate) fn test_members(&self) -> Option<Entity<MembersView>> {
        self.members.clone()
    }
    pub(crate) fn test_projects(&self) -> Option<Entity<ProjectsView>> {
        self.projects.clone()
    }
    pub(crate) fn test_schedules(&self) -> Option<Entity<SchedulesView>> {
        self.schedules.clone()
    }
    pub(crate) fn test_config(&self) -> Option<Entity<ConfigView>> {
        self.config.clone()
    }
    pub(crate) fn test_global(&self) -> Option<Entity<ConfigView>> {
        self.global.clone()
    }
    pub(crate) fn test_secrets(&self) -> Option<Entity<SecretsView>> {
        self.secrets.clone()
    }
    pub(crate) fn test_flash(&self) -> Option<Flash> {
        self.flash.clone()
    }
    pub(crate) fn test_admin(&self) -> Option<bool> {
        self.is_admin
    }
    pub(crate) fn test_show_list(&self) -> bool {
        self.show_list
    }
    pub(crate) fn test_recreate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recreate(window, cx);
    }
}

/// The note of the runner row when the server says that the runner image is old.
pub(crate) fn image_outdated_text(ws: &perry_protocol::Workspace) -> Option<&'static str> {
    (ws.runner_image_outdated == Some(true)).then_some("Runner image is out of date")
}
