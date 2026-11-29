//! The settings pane (design section 13.2): members, projects, schedules, config layer files and
//! secrets of one workspace, and the global config layer of one server.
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

/// What the settings pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTarget {
    /// The settings of one workspace.
    Workspace(ServerId, WorkspaceId),
    /// The global config layer of one server (instance admins).
    Global(ServerId),
}

impl SettingsTarget {
    pub fn server(self) -> ServerId {
        match self {
            SettingsTarget::Workspace(s, _) | SettingsTarget::Global(s) => s,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsEvent {
    OpenSession(SessionKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Members,
    Projects,
    Schedules,
    Config,
    Secrets,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::Members => "Members",
            Section::Projects => "Projects",
            Section::Schedules => "Schedules",
            Section::Config => "Config files",
            Section::Secrets => "Secrets",
        }
    }
}

pub struct SettingsPane {
    model: Entity<StoreModel>,
    target: SettingsTarget,
    ctx: Ctx,
    /// `None` until `GET /me` answers.
    is_admin: Option<bool>,
    me_error: Option<String>,
    section: Section,
    members: Option<Entity<MembersView>>,
    projects: Option<Entity<ProjectsView>>,
    schedules: Option<Entity<SchedulesView>>,
    config: Option<Entity<ConfigView>>,
    secrets: Option<Entity<SecretsView>>,
    flash: Option<Flash>,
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
        let server = target.server();
        let mut pane = Self {
            ctx: Ctx { store, server },
            is_admin: None,
            me_error: None,
            section: match target {
                SettingsTarget::Workspace(..) => Section::Members,
                SettingsTarget::Global(_) => Section::Config,
            },
            members: None,
            projects: None,
            schedules: None,
            config: None,
            secrets: None,
            flash: None,
            _subs: vec![cx.observe(&model, |this, _, cx| {
                this.push_caps(cx);
                cx.notify();
            })],
            child_subs: Vec::new(),
            model,
            target,
        };
        let (store, server) = (pane.ctx.store.clone(), pane.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.me(server).await },
            |this, result, window, cx| {
                match result {
                    Ok(user) => this.is_admin = Some(user.is_admin),
                    Err(e) => {
                        // Without the answer the pane acts as for a user who is not an admin.
                        this.is_admin = Some(false);
                        this.me_error = Some(error_text(&e));
                    }
                }
                this.after_me(window, cx);
            },
        );
        pane.ensure_section(window, cx);
        pane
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

    fn can_write_global(&self) -> bool {
        self.is_admin == Some(true)
    }

    /// `true` if the config editor has text that is not saved.
    pub fn has_unsaved(&self, cx: &gpui::App) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| c.read(cx).is_dirty(cx))
    }

    fn after_me(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_section(window, cx);
        self.push_caps(cx);
        cx.notify();
    }

    fn push_caps(&mut self, cx: &mut Context<Self>) {
        let caps = self.caps(cx);
        let global = self.can_write_global();
        let workspace_write = caps.manage_content;
        let write = match self.target {
            SettingsTarget::Global(_) => global,
            SettingsTarget::Workspace(..) => workspace_write,
        };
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
        if let Some(v) = &self.secrets {
            v.update(cx, |v, cx| v.set_caps(caps, cx));
        }
        // The secrets tab goes away when the role loses the right.
        if self.section == Section::Secrets && !caps.manage_secrets {
            self.section = Section::Members;
        }
    }

    fn forward(&mut self, event: &SectionEvent, cx: &mut Context<Self>) {
        match event {
            SectionEvent::Flash(flash) => {
                self.flash = Some(flash.clone());
                cx.notify();
            }
            SectionEvent::OpenSession(key) => cx.emit(SettingsEvent::OpenSession(*key)),
        }
    }

    /// Build the view of the open section if it does not exist.
    fn ensure_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.ctx.clone();
        let caps = self.caps(cx);
        match (self.target, self.section) {
            (SettingsTarget::Workspace(_, ws), Section::Members) if self.members.is_none() => {
                let view = cx.new(|cx| MembersView::new(ctx, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.members = Some(view);
            }
            (SettingsTarget::Workspace(_, ws), Section::Projects) if self.projects.is_none() => {
                let model = self.model.clone();
                let view = cx.new(|cx| ProjectsView::new(ctx, model, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.projects = Some(view);
            }
            (SettingsTarget::Workspace(_, ws), Section::Schedules) if self.schedules.is_none() => {
                let model = self.model.clone();
                let view = cx.new(|cx| SchedulesView::new(ctx, model, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.schedules = Some(view);
            }
            (SettingsTarget::Workspace(_, ws), Section::Config) if self.config.is_none() => {
                let write = caps.manage_content;
                let view = cx
                    .new(|cx| ConfigView::new(ctx, ConfigTarget::Workspace(ws), write, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.config = Some(view);
            }
            (SettingsTarget::Workspace(_, ws), Section::Secrets)
                if self.secrets.is_none() && caps.manage_secrets =>
            {
                let view = cx.new(|cx| SecretsView::new(ctx, ws, caps, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.secrets = Some(view);
            }
            // The global layer needs an admin. Do not ask the server for a non-admin.
            (SettingsTarget::Global(_), _)
                if self.config.is_none() && self.is_admin == Some(true) =>
            {
                let view =
                    cx.new(|cx| ConfigView::new(ctx, ConfigTarget::Global, true, window, cx));
                self.child_subs
                    .push(cx.subscribe(&view, |this, _, e: &SectionEvent, cx| this.forward(e, cx)));
                self.config = Some(view);
            }
            _ => {}
        }
    }

    pub fn show_section(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.target, SettingsTarget::Global(_)) {
            return;
        }
        if section == Section::Secrets && !self.caps(cx).manage_secrets {
            return;
        }
        self.section = section;
        self.ensure_section(window, cx);
        self.push_caps(cx);
        cx.notify();
    }

    fn role_text(&self, ws: &Workspace) -> String {
        let role = match ws.my_role {
            Some(Role::Owner) => "owner",
            Some(Role::Editor) => "editor",
            Some(Role::Viewer) => "viewer",
            None => "not a member",
        };
        if self.is_admin == Some(true) {
            format!("Your role: {role} · instance admin")
        } else {
            format!("Your role: {role}")
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let server_name = snap
            .server(self.target.server())
            .map_or_else(|| "server".to_owned(), |s| s.name.clone());
        let (heading, sub) = match self.target {
            SettingsTarget::Workspace(..) => match self.workspace(cx) {
                Some(ws) => (
                    format!("{} · settings", ws.name),
                    format!("{server_name} · {}", self.role_text(&ws)),
                ),
                None => (
                    "Settings".to_owned(),
                    "This workspace is not available.".to_owned(),
                ),
            },
            SettingsTarget::Global(_) => (
                "Global config".to_owned(),
                format!("{server_name} · for all workspaces of this server"),
            ),
        };
        let current = crate::theme::choice(cx);
        let mut appearance = div().flex().flex_row().items_center().gap_1().child(
            div()
                .text_size(px(12.))
                .text_color(t.muted)
                .pr_1()
                .child("Theme"),
        );
        for (i, option) in crate::theme::ThemeChoice::ALL.into_iter().enumerate() {
            appearance = appearance.child(
                choice(("theme-choice", i), option.label(), current == option, cx).on_click(
                    cx.listener(move |_, _, window, cx| {
                        crate::views::set_theme_choice(option, window, cx);
                    }),
                ),
            );
        }
        div()
            .flex_none()
            .px_4()
            .pt_3()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(18.))
                            .child(heading),
                    )
                    .child(div().text_size(px(12.)).text_color(t.muted).child(sub)),
            )
            .child(appearance)
            .into_any_element()
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let SettingsTarget::Workspace(..) = self.target else {
            return div().into_any_element();
        };
        let caps = self.caps(cx);
        let mut row = div().flex().flex_row().flex_wrap().gap_1().px_4().py_2();
        let sections = [
            Section::Members,
            Section::Projects,
            Section::Schedules,
            Section::Config,
            Section::Secrets,
        ];
        for (i, section) in sections.into_iter().enumerate() {
            if section == Section::Secrets && !caps.manage_secrets {
                continue;
            }
            row = row.child(
                choice(
                    ("settings-tab", i),
                    section.label(),
                    self.section == section,
                    cx,
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.show_section(section, window, cx)),
                ),
            );
        }
        row.into_any_element()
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
                .mb_2()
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

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.target {
            SettingsTarget::Global(_) => match (self.is_admin, &self.config) {
                (Some(true), Some(view)) => view.clone().into_any_element(),
                (Some(_), _) => muted(
                    "Only instance admins can read or change the global config.",
                    cx,
                )
                .into_any_element(),
                (None, _) => muted("Loading…", cx).into_any_element(),
            },
            SettingsTarget::Workspace(..) => {
                if self.workspace(cx).is_none() {
                    return muted("This workspace is not available.", cx).into_any_element();
                }
                match self.section {
                    Section::Members => self.members.clone().map(IntoElement::into_any_element),
                    Section::Projects => self.projects.clone().map(IntoElement::into_any_element),
                    Section::Schedules => self.schedules.clone().map(IntoElement::into_any_element),
                    Section::Config => self.config.clone().map(IntoElement::into_any_element),
                    Section::Secrets => self.secrets.clone().map(IntoElement::into_any_element),
                }
                .unwrap_or_else(|| muted("Loading…", cx).into_any_element())
            }
        }
    }
}

impl Render for SettingsPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let me_error = self.me_error.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .child(self.render_header(cx))
            .child(self.render_tabs(cx))
            .children(self.render_flash(cx))
            .children(me_error.map(|e| {
                div()
                    .px_4()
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
                    .px_4()
                    .pb_4()
                    .child(self.render_content(cx)),
            )
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl SettingsPane {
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
    pub(crate) fn test_secrets(&self) -> Option<Entity<SecretsView>> {
        self.secrets.clone()
    }
    pub(crate) fn test_flash(&self) -> Option<Flash> {
        self.flash.clone()
    }
    pub(crate) fn test_admin(&self) -> Option<bool> {
        self.is_admin
    }
}
