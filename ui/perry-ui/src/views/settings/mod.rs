//! The settings view (design section 5): a left navigation and one section at a time.
//!
//! - App: General (theme) and Servers (add, rename, remove, sign in, sign out). No server is needed.
//! - Workspace: General (name, rename, archive, runner state, recreate), Members, Projects,
//!   Schedules, Config files and Secrets.
//! - Instance (instance admins): the global config layer of the server.
//!
//! The groups are in this order: the workspace, the instance, the app. A workspace switcher sits
//! at the top of the navigation. It is the widget of the sidebar (`views/workspace_switcher.rs`).
//! A pick opens the settings of the other workspace and keeps the section when it exists there.
//!
//! On a narrow window the navigation is a list page and a section is a second page with "Back".
//!
//! The pane reads the role of the user from the workspace (`my_role`) and the admin flag from
//! `GET /me`. It hides or disables the actions that the role does not allow (design section 7).
//! The server is the final check: its error shows if the UI was wrong.

pub mod common;
pub mod config;
pub mod dotfiles;
pub mod env;
pub mod extensions;
pub mod members;
pub mod pi_settings;
pub mod projects;
pub mod providers;
pub mod runners;
pub mod schedules;
pub mod secrets;
pub mod servers;
pub mod ssh_keys;
pub mod updates;
pub mod workspace_links;

