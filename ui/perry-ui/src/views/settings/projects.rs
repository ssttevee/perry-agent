//! Projects: add by git URL (clone) or init, and archive. Editors, owners and admins manage them.

use super::common::{
    Ctx, Flash, SectionEvent, button_row, choice, muted, rows_card, rows_stack, section_card,
    settings_row, spawn_op,
};
use crate::model::settings::{Caps, ProjectFields, build_project, error_text};
use crate::views::dialogs::error_line;
use crate::views::store_model::StoreModel;
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription,
    Window, div, prelude::*, px,
};
use perry_protocol::{Project, ProjectId, WorkspaceId};

pub struct ProjectsView {
    ctx: Ctx,
    model: Entity<StoreModel>,
    workspace: WorkspaceId,
    caps: Caps,
    is_clone: bool,
    slug: Entity<TextInput>,
    name: Entity<TextInput>,
    url: Entity<TextInput>,
    branch: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    confirm_archive: Option<ProjectId>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for ProjectsView {}

impl ProjectsView {
    /// Close the open confirm or form (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.confirm_archive.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn new(
        ctx: Ctx,
        model: Entity<StoreModel>,
        workspace: WorkspaceId,
        caps: Caps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let slug = cx.new(|cx| TextInput::single_line("Slug (default: the repository name)", cx));
        let name = cx.new(|cx| TextInput::single_line("Name (default: the slug)", cx));
        let url = cx.new(|cx| TextInput::single_line("https://git.example.org/team/app.git", cx));
        let branch = cx.new(|cx| TextInput::single_line("Default branch (default: main)", cx));
        let mut subs = vec![cx.observe(&model, |_, _, cx| cx.notify())];
        for input in [&slug, &name, &url, &branch] {
            subs.push(
                cx.subscribe_in(input, window, |this, _, _: &Submitted, window, cx| {
                    this.add(window, cx)
                }),
            );
        }
        let view = Self {
            ctx,
            model,
            workspace,
            caps,
            is_clone: true,
            slug,
            name,
            url,
            branch,
            error: None,
            busy: false,
            confirm_archive: None,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    pub fn set_caps(&mut self, caps: Caps, cx: &mut Context<Self>) {
        if self.caps != caps {
            self.caps = caps;
            cx.notify();
        }
    }

    /// Reload the projects into the store. The list reads from the store.
    pub fn reload(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.reload_projects(server, ws).await },
            |this, result, _, cx| {
                if let Err(e) = result {
                    this.error = Some(error_text(&e));
                    cx.notify();
                }
            },
        );
    }

    fn projects(&self, cx: &gpui::App) -> Vec<Project> {
        let model = self.model.read(cx);
        model
            .snapshot
            .server(self.ctx.server)
            .map(|s| {
                s.projects
                    .iter()
                    .filter(|p| p.workspace_id == self.workspace && p.archived_at.is_none())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_content {
            return;
        }
        let fields = ProjectFields {
            slug: self.slug.read(cx).text().to_owned(),
            name: self.name.read(cx).text().to_owned(),
            git_url: self.url.read(cx).text().to_owned(),
            branch: self.branch.read(cx).text().to_owned(),
        };
        let request = match build_project(self.is_clone, &fields) {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.error = None;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.create_project(server, ws, request).await },
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(p) => {
                        for input in [&this.slug, &this.name, &this.url, &this.branch] {
                            input.update(cx, |i, cx| i.set_text("", window, cx));
                        }
                        cx.emit(SectionEvent::Flash(Flash::Info(format!(
                            "Project {} added.",
                            p.name
                        ))));
                    }
                    // A clone can take long. A network error may hide a project that exists.
                    Err(e) => {
                        this.error = Some(error_text(&e));
                        this.reload(window, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn archive(&mut self, project: Project, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_content {
            return;
        }
        self.confirm_archive = None;
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.archive_project(server, &project).await },
            |this, result, _, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(SectionEvent::Flash(Flash::Info(
                        "Project archived. The files stay in the workspace container.".into(),
                    ))),
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for ProjectsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let can = self.caps.manage_content;
        let projects = self.projects(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        if projects.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted("No projects yet.", cx))
                    .into_any_element(),
            );
        }
        for (i, p) in projects.into_iter().enumerate() {
            let confirming = self.confirm_archive == Some(p.id);
            let id = p.id;
            let source = p
                .git_url
                .clone()
                .unwrap_or_else(|| "empty repository (git init)".to_owned());
            let desc = muted(
                format!("{} · {} · {}", p.slug, p.default_branch, source),
                cx,
            )
            .into_any_element();
            let control = if can {
                button_row()
                    .child(
                        button(
                            ("archive", i),
                            if confirming {
                                "Confirm archive"
                            } else {
                                "Archive"
                            },
                            Kind::Danger,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.confirm_archive == Some(id) {
                                    let project =
                                        this.projects(cx).into_iter().find(|x| x.id == id);
                                    if let Some(project) = project {
                                        this.archive(project, window, cx);
                                    }
                                } else {
                                    this.confirm_archive = Some(id);
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            rows.push(settings_row(p.name.clone(), Some(desc), control, stack).into_any_element());
        }
        let mut body = div().flex().flex_col().gap_4().child(rows_card(rows, cx));
        if can {
            let clone = self.is_clone;
            let input =
                |input: &Entity<TextInput>| div().w(px(320.)).max_w_full().child(input.clone());
            let mut form: Vec<AnyElement> = vec![
                settings_row(
                    "Source",
                    None,
                    button_row()
                        .child(choice("mode-clone", "Clone a git URL", clone, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.is_clone = true;
                                cx.notify();
                            }),
                        ))
                        .child(
                            choice("mode-init", "Empty repository", !clone, cx).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.is_clone = false;
                                    cx.notify();
                                }),
                            ),
                        ),
                    stack,
                )
                .into_any_element(),
            ];
            if clone {
                form.push(
                    settings_row("Git URL", None, input(&self.url), stack).into_any_element(),
                );
            }
            form.push(settings_row("Slug", None, input(&self.slug), stack).into_any_element());
            form.push(settings_row("Name", None, input(&self.name), stack).into_any_element());
            form.push(
                settings_row("Default branch", None, input(&self.branch), stack).into_any_element(),
            );
            form.push(
                settings_row(
                    if clone {
                        "Clone project"
                    } else {
                        "Create project"
                    },
                    None,
                    button(
                        "add-project",
                        if self.busy {
                            "Working… (a clone can take a while)"
                        } else if clone {
                            "Clone project"
                        } else {
                            "Create project"
                        },
                        Kind::Primary,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    stack,
                )
                .into_any_element(),
            );
            body = body
                .child(section_card("Add a project", form, cx))
                .children(error_line(&self.error, cx));
        } else {
            body = body.children(error_line(&self.error, cx)).child(muted(
                "Only editors, owners and instance admins can change projects.",
                cx,
            ));
        }
        body
    }
}

#[cfg(test)]
impl ProjectsView {
    pub(crate) fn test_add(
        &mut self,
        url: &str,
        slug: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_clone = !url.is_empty();
        self.url.update(cx, |i, cx| i.set_text(url, window, cx));
        self.slug.update(cx, |i, cx| i.set_text(slug, window, cx));
        self.add(window, cx);
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}