use crate::model::mailbox::WorkspaceKey;
use crate::model::settings::{Caps, OverrideField, build_override_request, caps, error_text};
use crate::theme::{CODE_FONT, theme};
use crate::views::store_model::StoreModel;
use crate::views::workspace_switcher::{
    SwitcherAction, SwitcherView, switcher_button, switcher_popover,
};
use crate::widgets::input::{Submitted, focus_input};
use crate::widgets::{Kind, TextInput, button};
use common::{Ctx, Flash, SectionEvent, choice, muted, spawn_op};
use config::ConfigView;
use dotfiles::DotfilesView;
use env::{EnvLevel, EnvView};
use extensions::ExtensionsView;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FontWeight, IntoElement, Render,
    Subscription, Window, div, prelude::*, px,
};
use members::MembersView;
use perry_client_core::http::{DotfileLevel, SshKeyLevel};
use perry_client_core::{ConfigTarget, ServerId, SessionKey};
use perry_protocol::rest::UpdateWorkspaceRequest;
use perry_protocol::{Role, Workspace, WorkspaceId};
use pi_settings::{PiScope, PiSettingsView};
use projects::ProjectsView;
use providers::ProvidersView;
use runners::RunnersView;
use schedules::SchedulesView;
use secrets::SecretsView;
use servers::ServersView;
use ssh_keys::SshKeysView;
use updates::UpdatesView;
use workspace_links::WorkspaceLinksView;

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
    /// The user wants the "New workspace" dialog for a server.
    NewWorkspace(ServerId),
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
    /// Workspace > Linked workspaces (WI-144).
    LinkedWorkspaces,
    Projects,
    Schedules,
    /// Workspace > Pi settings: the form of the workspace layer (WI-058).
    PiSettings,
    /// Workspace > Model providers: the custom providers of the workspace `models.json` (WI-139).
    ModelProviders,
    /// Workspace > Extensions: packages and extension options of the workspace layer (WI-059).
    Extensions,
    Config,
    /// Workspace > Environment: the environment variables of the workspace (WI-150).
    Environment,
    Secrets,
    /// Workspace > SSH keys (WI-165). Members read. Owners and admins write.
    SshKeys,
    /// Instance > SSH keys (instance admins, WI-165).
    GlobalSshKeys,
    /// Workspace > Dotfiles (owners and admins read and write, WI-167).
    Dotfiles,
    /// Instance > Dotfiles (instance admins, WI-167).
    GlobalDotfiles,
    /// Account > SSH keys: the keys of the signed-in user on the server of the target (WI-165).
    AccountSshKeys,
    /// Instance > Pi settings: the form of the global layer (instance admins).
    GlobalPiSettings,
    /// Instance > Model providers: the custom providers of the global `models.json` (WI-139).
    GlobalModelProviders,
    /// Instance > Extensions: packages and extension options of the global layer (WI-059).
    GlobalExtensions,
    /// Instance > Config files, the global layer (instance admins).
    GlobalConfig,
    /// Instance > Environment: the environment variables of the instance (WI-150).
    GlobalEnvironment,
    /// Instance > Runners: the executors of the instance (instance admins, WI-091).
    GlobalRunners,
    /// Instance > Updates: the self-update of the stack (instance admins, WI-114).
    GlobalUpdates,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::AppGeneral | Section::WorkspaceGeneral => "General",
            Section::Servers => "Servers",
            Section::Members => "Members",
            Section::LinkedWorkspaces => "Linked workspaces",
            Section::Projects => "Projects",
            Section::Schedules => "Schedules",
            Section::PiSettings | Section::GlobalPiSettings => "Pi settings",
            Section::ModelProviders | Section::GlobalModelProviders => "Model providers",
            Section::Extensions | Section::GlobalExtensions => "Extensions",
            Section::Config => "Config files",
            Section::Environment | Section::GlobalEnvironment => "Environment",
            Section::Secrets => "Secrets",
            Section::SshKeys | Section::GlobalSshKeys | Section::AccountSshKeys => "SSH keys",
            Section::Dotfiles | Section::GlobalDotfiles => "Dotfiles",
            Section::GlobalConfig => "Config files",
            Section::GlobalRunners => "Executors",
            Section::GlobalUpdates => "Updates",
        }
    }

    /// A section of the Instance group.
    fn is_global(self) -> bool {
        matches!(
            self,
            Section::GlobalConfig
                | Section::GlobalPiSettings
                | Section::GlobalModelProviders
                | Section::GlobalExtensions
                | Section::GlobalEnvironment
                | Section::GlobalSshKeys
                | Section::GlobalDotfiles
                | Section::GlobalRunners
                | Section::GlobalUpdates
        )
    }

    /// A section of the Account group (the signed-in user on one server).
    fn is_account(self) -> bool {
        matches!(self, Section::AccountSshKeys)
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
    /// The build id of the server (`GET /version`). `None` until it answers, or for an old
    /// server. The Instance pages show it.
    server_build: Option<String>,
    section: Section,
    /// In the narrow layout: the navigation list is the page that shows.
    show_list: bool,
    servers: Option<Entity<ServersView>>,
    members: Option<Entity<MembersView>>,
    links: Option<Entity<WorkspaceLinksView>>,
    projects: Option<Entity<ProjectsView>>,
    schedules: Option<Entity<SchedulesView>>,
    /// The config files of the workspace.
    config: Option<Entity<ConfigView>>,
    /// The global config layer.
    global: Option<Entity<ConfigView>>,
    /// The pi settings form of the workspace layer and of the global layer.
    pi: Option<Entity<PiSettingsView>>,
    global_pi: Option<Entity<PiSettingsView>>,
    /// The Model providers page of the workspace layer and of the global layer (WI-139).
    providers: Option<Entity<ProvidersView>>,
    global_providers: Option<Entity<ProvidersView>>,
    /// The Extensions page of the workspace layer and of the global layer (WI-059).
    ext: Option<Entity<ExtensionsView>>,
    global_ext: Option<Entity<ExtensionsView>>,
    /// The Runners page of the Instance group (WI-091).
    runners: Option<Entity<RunnersView>>,
    /// The Updates page of the Instance group (WI-114).
    updates: Option<Entity<UpdatesView>>,
    secrets: Option<Entity<SecretsView>>,
    /// The SSH keys pages of the workspace, of the instance and of the account (WI-165).
    ssh: Option<Entity<SshKeysView>>,
    global_ssh: Option<Entity<SshKeysView>>,
    account_ssh: Option<Entity<SshKeysView>>,
    /// The Environment page of the workspace and of the instance (WI-150).
    env: Option<Entity<EnvView>>,
    global_env: Option<Entity<EnvView>>,
    /// The Dotfiles pages of the workspace and of the instance (WI-167).
    dotfiles: Option<Entity<DotfilesView>>,
    global_dotfiles: Option<Entity<DotfilesView>>,
    flash: Option<Flash>,
    /// The workspace switcher popover in the navigation.
    switcher_open: bool,
    switcher_filter: Entity<TextInput>,
    switcher_focus: gpui::FocusHandle,
    /// The new name that the user types in Workspace > General.
    renaming: Option<(Entity<TextInput>, Subscription)>,
    /// The image or limit that an instance admin edits in Workspace > General.
    editing_override: Option<(OverrideField, Entity<TextInput>, Subscription)>,
    confirm_archive: bool,
    archiving: bool,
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
        let switcher_filter =
            cx.new(|cx| TextInput::single_line("Filter workspaces", cx).clearable());
        let filter_sub = cx.observe(&switcher_filter, |_, _, cx| cx.notify());
        let mut pane = Self {
            ctx: target.server().map(|server| Ctx { store, server }),
            is_admin: None,
            me_error: None,
            server_build: None,
            section: match target {
                SettingsTarget::App => Section::AppGeneral,
                SettingsTarget::Workspace(..) => Section::WorkspaceGeneral,
                SettingsTarget::Global(_) => Section::GlobalConfig,
            },
            show_list: true,
            servers: None,
            members: None,
            links: None,
            projects: None,
            schedules: None,
            config: None,
            global: None,
            pi: None,
            global_pi: None,
            providers: None,
            global_providers: None,
            ext: None,
            global_ext: None,
            runners: None,
            updates: None,
            secrets: None,
            ssh: None,
            global_ssh: None,
            account_ssh: None,
            env: None,
            global_env: None,
            dotfiles: None,
            global_dotfiles: None,
            flash: None,
            switcher_open: false,
            switcher_filter,
            switcher_focus: cx.focus_handle(),
            renaming: None,
            editing_override: None,
            confirm_archive: false,
            archiving: false,
            recreating: false,
            confirm_recreate: false,
            seen_connections: 0,
            _subs: vec![
                cx.observe_in(&model, window, |this, _, window, cx| {
                    this.retarget_if_gone(window, cx);
                    this.refresh_me_on_connect(window, cx);
                    this.push_caps(window, cx);
                    cx.notify();
                }),
                filter_sub,
            ],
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
            async move {
                // A failed version call only hides the build id.
                let build = store.server_build(server).await.ok().flatten();
                store.me(server).await.map(|user| (server, user, build))
            },
            move |this, result, window, cx| {
                // The answer of an old target does not count.
                if this.ctx.as_ref().map(|c| c.server) != Some(server) {
                    return;
                }
                match result {
                    Ok((_, user, build)) => {
                        this.server_build = build;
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
            || [&self.pi, &self.global_pi]
                .into_iter()
                .flatten()
                .any(|c| c.read(cx).is_dirty(cx))
            || [&self.providers, &self.global_providers]
                .into_iter()
                .flatten()
                .any(|c| c.read(cx).is_dirty(cx))
            || [&self.ext, &self.global_ext]
                .into_iter()
                .flatten()
                .any(|c| c.read(cx).is_dirty(cx))
            || [&self.env, &self.global_env]
                .into_iter()
                .flatten()
                .any(|c| c.read(cx).is_dirty(cx))
            || [&self.dotfiles, &self.global_dotfiles]
                .into_iter()
                .flatten()
                .any(|c| c.read(cx).is_dirty(cx))
    }

    /// The navigation, in this order: the workspace of the target, the instance group for an
    /// instance admin, and the app. With no workspace in the target, the workspace group has no
    /// items (the pane shows "No workspace. Make a workspace.") as long as a server exists.
    pub fn nav_groups(&self, cx: &gpui::App) -> Vec<NavGroup> {
        let mut groups = Vec::new();
        if let Some(ws) = self.workspace(cx) {
            let mut items = vec![
                Section::WorkspaceGeneral,
                Section::Members,
                Section::LinkedWorkspaces,
                Section::Projects,
                Section::Schedules,
            ];
            // The page needs the right to change the config files.
            if self.caps(cx).manage_content {
                items.push(Section::PiSettings);
                items.push(Section::ModelProviders);
            }
            items.push(Section::Extensions);
            items.push(Section::Config);
            items.push(Section::Environment);
            if self.caps(cx).manage_secrets {
                items.push(Section::Secrets);
            }
            items.push(Section::SshKeys);
            // A dotfile can hold a token: owners and admins read it too.
            if self.caps(cx).manage_members {
                items.push(Section::Dotfiles);
            }
            groups.push(NavGroup {
                title: ws.name,
                items,
            });
        } else if self.make_workspace_server(cx).is_some() {
            groups.push(NavGroup {
                title: "Workspace".to_owned(),
                items: Vec::new(),
            });
        }
        if let Some(server) = self.target.server()
            && self.is_admin == Some(true)
        {
            let name = self
                .model
                .read(cx)
                .snapshot
                .server(server)
                .map_or_else(String::new, |s| s.name.clone());
            groups.push(NavGroup {
                title: format!("Instance · {name}"),
                items: vec![
                    Section::GlobalPiSettings,
                    Section::GlobalModelProviders,
                    Section::GlobalExtensions,
                    Section::GlobalConfig,
                    Section::GlobalEnvironment,
                    Section::GlobalSshKeys,
                    Section::GlobalDotfiles,
                    Section::GlobalRunners,
                    Section::GlobalUpdates,
                ],
            });
        }
        if let Some(server) = self.target.server() {
            let name = self
                .model
                .read(cx)
                .snapshot
                .server(server)
                .map_or_else(String::new, |s| s.name.clone());
            groups.push(NavGroup {
                title: format!("Account · {name}"),
                items: vec![Section::AccountSshKeys],
            });
        }
        groups.push(NavGroup {
            title: "App".to_owned(),
            items: vec![Section::AppGeneral, Section::Servers],
        });
        groups
    }

    /// The server for "Make a workspace" when the target has no workspace: the server of the
    /// target, else the first server.
    fn make_workspace_server(&self, cx: &gpui::App) -> Option<ServerId> {
        let snap = &self.model.read(cx).snapshot;
        self.target
            .server()
            .filter(|s| snap.server(*s).is_some())
            .or_else(|| snap.servers.first().map(|s| s.id))
    }

    /// `true` if the user can open the section now.
    fn allowed(&self, section: Section, cx: &gpui::App) -> bool {
        if section.is_app() {
            return true;
        }
        if section.is_global() {
            return self.target.server().is_some() && self.is_admin != Some(false);
        }
        if section.is_account() {
            return self.target.server().is_some();
        }
        self.workspace(cx).is_some()
            && (section != Section::Secrets || self.caps(cx).manage_secrets)
            && (section != Section::Dotfiles || self.caps(cx).manage_members)
            && (!matches!(section, Section::PiSettings | Section::ModelProviders)
                || self.caps(cx).manage_content)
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
        self.server_build = None;
        self.servers = None;
        self.members = None;
        self.links = None;
        self.projects = None;
        self.schedules = None;
        self.config = None;
        self.global = None;
        self.pi = None;
        self.global_pi = None;
        self.providers = None;
        self.global_providers = None;
        self.ext = None;
        self.global_ext = None;
        self.runners = None;
        self.updates = None;
        self.secrets = None;
        self.ssh = None;
        self.global_ssh = None;
        self.account_ssh = None;
        self.env = None;
        self.global_env = None;
        self.dotfiles = None;
        self.global_dotfiles = None;
        self.child_subs.clear();
        self.renaming = None;
        self.editing_override = None;
        self.confirm_archive = false;
        self.recreating = false;
        self.confirm_recreate = false;
        if !self.section.is_app() {
            self.section = Section::AppGeneral;
        }
        self.ensure_section(window, cx);
    }

    fn after_me(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A user who is not an admin has no use for the global layer of a server without a
        // workspace. Show the servers instead.
        if matches!(self.target, SettingsTarget::Global(_))
            && self.is_admin == Some(false)
            && self.section.is_global()
        {
            self.section = Section::Servers;
        }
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
        if let Some(v) = &self.links {
            let admin = self.is_admin == Some(true);
            v.update(cx, |v, cx| v.set_caps(caps, admin, cx));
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
        if let Some(v) = &self.pi {
            v.update(cx, |v, cx| v.set_can_write(write, cx));
        }
        if let Some(v) = &self.global_pi {
            let admin = self.is_admin == Some(true);
            v.update(cx, |v, cx| v.set_can_write(admin, cx));
        }
        if let Some(v) = &self.providers {
            let secrets = caps.manage_secrets;
            v.update(cx, |v, cx| v.set_access(write, secrets, window, cx));
        }
        if let Some(v) = &self.global_providers {
            let admin = self.is_admin == Some(true);
            v.update(cx, |v, cx| v.set_access(admin, admin, window, cx));
        }
        if let Some(v) = &self.ext {
            v.update(cx, |v, cx| v.set_can_write(write, window, cx));
        }
        if let Some(v) = &self.global_ext {
            let admin = self.is_admin == Some(true);
            v.update(cx, |v, cx| v.set_can_write(admin, window, cx));
        }
        if let Some(v) = &self.secrets {
            v.update(cx, |v, cx| v.set_caps(caps, window, cx));
        }
        if let Some(v) = &self.ssh {
            let can = caps.manage_secrets;
            v.update(cx, |v, cx| v.set_can_write(can, window, cx));
        }
        if let Some(v) = &self.global_ssh {
            let admin = self.is_admin == Some(true);
            v.update(cx, |v, cx| v.set_can_write(admin, window, cx));
        }
        if let Some(v) = &self.env {
            // An owner or an admin changes the variables. Other members read them.
            let can = caps.manage_members;
            v.update(cx, |v, cx| v.set_can_write(can, cx));
        }
        if let Some(v) = &self.global_env {
            let admin = self.is_admin == Some(true);
            v.update(cx, |v, cx| v.set_can_write(admin, cx));
        }
        // The instance files can hold tokens. A user who is not an admin gets no loaded data.
        if self.is_admin == Some(false) {
            self.global_dotfiles = None;
        } else if let Some(v) = &self.global_dotfiles {
            v.update(cx, |v, cx| v.set_can_write(true, cx));
        }
        // The dotfiles can hold tokens. A role without the right gets no loaded data.
        if !caps.manage_members {
            self.dotfiles = None;
            if self.section == Section::Dotfiles {
                self.section = Section::WorkspaceGeneral;
            }
        } else if let Some(v) = &self.dotfiles {
            v.update(cx, |v, cx| v.set_can_write(true, cx));
        }
        // The secrets page goes away when the role loses the right.
        if self.section == Section::Secrets && !caps.manage_secrets {
            self.section = Section::WorkspaceGeneral;
        }
        if matches!(self.section, Section::PiSettings | Section::ModelProviders)
            && !caps.manage_content
        {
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
            SectionEvent::NewWorkspace(server) => cx.emit(SettingsEvent::NewWorkspace(*server)),
            SectionEvent::OpenSettings(
                SettingsTarget::Global(server),
                Some(Section::GlobalConfig),
            ) => self.open_global_config(*server, cx),
            SectionEvent::OpenSettings(target, section) => {
                cx.emit(SettingsEvent::Open(*target, *section))
            }
        }
    }

    /// "Global config" of a server. The pane keeps its workspace when the server is the same.
    /// Else the target is the first workspace of that server, so that the workspace group stays.
    /// A server without a workspace gets the `Global` target.
    fn open_global_config(&mut self, server: ServerId, cx: &mut Context<Self>) {
        if self.target.server() == Some(server) {
            cx.emit(SettingsEvent::Open(
                self.target,
                Some(Section::GlobalConfig),
            ));
            return;
        }
        let target = self
            .first_workspace(server, cx)
            .map_or(SettingsTarget::Global(server), |ws| {
                SettingsTarget::Workspace(server, ws)
            });
        cx.emit(SettingsEvent::Open(target, Some(Section::GlobalConfig)));
    }

    /// The first workspace of a server that is not archived.
    fn first_workspace(&self, server: ServerId, cx: &gpui::App) -> Option<WorkspaceId> {
        self.model
            .read(cx)
            .snapshot
            .server(server)?
            .workspaces
            .iter()
            .find(|w| w.archived_at.is_none())
            .map(|w| w.id)
    }

    /// The section that stays after a pick of another workspace. App sections and workspace
    /// sections stay. The global layer stays on the same server only.
    pub fn section_after_pick(&self, server: ServerId) -> Option<Section> {
        match self.section {
            section if section.is_global() && self.target.server() != Some(server) => None,
            section => Some(section),
        }
    }

    /// A choice in the switcher popover.
    fn on_switcher_action(
        &mut self,
        action: SwitcherAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SwitcherAction::Pick(key) => {
                self.switcher_open = false;
                let target = SettingsTarget::Workspace(key.server, key.workspace);
                if target != self.target {
                    let section = self.section_after_pick(key.server);
                    cx.emit(SettingsEvent::Open(target, section));
                }
            }
            SwitcherAction::NewWorkspace(server) => {
                self.switcher_open = false;
                cx.emit(SettingsEvent::NewWorkspace(server));
            }
            SwitcherAction::ManageServers => {
                self.switcher_open = false;
                self.show_section(Section::Servers, window, cx);
            }
            SwitcherAction::AddServer => {
                self.switcher_open = false;
                cx.emit(SettingsEvent::AddServer);
            }
            SwitcherAction::Close => self.switcher_open = false,
            // The sidebar handles these. The settings popover does not show them.
            SwitcherAction::SignIn(_) | SwitcherAction::Retry(_) | SwitcherAction::Remove(_) => {}
        }
        cx.notify();
    }

    /// Close the open form or confirm of the page that shows, the innermost first (`Escape`).
    /// Returns `true` if something closed. The text guard of unsaved edits stays in force:
    /// a dirty editor is not closed here.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let closed = match self.section {
            Section::Servers => self
                .servers
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::Members => self
                .members
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::LinkedWorkspaces => self
                .links
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::Projects => self
                .projects
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::Schedules => self
                .schedules
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::Secrets => self
                .secrets
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::SshKeys => self
                .ssh
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(window, cx))),
            Section::GlobalSshKeys => self
                .global_ssh
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(window, cx))),
            Section::AccountSshKeys => self
                .account_ssh
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(window, cx))),
            Section::ModelProviders => self
                .providers
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::GlobalModelProviders => self
                .global_providers
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::Config => self
                .config
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::GlobalConfig => self
                .global
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::Environment => self
                .env
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::GlobalEnvironment => self
                .global_env
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::Dotfiles => self
                .dotfiles
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::GlobalDotfiles => self
                .global_dotfiles
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            Section::GlobalRunners => self
                .runners
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(window, cx))),
            Section::GlobalUpdates => self
                .updates
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.dismiss(cx))),
            _ => false,
        };
        if closed {
            return true;
        }
        let mut closed = self.renaming.take().is_some();
        closed |= self.editing_override.take().is_some();
        closed |= std::mem::take(&mut self.confirm_archive);
        closed |= std::mem::take(&mut self.confirm_recreate);
        if closed {
            cx.notify();
        }
        closed
    }

    /// Close the switcher popover. Returns `true` if it was open (`Escape`).
    pub fn close_switcher(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = std::mem::take(&mut self.switcher_open);
        if was_open {
            cx.notify();
        }
        was_open
    }

    fn toggle_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switcher_open = !self.switcher_open;
        if self.switcher_open {
            self.switcher_filter
                .update(cx, |i, cx| i.set_text("", window, cx));
            window.focus(&self.switcher_focus, cx);
        }
        cx.notify();
    }

    /// The target after the archive of the workspace: the first other workspace of the server,
    /// else the server alone.
    fn target_after_archive(
        &self,
        server: ServerId,
        archived: WorkspaceId,
        cx: &gpui::App,
    ) -> SettingsTarget {
        let snap = &self.model.read(cx).snapshot;
        snap.server(server)
            .and_then(|s| {
                s.workspaces
                    .iter()
                    .find(|w| w.id != archived && w.archived_at.is_none())
            })
            .map_or(SettingsTarget::Global(server), |w| {
                SettingsTarget::Workspace(server, w.id)
            })
    }

    /// Start to rename the workspace (owner or admin).
    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace(cx) else {
            return;
        };
        if !self.caps(cx).manage_members {
            return;
        }
        let input = cx.new(|cx| TextInput::single_line("Name", cx));
        input.update(cx, |i, cx| i.set_text(&ws.name, window, cx));
        focus_input(&input, window, cx);
        let sub = cx.subscribe_in(&input, window, |this, _, _: &Submitted, window, cx| {
            this.finish_rename(window, cx)
        });
        self.renaming = Some((input, sub));
        cx.notify();
    }

    fn finish_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let SettingsTarget::Workspace(server, ws) = self.target else {
            return;
        };
        let Some((input, _)) = &self.renaming else {
            return;
        };
        let name = input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            self.flash = Some(Flash::Error("The name cannot be empty.".to_owned()));
            cx.notify();
            return;
        }
        self.renaming = None;
        let store = self.model.read(cx).store.clone();
        let request = UpdateWorkspaceRequest {
            name: Some(name),
            ..Default::default()
        };
        spawn_op(
            window,
            cx,
            async move { store.update_workspace(server, ws, request).await },
            |this, result, _, cx| {
                // On success the store has the new name already, so the views show it.
                if let Err(e) = result {
                    this.flash = Some(Flash::Error(format!(
                        "Cannot rename the workspace: {}",
                        error_text(&e)
                    )));
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Start to edit the image or a limit of the workspace (instance admin).
    fn start_override_edit(
        &mut self,
        field: OverrideField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspace(cx) else {
            return;
        };
        if self.is_admin != Some(true) {
            return;
        }
        let (label, current) = match field {
            OverrideField::Image => ("Image", ws.image_override),
            OverrideField::Cpus => ("CPUs", ws.cpus_override),
            OverrideField::Memory => ("Memory", ws.memory_override),
        };
        let input = cx.new(|cx| TextInput::single_line(label, cx));
        input.update(cx, |i, cx| {
            i.set_text(current.as_deref().unwrap_or(""), window, cx)
        });
        focus_input(&input, window, cx);
        let sub = cx.subscribe_in(&input, window, |this, _, _: &Submitted, window, cx| {
            this.finish_override_edit(window, cx)
        });
        self.editing_override = Some((field, input, sub));
        cx.notify();
    }

    /// Send the new value. An empty text clears the override.
    fn finish_override_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let SettingsTarget::Workspace(server, ws) = self.target else {
            return;
        };
        let Some((field, input, _)) = &self.editing_override else {
            return;
        };
        let field = *field;
        let request = match build_override_request(field, input.read(cx).text()) {
            Ok(r) => r,
            Err(message) => {
                self.flash = Some(Flash::Error(message));
                cx.notify();
                return;
            }
        };
        self.editing_override = None;
        let store = self.model.read(cx).store.clone();
        spawn_op(
            window,
            cx,
            async move { store.update_workspace(server, ws, request).await },
            |this, result, _, cx| {
                this.flash = Some(match result {
                    Ok(_) => Flash::Info(
                        "Saved. The change takes effect when the workspace container is created again."
                            .to_owned(),
                    ),
                    Err(e) => Flash::Error(format!("Cannot save: {}", error_text(&e))),
                });
                cx.notify();
            },
        );
        cx.notify();
    }

    /// One row of the instance admin: the value, and an editor.
    fn override_row(
        &self,
        field: OverrideField,
        title: &'static str,
        value: Option<String>,
        hint: &'static str,
        stack: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = match field {
            OverrideField::Image => "ws-image",
            OverrideField::Cpus => "ws-cpus",
            OverrideField::Memory => "ws-memory",
        };
        let control: AnyElement = match &self.editing_override {
            Some((f, input, _)) if *f == field => div()
                .flex()
                .flex_row()
                .gap_1()
                .items_center()
                .child(div().flex_1().min_w(px(160.)).child(input.clone()))
                .child(
                    button(format!("{id}-save"), "Save", Kind::Primary, cx).on_click(
                        cx.listener(|this, _, window, cx| this.finish_override_edit(window, cx)),
                    ),
                )
                .child(
                    button(format!("{id}-cancel"), "Cancel", Kind::Plain, cx).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.editing_override = None;
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element(),
            _ => div()
                .flex()
                .flex_row()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .text_size(px(14.))
                        .child(value.unwrap_or_else(|| "Instance default".to_owned())),
                )
                .child(
                    button(format!("{id}-edit"), "Change", Kind::Plain, cx).on_click(cx.listener(
                        move |this, _, window, cx| this.start_override_edit(field, window, cx),
                    )),
                )
                .into_any_element(),
        };
        common::settings_row(
            title,
            Some(muted(hint, cx).into_any_element()),
            control,
            stack,
        )
        .into_any_element()
    }

    /// Archive the workspace (owner or admin). Two presses: ask, then do it. The pane goes to
    /// another workspace of the server.
    fn archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let SettingsTarget::Workspace(server, ws) = self.target else {
            return;
        };
        if !self.caps(cx).manage_members || self.archiving {
            return;
        }
        if !self.confirm_archive {
            self.confirm_archive = true;
            cx.notify();
            return;
        }
        self.confirm_archive = false;
        self.archiving = true;
        let store = self.model.read(cx).store.clone();
        spawn_op(
            window,
            cx,
            async move { store.archive_workspace(server, ws).await },
            move |this, result, _, cx| {
                this.archiving = false;
                match result {
                    // Move only if the user is still on the archived workspace. Else the
                    // user went somewhere else, and the pane stays there.
                    Ok(_) if this.target == SettingsTarget::Workspace(server, ws) => {
                        let next = this.target_after_archive(server, ws, cx);
                        cx.emit(SettingsEvent::Open(next, None));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        this.flash = Some(Flash::Error(format!(
                            "Cannot archive the workspace: {}",
                            error_text(&e)
                        )));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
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
            (Section::LinkedWorkspaces, Some(ctx), Some(ws)) if self.links.is_none() => {
                let model = self.model.clone();
                let admin = self.is_admin == Some(true);
                let view =
                    cx.new(|cx| WorkspaceLinksView::new(ctx, &model, ws, caps, admin, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.links = Some(view);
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
            (Section::PiSettings, Some(ctx), Some(ws))
                if self.pi.is_none() && caps.manage_content =>
            {
                let write = caps.manage_content;
                let view = cx
                    .new(|cx| PiSettingsView::new(ctx, PiScope::Workspace(ws), write, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.pi = Some(view);
            }
            (Section::ModelProviders, Some(ctx), Some(ws))
                if self.providers.is_none() && caps.manage_content =>
            {
                let (write, secrets) = (caps.manage_content, caps.manage_secrets);
                let view = cx.new(|cx| {
                    ProvidersView::new(ctx, PiScope::Workspace(ws), write, secrets, window, cx)
                });
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.providers = Some(view);
            }
            (Section::GlobalModelProviders, Some(ctx), _)
                if self.global_providers.is_none() && self.is_admin == Some(true) =>
            {
                let schema_workspace = ws.or_else(|| self.first_workspace(ctx.server, cx));
                let view = cx.new(|cx| {
                    ProvidersView::new(
                        ctx,
                        PiScope::Global { schema_workspace },
                        true,
                        true,
                        window,
                        cx,
                    )
                });
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.global_providers = Some(view);
            }
            (Section::GlobalPiSettings, Some(ctx), _)
                if self.global_pi.is_none() && self.is_admin == Some(true) =>
            {
                let schema_workspace = ws.or_else(|| self.first_workspace(ctx.server, cx));
                let view = cx.new(|cx| {
                    PiSettingsView::new(ctx, PiScope::Global { schema_workspace }, true, window, cx)
                });
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.global_pi = Some(view);
            }
            (Section::Extensions, Some(ctx), Some(ws)) if self.ext.is_none() => {
                let write = caps.manage_content;
                let view = cx
                    .new(|cx| ExtensionsView::new(ctx, PiScope::Workspace(ws), write, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.ext = Some(view);
            }
            (Section::GlobalExtensions, Some(ctx), _)
                if self.global_ext.is_none() && self.is_admin == Some(true) =>
            {
                let schema_workspace = ws.or_else(|| self.first_workspace(ctx.server, cx));
                let view = cx.new(|cx| {
                    ExtensionsView::new(ctx, PiScope::Global { schema_workspace }, true, window, cx)
                });
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.global_ext = Some(view);
            }
            (Section::GlobalRunners, Some(ctx), _)
                if self.runners.is_none() && self.is_admin == Some(true) =>
            {
                let model = self.model.clone();
                let view = cx.new(|cx| RunnersView::new(ctx, &model, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.runners = Some(view);
            }
            (Section::GlobalUpdates, Some(ctx), _)
                if self.updates.is_none() && self.is_admin == Some(true) =>
            {
                let view = cx.new(|cx| UpdatesView::new(ctx, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.updates = Some(view);
            }
            (Section::Secrets, Some(ctx), Some(ws))
                if self.secrets.is_none() && caps.manage_secrets =>
            {
                let view = cx.new(|cx| SecretsView::new(ctx, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.secrets = Some(view);
            }
            (Section::SshKeys, Some(ctx), Some(ws)) if self.ssh.is_none() => {
                let can = caps.manage_secrets;
                let level = SshKeyLevel::Workspace(ws);
                let view = cx.new(|cx| SshKeysView::new(ctx, level, can, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.ssh = Some(view);
            }
            (Section::GlobalSshKeys, Some(ctx), _)
                if self.global_ssh.is_none() && self.is_admin == Some(true) =>
            {
                let level = SshKeyLevel::Global;
                let view = cx.new(|cx| SshKeysView::new(ctx, level, true, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.global_ssh = Some(view);
            }
            (Section::AccountSshKeys, Some(ctx), _) if self.account_ssh.is_none() => {
                let level = SshKeyLevel::User;
                let view = cx.new(|cx| SshKeysView::new(ctx, level, true, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.account_ssh = Some(view);
            }
            (Section::Environment, Some(ctx), Some(ws)) if self.env.is_none() => {
                let can = caps.manage_members;
                let view = cx.new(|cx| EnvView::new(ctx, EnvLevel::Workspace(ws), can, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.env = Some(view);
            }
            (Section::Dotfiles, Some(ctx), Some(ws))
                if self.dotfiles.is_none() && caps.manage_members =>
            {
                let level = DotfileLevel::Workspace(ws);
                let view = cx.new(|cx| DotfilesView::new(ctx, level, true, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.dotfiles = Some(view);
            }
            (Section::GlobalDotfiles, Some(ctx), _)
                if self.global_dotfiles.is_none() && self.is_admin == Some(true) =>
            {
                let level = DotfileLevel::Global;
                let view = cx.new(|cx| DotfilesView::new(ctx, level, true, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.global_dotfiles = Some(view);
            }
            (Section::GlobalEnvironment, Some(ctx), _)
                if self.global_env.is_none() && self.is_admin == Some(true) =>
            {
                let view = cx.new(|cx| EnvView::new(ctx, EnvLevel::Global, true, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.global_env = Some(view);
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
        // The same for a key that the user typed on a Model providers page.
        if section != self.section {
            let leaving = match self.section {
                Section::ModelProviders => self.providers.clone(),
                Section::GlobalModelProviders => self.global_providers.clone(),
                _ => None,
            };
            if let Some(v) = leaving {
                v.update(cx, |v, cx| v.clear_value(window, cx));
            }
            // A passphrase or a private key that the user typed does not stay either.
            self.clear_ssh_secrets(window, cx);
        }
        let changed = section != self.section;
        self.section = section;
        self.show_list = false;
        self.ensure_section(window, cx);
        // The instance variables or the own variables can change in the meantime. Load again
        // when the page opens, if the user has no edits.
        if changed {
            let env = match section {
                Section::Environment => self.env.clone(),
                Section::GlobalEnvironment => self.global_env.clone(),
                _ => None,
            };
            if let Some(v) = env {
                v.update(cx, |v, cx| v.refresh_if_clean(window, cx));
            }
            // The files can change in the meantime. Load again when the page opens.
            let dot = match section {
                Section::Dotfiles => self.dotfiles.clone(),
                Section::GlobalDotfiles => self.global_dotfiles.clone(),
                _ => None,
            };
            if let Some(v) = dot {
                v.update(cx, |v, cx| v.refresh_if_clean(window, cx));
            }
        }
        self.push_caps(window, cx);
        cx.notify();
    }

    /// Clear the passphrase and key inputs of the SSH keys pages.
    fn clear_ssh_secrets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for v in [&self.ssh, &self.global_ssh, &self.account_ssh]
            .into_iter()
            .flatten()
        {
            v.update(cx, |v, cx| v.clear_secrets(window, cx));
        }
    }

    /// In the narrow layout: go from a section back to the navigation list.
    pub fn back_to_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_ssh_secrets(window, cx);
        if self.section == Section::Secrets
            && let Some(v) = &self.secrets
        {
            v.update(cx, |v, cx| v.clear_value(window, cx));
        }
        self.show_list = true;
        cx.notify();
    }

    /// Replace the runner container (instance admins). Two presses: ask, then do it.
    /// Turn the automatic continue after a restart on or off (an owner or an admin).
    fn toggle_auto_continue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let SettingsTarget::Workspace(server, ws) = self.target else {
            return;
        };
        if !self.caps(cx).manage_members {
            return;
        }
        let Some(current) = self.workspace(cx).map(|w| w.auto_continue) else {
            return;
        };
        let store = self.model.read(cx).store.clone();
        let request = UpdateWorkspaceRequest {
            auto_continue: Some(!current),
            ..Default::default()
        };
        spawn_op(
            window,
            cx,
            async move { store.update_workspace(server, ws, request).await },
            |this, result, _, cx| {
                if let Err(e) = result {
                    this.flash = Some(Flash::Error(format!(
                        "Cannot change the setting: {}",
                        error_text(&e)
                    )));
                }
                cx.notify();
            },
        );
    }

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
                    Ok(_) => Flash::Info("The workspace container is recreated.".to_owned()),
                    Err(e) => Flash::Error(format!(
                        "Cannot recreate the workspace container: {}",
                        error_text(&e)
                    )),
                });
                cx.notify();
            },
        );
        cx.notify();
    }

    fn page_title(&self, cx: &gpui::App) -> String {
        let group = if self.section.is_app() {
            "App".to_owned()
        } else if self.section.is_global() {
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
        let snap = self.model.read(cx).snapshot.clone();
        let current = match self.target {
            SettingsTarget::Workspace(server, workspace) => {
                Some(WorkspaceKey { server, workspace })
            }
            _ => None,
        };
        list = list.child(
            switcher_button("settings-switcher", &snap, current, self.switcher_open, cx)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_switcher(window, cx))),
        );
        let make_server = self.make_workspace_server(cx);
        let mut index = 0usize;
        for group in self.nav_groups(cx) {
            let no_items = group.items.is_empty();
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
            if no_items && let Some(server) = make_server {
                // The empty state: the user has no workspace here.
                list = list
                    .child(
                        div()
                            .id("settings-no-workspace")
                            .px_2()
                            .py_1()
                            .text_size(px(13.))
                            .text_color(t.muted)
                            .child("No workspace."),
                    )
                    .child(
                        div()
                            .id("settings-make-workspace")
                            .h(px(32.))
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(14.))
                            .text_color(t.secondary)
                            .hover(|d| d.bg(t.hover))
                            .child(crate::widgets::icon("plus", t.secondary))
                            .child("Make a workspace")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SettingsEvent::NewWorkspace(server))
                            })),
                    );
            }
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
        let can_manage = self.caps(cx).manage_members;
        let name_control: AnyElement =
            match &self.renaming {
                Some((input, _)) => div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().min_w(px(160.)).child(input.clone()))
                    .child(
                        button("rename-ws-save", "Save", Kind::Primary, cx).on_click(
                            cx.listener(|this, _, window, cx| this.finish_rename(window, cx)),
                        ),
                    )
                    .child(
                        button("rename-ws-cancel", "Cancel", Kind::Plain, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.renaming = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element(),
                None => div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    .child(value(ws.name.clone()))
                    .when(can_manage, |d| {
                        d.child(button("rename-ws", "Rename", Kind::Plain, cx).on_click(
                            cx.listener(|this, _, window, cx| this.start_rename(window, cx)),
                        ))
                    })
                    .into_any_element(),
            };
        let mut rows = vec![
            common::settings_row("Name", None, name_control, stack).into_any_element(),
            common::settings_row("Your role", None, value(role), stack).into_any_element(),
            common::settings_row(
                "Workspace container",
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
        rows.push(
            common::settings_row(
                "Continue after a restart",
                Some(
                    muted(
                        "When the workspace container restarts, Perry continues the turns that it stopped. A turn that stops again in the first 60 seconds is not continued again.",
                        cx,
                    )
                    .into_any_element(),
                ),
                {
                    let on = ws.auto_continue;
                    let label = if on { "On" } else { "Off" };
                    let kind = if on { Kind::Primary } else { Kind::Plain };
                    let control = button("auto-continue", label, kind, cx);
                    if can_manage {
                        control
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_auto_continue(window, cx)
                            }))
                            .into_any_element()
                    } else {
                        control.opacity(0.6).into_any_element()
                    }
                },
                stack,
            )
            .into_any_element(),
        );
        if self.is_admin == Some(true) {
            rows.push(self.override_row(
                OverrideField::Image,
                "Image",
                ws.image_override.clone(),
                "The workspace container image. Empty: the image of the instance. Applies at the next recreate.",
                stack,
                cx,
            ));
            rows.push(self.override_row(
                OverrideField::Cpus,
                "CPU limit",
                ws.cpus_override.clone(),
                "The most CPUs that the container can use, for example 3.5. Empty: the instance value, or no limit. Applies at the next recreate.",
                stack,
                cx,
            ));
            rows.push(self.override_row(
                OverrideField::Memory,
                "Memory limit",
                ws.memory_override.clone(),
                "The most memory that the container can use, for example 12g. Empty: the instance value, or no limit. Applies at the next recreate.",
                stack,
                cx,
            ));
        }
        if self.is_admin == Some(true) {
            let label = if self.recreating {
                "Recreating…"
            } else if self.confirm_recreate {
                "Confirm recreate"
            } else {
                "Recreate container"
            };
            rows.push(
                common::settings_row(
                    "Recreate container",
                    Some(
                        muted(
                            "Replace the workspace container with a new one from the current image. The files stay. Running sessions end.",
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
        if can_manage {
            let label = if self.archiving {
                "Archiving…"
            } else if self.confirm_archive {
                "Confirm archive"
            } else {
                "Archive workspace"
            };
            rows.push(
                common::settings_row(
                    "Archive workspace",
                    Some(
                        muted(
                            "Hide the workspace and stop its workspace container. The data stays. Instance admins can restore it.",
                            cx,
                        )
                        .into_any_element(),
                    ),
                    button("archive-workspace", label, Kind::Danger, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.archive(window, cx))),
                    stack,
                )
                .into_any_element(),
            );
        }
        common::rows_card(rows, cx).into_any_element()
    }

    /// The popover of the workspace switcher, over the whole pane.
    fn render_switcher_overlay(&self, narrow: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.switcher_open {
            return None;
        }
        let snap = self.model.read(cx).snapshot.clone();
        let current = match self.target {
            SettingsTarget::Workspace(server, workspace) => {
                Some(WorkspaceKey { server, workspace })
            }
            _ => None,
        };
        let signing_in = std::collections::HashSet::new();
        let view = SwitcherView {
            snap: &snap,
            current,
            filter: &self.switcher_filter,
            focus: &self.switcher_focus,
            id: "settings-switch",
            // In the narrow layout the page header (48 px) is above the navigation.
            top: if narrow { 92. } else { 44. },
            left: 8.,
            server_actions: false,
            signing_in: &signing_in,
            confirm_remove: None,
        };
        let popover = switcher_popover(view, Self::on_switcher_action, cx);
        Some(
            div()
                .absolute()
                .size_full()
                .child(
                    div()
                        .id("settings-switcher-away")
                        .absolute()
                        .size_full()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.switcher_open = false;
                            cx.notify();
                        })),
                )
                .child(popover)
                .into_any_element(),
        )
    }

    fn render_body(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let loading = |cx: &mut Context<Self>| muted("Loading…", cx).into_any_element();
        match self.section {
            Section::AppGeneral => self.render_app_general(stack, cx),
            Section::Servers => self
                .servers
                .clone()
                .map_or_else(|| loading(cx), IntoElement::into_any_element),
            Section::GlobalPiSettings => match (self.is_admin, &self.global_pi) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted("Only instance admins can change the Instance settings.", cx)
                    .into_any_element(),
                (None, _) => loading(cx),
            },
            Section::GlobalModelProviders => match (self.is_admin, &self.global_providers) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted(
                    "Only instance admins can change the Instance model providers.",
                    cx,
                )
                .into_any_element(),
                (None, _) => loading(cx),
            },
            Section::GlobalExtensions => match (self.is_admin, &self.global_ext) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted(
                    "Only instance admins can change the Instance extensions.",
                    cx,
                )
                .into_any_element(),
                (None, _) => loading(cx),
            },
            Section::GlobalRunners => match (self.is_admin, &self.runners) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => {
                    muted("Only instance admins can manage executors.", cx).into_any_element()
                }
                (None, _) => loading(cx),
            },
            Section::GlobalUpdates => match (self.is_admin, &self.updates) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => {
                    muted("Only instance admins can update Perry.", cx).into_any_element()
                }
                (None, _) => loading(cx),
            },
            Section::GlobalEnvironment => match (self.is_admin, &self.global_env) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted(
                    "Only instance admins can change the Instance environment variables.",
                    cx,
                )
                .into_any_element(),
                (None, _) => loading(cx),
            },
            Section::GlobalDotfiles => match (self.is_admin, &self.global_dotfiles) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted(
                    "Only instance admins can read or change the Instance dotfiles.",
                    cx,
                )
                .into_any_element(),
                (None, _) => loading(cx),
            },
            Section::GlobalSshKeys => match (self.is_admin, &self.global_ssh) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted("Only instance admins can change the Instance SSH keys.", cx)
                    .into_any_element(),
                (None, _) => loading(cx),
            },
            Section::AccountSshKeys => self
                .account_ssh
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
                    Section::LinkedWorkspaces => {
                        self.links.clone().map(IntoElement::into_any_element)
                    }
                    Section::Projects => self.projects.clone().map(IntoElement::into_any_element),
                    Section::Schedules => self.schedules.clone().map(IntoElement::into_any_element),
                    Section::PiSettings => self.pi.clone().map(IntoElement::into_any_element),
                    Section::ModelProviders => {
                        self.providers.clone().map(IntoElement::into_any_element)
                    }
                    Section::Extensions => self.ext.clone().map(IntoElement::into_any_element),
                    Section::Config => self.config.clone().map(IntoElement::into_any_element),
                    Section::Environment => self.env.clone().map(IntoElement::into_any_element),
                    Section::Secrets => self.secrets.clone().map(IntoElement::into_any_element),
                    Section::SshKeys => self.ssh.clone().map(IntoElement::into_any_element),
                    Section::Dotfiles if self.caps(cx).manage_members => {
                        self.dotfiles.clone().map(IntoElement::into_any_element)
                    }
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
        let root = div().size_full().relative().flex().flex_row().bg(t.bg);
        let overlay = self.render_switcher_overlay(narrow, cx);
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
                .child(div().flex_1().min_h_0().child(self.render_nav(true, cx)))
                .children(overlay);
        }
        let me_error = self.me_error.clone();
        // Instance pages show the build id of the server (WI-113).
        let build_line = self
            .section
            .is_global()
            .then(|| self.server_build.clone())
            .flatten();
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
                    .children(build_line.map(|b| {
                        div()
                            .id("settings-server-build")
                            .px_4()
                            .pt_2()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .font_family(CODE_FONT)
                            .child(format!("Server build {b}"))
                    }))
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
            .children(overlay)
    }
}

#[cfg(test)]
mod dotfiles_tests;
#[cfg(test)]
mod env_tests;
#[cfg(test)]
mod ext_tests;
#[cfg(test)]
mod pi_tests;
#[cfg(test)]
mod providers_tests;
#[cfg(test)]
mod runner_tests;
#[cfg(test)]
mod ssh_keys_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod update_tests;
#[cfg(test)]
mod workspace_links_tests;

#[cfg(test)]
impl SettingsPane {
    pub(crate) fn test_servers(&self) -> Option<Entity<ServersView>> {
        self.servers.clone()
    }
    pub(crate) fn test_members(&self) -> Option<Entity<MembersView>> {
        self.members.clone()
    }
    pub(crate) fn test_env(&self) -> Option<Entity<EnvView>> {
        self.env.clone()
    }
    pub(crate) fn test_global_env(&self) -> Option<Entity<EnvView>> {
        self.global_env.clone()
    }
    pub(crate) fn test_links(&self) -> Option<Entity<WorkspaceLinksView>> {
        self.links.clone()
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
    pub(crate) fn test_pi(&self) -> Option<Entity<PiSettingsView>> {
        self.pi.clone()
    }
    pub(crate) fn test_providers(&self) -> Option<Entity<ProvidersView>> {
        self.providers.clone()
    }
    pub(crate) fn test_global_providers(&self) -> Option<Entity<ProvidersView>> {
        self.global_providers.clone()
    }
    pub(crate) fn test_ext(&self) -> Option<Entity<ExtensionsView>> {
        self.ext.clone()
    }

    pub(crate) fn test_runners(&self) -> Option<Entity<RunnersView>> {
        self.runners.clone()
    }

    pub(crate) fn test_updates(&self) -> Option<Entity<UpdatesView>> {
        self.updates.clone()
    }

    pub(crate) fn test_global_ext(&self) -> Option<Entity<ExtensionsView>> {
        self.global_ext.clone()
    }

    pub(crate) fn test_global_pi(&self) -> Option<Entity<PiSettingsView>> {
        self.global_pi.clone()
    }
    pub(crate) fn test_global(&self) -> Option<Entity<ConfigView>> {
        self.global.clone()
    }
    pub(crate) fn test_dotfiles(&self, section: Section) -> Option<Entity<DotfilesView>> {
        match section {
            Section::Dotfiles => self.dotfiles.clone(),
            Section::GlobalDotfiles => self.global_dotfiles.clone(),
            _ => None,
        }
    }
    pub(crate) fn test_ssh(&self, section: Section) -> Option<Entity<SshKeysView>> {
        match section {
            Section::SshKeys => self.ssh.clone(),
            Section::GlobalSshKeys => self.global_ssh.clone(),
            Section::AccountSshKeys => self.account_ssh.clone(),
            _ => None,
        }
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
    pub(crate) fn test_server_build(&self) -> Option<String> {
        self.server_build.clone()
    }
    pub(crate) fn test_show_list(&self) -> bool {
        self.show_list
    }
    pub(crate) fn test_switcher_open(&self) -> bool {
        self.switcher_open
    }
    pub(crate) fn test_toggle_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_switcher(window, cx);
    }
    pub(crate) fn test_switcher_action(
        &mut self,
        action: SwitcherAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_switcher_action(action, window, cx);
    }
    pub(crate) fn test_rename(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.start_rename(window, cx);
        if let Some((input, _)) = &self.renaming {
            input.update(cx, |i, cx| i.set_text(name, window, cx));
        }
        self.finish_rename(window, cx);
    }
    /// Press "Archive workspace" once (asks) or twice (archives).
    /// Edit one override as an instance admin and send it. An empty text clears it.
    pub(crate) fn test_set_override(
        &mut self,
        field: OverrideField,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_override_edit(field, window, cx);
        if let Some((_, input, _)) = &self.editing_override {
            input.update(cx, |i, cx| i.set_text(text, window, cx));
        }
        self.finish_override_edit(window, cx);
    }
    pub(crate) fn test_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.archive(window, cx);
    }
    pub(crate) fn test_confirm_archive(&self) -> bool {
        self.confirm_archive
    }
    pub(crate) fn test_recreate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recreate(window, cx);
    }
    pub(crate) fn test_toggle_auto_continue(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_auto_continue(window, cx);
    }
}

/// The note of the runner row when the server says that the runner image is old.
pub(crate) fn image_outdated_text(ws: &perry_protocol::Workspace) -> Option<&'static str> {
    (ws.runner_image_outdated == Some(true)).then_some("Container image is out of date")
}
