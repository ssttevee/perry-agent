//! Schedules: list, create, edit, enable, delete, run now and the run history (design section 12).

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, card, choice, load_state, muted, rows_card,
    rows_stack, section_card, settings_row, spawn_op, title,
};
use crate::model::settings::{
    CHANGED_BY_SOMEONE_ELSE, Caps, ScheduleFields, catch_up_label, error_text, overlap_label,
    run_is_open, run_label, short_time, worktree_label,
};
use crate::theme::theme;
use crate::views::dialogs::{error_line, field};
use crate::views::store_model::StoreModel;
use crate::widgets::{Kind, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription,
    Window, div, prelude::*, px,
};
use perry_client_core::{Error, SessionKey};
use perry_protocol::{
    CatchUpPolicy, OverlapPolicy, Project, ProjectId, Schedule, ScheduleId, ScheduleRun,
    WorkspaceId, WorktreeMode,
};

/// The form for a new or an existing schedule. The text fields are in `Inputs`.
struct Form {
    /// `None` for a new schedule.
    editing: Option<Schedule>,
    choices: ScheduleFields,
}

struct Inputs {
    name: Entity<TextInput>,
    cron: Entity<TextInput>,
    timezone: Entity<TextInput>,
    prompt: Entity<TextInput>,
    model: Entity<TextInput>,
    branch: Entity<TextInput>,
}

pub struct SchedulesView {
    ctx: Ctx,
    model: Entity<StoreModel>,
    workspace: WorkspaceId,
    caps: Caps,
    schedules: Load<Vec<Schedule>>,
    generation: u64,
    selected: Option<ScheduleId>,
    runs: Load<Vec<ScheduleRun>>,
    runs_generation: u64,
    form: Option<Form>,
    inputs: Inputs,
    confirm_delete: Option<ScheduleId>,
    busy: bool,
    error: Option<String>,
    /// The last save or change got a 412: someone else changed the schedule. The form (if any)
    /// keeps the text of the user until the user presses Reload.
    conflict: bool,
    /// The next list load comes from the Reload button of the conflict banner.
    conflict_reload: bool,
    /// The connection count at the last change. A new connection can miss run events, so the
    /// history loads again.
    seen_connections: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for SchedulesView {}

const MODES: [WorktreeMode; 3] = [
    WorktreeMode::FreshWorktree,
    WorktreeMode::Checkout,
    WorktreeMode::FixedBranch,
];
const OVERLAPS: [OverlapPolicy; 3] = [
    OverlapPolicy::Skip,
    OverlapPolicy::Queue,
    OverlapPolicy::Parallel,
];
const CATCH_UPS: [CatchUpPolicy; 2] = [CatchUpPolicy::Skip, CatchUpPolicy::RunOnce];

impl SchedulesView {
    /// Close the open confirm or form (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = if self.confirm_delete.take().is_some() {
            true
        } else if self.form.take().is_some() {
            self.error = None;
            true
        } else {
            false
        };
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
        let inputs = Inputs {
            name: cx.new(|cx| TextInput::single_line("Name, for example Nightly tests", cx)),
            cron: cx.new(|cx| TextInput::single_line("0 3 * * *", cx)),
            timezone: cx.new(|cx| TextInput::single_line("UTC or Europe/Berlin", cx)),
            prompt: cx.new(|cx| TextInput::multiline("What the agent must do", 5, cx)),
            model: cx.new(|cx| TextInput::single_line("Model ID (optional)", cx)),
            branch: cx.new(|cx| TextInput::single_line("Branch (only for a fixed branch)", cx)),
        };
        let mut view = Self {
            ctx,
            workspace,
            caps,
            schedules: Load::Loading,
            generation: 0,
            selected: None,
            runs: Load::Loading,
            runs_generation: 0,
            form: None,
            inputs,
            confirm_delete: None,
            busy: false,
            error: None,
            conflict: false,
            conflict_reload: false,
            seen_connections: 0,
            _subs: vec![cx.observe_in(&model, window, |this, _, window, cx| {
                // The store model also changes for each `schedule_run` event, so this view
                // shows a new run at once (it reads the runs of the store in `render`).
                let connections = this.connections(cx);
                if connections > this.seen_connections && this.selected.is_some() {
                    this.load_runs(window, cx);
                }
                this.seen_connections = connections;
                cx.notify();
            })],
            model,
        };
        view.seen_connections = view.connections(cx);
        view.reload(window, cx);
        view
    }

    pub fn set_caps(&mut self, caps: Caps, cx: &mut Context<Self>) {
        if self.caps != caps {
            self.caps = caps;
            if !caps.manage_content {
                self.form = None;
            }
            cx.notify();
        }
    }

    fn connections(&self, cx: &gpui::App) -> u64 {
        self.model
            .read(cx)
            .snapshot
            .server(self.ctx.server)
            .map_or(0, |s| s.connections)
    }

    /// The runs of the selected schedule. The store merges the history and the live events.
    fn runs_now(&self) -> Vec<ScheduleRun> {
        self.selected
            .map(|id| self.ctx.store.live_schedule_runs(self.ctx.server, id))
            .unwrap_or_default()
    }

    fn projects(&self, cx: &gpui::App) -> Vec<Project> {
        self.model
            .read(cx)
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

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.schedules(server, ws).await },
            move |this, result, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(items) => {
                        let keep = this.selected.filter(|id| items.iter().any(|s| s.id == *id));
                        let changed = keep != this.selected;
                        this.selected = keep;
                        this.schedules = Load::Ready(items);
                        if changed {
                            this.runs = Load::Loading;
                        }
                        if this.selected.is_some() {
                            this.load_runs(window, cx);
                        }
                        // The user pressed Reload after a 412: show the new version in the form.
                        if std::mem::take(&mut this.conflict_reload) {
                            let fresh = this.selected_schedule().cloned();
                            if let (Some(fresh), true) = (fresh, this.form.is_some()) {
                                this.open_form(Some(fresh), window, cx);
                            }
                        }
                    }
                    Err(e) => this.schedules = Load::Failed(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn load_runs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        self.runs_generation += 1;
        let generation = self.runs_generation;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.schedule_runs(server, id).await },
            move |this, result, _, cx| {
                // A late answer of another schedule or an older load is dropped.
                if this.runs_generation != generation || this.selected != Some(id) {
                    return;
                }
                this.runs = match result {
                    Ok(items) => Load::Ready(items),
                    Err(e) => Load::Failed(error_text(&e)),
                };
                cx.notify();
            },
        );
    }

    fn select(&mut self, id: ScheduleId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.form = None;
        self.confirm_delete = None;
        self.error = None;
        self.runs = Load::Loading;
        self.load_runs(window, cx);
        cx.notify();
    }

    fn selected_schedule(&self) -> Option<&Schedule> {
        let id = self.selected?;
        self.schedules.ready()?.iter().find(|s| s.id == id)
    }

    fn open_form(
        &mut self,
        existing: Option<Schedule>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.caps.manage_content {
            return;
        }
        let projects = self.projects(cx);
        let mut fields = match &existing {
            Some(s) => ScheduleFields::from_schedule(s),
            None => ScheduleFields::default(),
        };
        if existing.is_none() && projects.len() == 1 {
            fields.project = Some(projects[0].id);
        }
        let set =
            |input: &Entity<TextInput>, text: &str, window: &mut Window, cx: &mut Context<Self>| {
                input.update(cx, |i, cx| i.set_text(text, window, cx));
            };
        set(&self.inputs.name, &fields.name, window, cx);
        set(&self.inputs.cron, &fields.cron, window, cx);
        set(&self.inputs.timezone, &fields.timezone, window, cx);
        set(&self.inputs.prompt, &fields.prompt, window, cx);
        set(&self.inputs.model, &fields.model, window, cx);
        set(&self.inputs.branch, &fields.branch, window, cx);
        self.form = Some(Form {
            editing: existing,
            choices: fields,
        });
        self.error = None;
        self.conflict = false;
        cx.notify();
    }

    fn form_fields(&self, cx: &gpui::App) -> Option<ScheduleFields> {
        let form = self.form.as_ref()?;
        let mut f = form.choices.clone();
        f.name = self.inputs.name.read(cx).text().to_owned();
        f.cron = self.inputs.cron.read(cx).text().to_owned();
        f.timezone = self.inputs.timezone.read(cx).text().to_owned();
        f.prompt = self.inputs.prompt.read(cx).text().to_owned();
        f.model = self.inputs.model.read(cx).text().to_owned();
        f.branch = self.inputs.branch.read(cx).text().to_owned();
        Some(f)
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_content {
            return;
        }
        let Some(fields) = self.form_fields(cx) else {
            return;
        };
        let editing = self.form.as_ref().and_then(|f| f.editing.clone());
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        self.busy = true;
        self.error = None;
        match editing {
            None => {
                let request = match fields.to_create() {
                    Ok(r) => r,
                    Err(e) => {
                        self.busy = false;
                        self.error = Some(e);
                        cx.notify();
                        return;
                    }
                };
                spawn_op(
                    window,
                    cx,
                    async move { store.create_schedule(server, ws, request).await },
                    |this, result, window, cx| this.saved(result, window, cx),
                );
            }
            Some(old) => {
                let request = match fields.to_update(&old) {
                    Ok(r) => r,
                    Err(e) => {
                        self.busy = false;
                        self.error = Some(e);
                        cx.notify();
                        return;
                    }
                };
                let id = old.id;
                let revision = (old.revision > 0).then_some(old.revision);
                spawn_op(
                    window,
                    cx,
                    async move { store.update_schedule(server, id, request, revision).await },
                    |this, result, window, cx| this.saved(result, window, cx),
                );
            }
        }
        cx.notify();
    }

    fn saved(
        &mut self,
        result: perry_client_core::Result<Schedule>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        match result {
            Ok(s) => {
                self.form = None;
                self.selected = Some(s.id);
                self.runs = Load::Loading;
                cx.emit(SectionEvent::Flash(Flash::Info(format!(
                    "Schedule {} saved.",
                    s.name
                ))));
                self.reload(window, cx);
            }
            // Someone else changed the schedule. The form keeps the text of the user.
            Err(e) if e.is_precondition_failed() => self.conflict = true,
            // The form stays open with the text of the user.
            Err(e) => self.error = Some(error_text(&e)),
        }
        cx.notify();
    }

    /// Load the schedules again after a conflict. The form then shows the new version.
    fn reload_after_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conflict = false;
        self.conflict_reload = true;
        self.reload(window, cx);
    }

    fn run_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        if self.busy || !self.caps.manage_content {
            return;
        }
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.run_schedule(server, id).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => cx.emit(SectionEvent::Flash(Flash::Info("Run started.".into()))),
                    Err(Error::Api {
                        status: 409,
                        message,
                        ..
                    }) => {
                        this.error = Some(format!(
                            "A run of this schedule is still open, so \"Run now\" waits ({message})."
                        ));
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                if this.selected == Some(id) {
                    this.load_runs(window, cx);
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn toggle_enabled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.selected_schedule().cloned() else {
            return;
        };
        if self.busy || !self.caps.manage_content {
            return;
        }
        self.busy = true;
        self.error = None;
        let request = perry_protocol::rest::UpdateScheduleRequest {
            enabled: Some(!s.enabled),
            ..Default::default()
        };
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        let revision = (s.revision > 0).then_some(s.revision);
        spawn_op(
            window,
            cx,
            async move { store.update_schedule(server, s.id, request, revision).await },
            |this, result, window, cx| {
                this.busy = false;
                if let Err(e) = result {
                    this.error = Some(error_text(&e));
                }
                this.reload(window, cx);
            },
        );
        cx.notify();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        if self.busy || !self.caps.manage_content {
            return;
        }
        self.confirm_delete = None;
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.delete_schedule(server, id).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        if this.selected == Some(id) {
                            this.selected = None;
                        }
                        cx.emit(SectionEvent::Flash(Flash::Info("Schedule deleted.".into())));
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                this.reload(window, cx);
            },
        );
        cx.notify();
    }

    // ---- render ----

    fn conflict_banner(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        card(cx)
            .child(div().text_color(t.warn).child(format!(
                "{CHANGED_BY_SOMEONE_ELSE} Your text stays in the form until you reload."
            )))
            .child(button_row().child(
                button("reload-conflict", "Reload", Kind::Primary, cx).on_click(
                    cx.listener(|this, _, window, cx| this.reload_after_conflict(window, cx)),
                ),
            ))
            .into_any_element()
    }

    fn render_list(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.schedules, cx) {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(items) = &self.schedules {
            if items.is_empty() {
                rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("No schedules yet.", cx))
                        .into_any_element(),
                );
            }
            for (i, s) in items.iter().enumerate() {
                let id = s.id;
                let on = self.selected == Some(id) && self.form.is_none();
                let desc = muted(
                    format!(
                        "{} {}{}",
                        s.cron,
                        s.timezone,
                        if s.enabled { "" } else { " · off" }
                    ),
                    cx,
                )
                .into_any_element();
                rows.push(
                    settings_row(
                        s.name.clone(),
                        Some(desc),
                        choice(("schedule", i), if on { "Viewing" } else { "View" }, on, cx)
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.select(id, window, cx)),
                            ),
                        stack,
                    )
                    .into_any_element(),
                );
            }
        }
        if self.caps.manage_content {
            rows.push(
                settings_row(
                    "New schedule",
                    Some(muted("Run a prompt at a set time.", cx).into_any_element()),
                    button("new-schedule", "New schedule", Kind::Primary, cx).on_click(
                        cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                    ),
                    stack,
                )
                .into_any_element(),
            );
        }
        rows_card(rows, cx).into_any_element()
    }

    fn render_form(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(form) = &self.form else {
            return div().into_any_element();
        };
        let c = &form.choices;
        let projects = self.projects(cx);
        let mut project_row = button_row();
        if projects.is_empty() {
            project_row =
                project_row.child(muted("This workspace has no project. Add one first.", cx));
        }
        for (i, p) in projects.iter().enumerate() {
            let id: ProjectId = p.id;
            project_row = project_row.child(
                choice(("sp", i), p.name.clone(), c.project == Some(id), cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(f) = &mut this.form {
                            f.choices.project = Some(id);
                        }
                        cx.notify();
                    },
                )),
            );
        }
        let mut modes = button_row();
        for (i, mode) in MODES.iter().copied().enumerate() {
            modes = modes.child(
                choice(
                    ("mode", i),
                    worktree_label(mode),
                    c.worktree_mode == mode,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = &mut this.form {
                        f.choices.worktree_mode = mode;
                    }
                    cx.notify();
                })),
            );
        }
        let mut overlaps = button_row();
        for (i, o) in OVERLAPS.iter().copied().enumerate() {
            overlaps = overlaps.child(
                choice(("ov", i), overlap_label(o), c.overlap == o, cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(f) = &mut this.form {
                            f.choices.overlap = o;
                        }
                        cx.notify();
                    },
                )),
            );
        }
        let mut catch_ups = button_row();
        for (i, o) in CATCH_UPS.iter().copied().enumerate() {
            catch_ups = catch_ups.child(
                choice(("cu", i), catch_up_label(o), c.catch_up == o, cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(f) = &mut this.form {
                            f.choices.catch_up = o;
                        }
                        cx.notify();
                    },
                )),
            );
        }
        let label = |text: &str| muted(text.to_owned(), cx);
        let editing = form.editing.is_some();
        card(cx)
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(title(if editing {
                "Edit schedule"
            } else {
                "New schedule"
            }))
            .child(field("Name", &self.inputs.name, cx))
            .child(label("Project"))
            .child(project_row)
            .child(field(
                "Cron (minute hour day month weekday)",
                &self.inputs.cron,
                cx,
            ))
            .child(field("Time zone (IANA name)", &self.inputs.timezone, cx))
            .child(field("Prompt", &self.inputs.prompt, cx))
            .child(field("Model", &self.inputs.model, cx))
            .child(label("Worktree mode"))
            .child(modes)
            .when(c.worktree_mode == WorktreeMode::FixedBranch, |d| {
                d.child(field("Branch", &self.inputs.branch, cx))
                    .child(muted(
                        "The workspace container cannot check out a fixed branch yet. Runs with this mode fail.",
                        cx,
                    ))
            })
            .child(label("When a run is still open at the next start"))
            .child(overlaps)
            .child(label("After downtime"))
            .child(catch_ups)
            .child(
                choice(
                    "enabled",
                    if c.enabled { "Enabled" } else { "Disabled" },
                    c.enabled,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = &mut this.form {
                        f.choices.enabled = !f.choices.enabled;
                    }
                    cx.notify();
                })),
            )
            .when(self.conflict, |d| d.child(self.conflict_banner(cx)))
            .children(error_line(&self.error, cx))
            .child(
                button_row()
                    .child(
                        button("form-cancel", "Cancel", Kind::Plain, cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.form = None;
                                this.error = None;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        button(
                            "form-save",
                            if self.busy { "Saving…" } else { "Save" },
                            Kind::Primary,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_detail(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let Some(s) = self.selected_schedule().cloned() else {
            return div()
                .child(muted("Select a schedule, or create one.", cx))
                .children(error_line(&self.error, cx))
                .into_any_element();
        };
        let can = self.caps.manage_content;
        let project = self
            .projects(cx)
            .into_iter()
            .find(|p| Some(p.id) == s.project_id)
            .map_or_else(|| "none".to_owned(), |p| p.name);
        let info = |label: &str, value: String| {
            settings_row(
                label.to_owned(),
                None,
                div().max_w(px(520.)).child(value),
                stack,
            )
            .into_any_element()
        };
        let mut rows: Vec<AnyElement> = vec![
            info("Project", project),
            info("Rule", format!("{} ({})", s.cron, s.timezone)),
            info(
                "Next run",
                s.next_run_at
                    .as_deref()
                    .map_or_else(|| "none".to_owned(), short_time),
            ),
            info("Worktree", worktree_label(s.worktree_mode).to_owned()),
            info("Overlap", overlap_label(s.overlap).to_owned()),
            info("Catch up", catch_up_label(s.catch_up).to_owned()),
            info("Model", s.model.clone().unwrap_or_else(|| "default".into())),
            info("Enabled", if s.enabled { "yes" } else { "no" }.to_owned()),
            info("Prompt", s.prompt.clone()),
        ];
        if can {
            let confirming = self.confirm_delete == Some(s.id);
            let actions = button_row()
                .child(
                    button(
                        "run-now",
                        if self.busy { "Working…" } else { "Run now" },
                        Kind::Primary,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.run_now(window, cx))),
                )
                .child(
                    button("edit-schedule", "Edit", Kind::Plain, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            let s = this.selected_schedule().cloned();
                            this.open_form(s, window, cx);
                        },
                    )),
                )
                .child(
                    button(
                        "toggle-schedule",
                        if s.enabled { "Disable" } else { "Enable" },
                        Kind::Plain,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_enabled(window, cx))),
                )
                .child(
                    button(
                        "delete-schedule",
                        if confirming {
                            "Confirm delete"
                        } else {
                            "Delete"
                        },
                        Kind::Danger,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.confirm_delete == this.selected {
                            this.delete(window, cx);
                        } else {
                            this.confirm_delete = this.selected;
                            cx.notify();
                        }
                    })),
                );
            rows.push(settings_row("Actions", None, actions, stack).into_any_element());
        }
        // The run history. The runs come from the store, which merges the history answer and
        // the `schedule_run` events, so a new run shows at once.
        let mut history: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.runs, cx) {
            history.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(_) = &self.runs {
            let runs = self.runs_now();
            if runs.is_empty() {
                history.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("No runs yet.", cx))
                        .into_any_element(),
                );
            }
            for (i, run) in runs.iter().enumerate() {
                let color = match run.outcome.as_deref() {
                    Some("success") => t.ok,
                    Some("failed") => t.error,
                    None | Some("") => t.warn,
                    _ => t.muted,
                };
                let session = run
                    .session_id
                    .map(|id| SessionKey::new(self.ctx.server, id));
                let started = run
                    .started_at
                    .as_deref()
                    .map_or_else(|| "not started".to_owned(), short_time);
                let control = button_row()
                    .child(
                        div()
                            .text_color(color)
                            .font_weight(if run_is_open(run) {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .child(run_label(run)),
                    )
                    .when_some(session, |d, key| {
                        d.child(
                            button(("run-session", i), "Open session", Kind::Plain, cx).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    cx.emit(SectionEvent::OpenSession(key))
                                }),
                            ),
                        )
                    });
                history.push(
                    settings_row(
                        short_time(&run.planned_at),
                        Some(muted(format!("started {started}"), cx).into_any_element()),
                        control,
                        stack,
                    )
                    .into_any_element(),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(section_card(&s.name, rows, cx))
            .children(error_line(&self.error, cx))
            .when(self.conflict, |d| d.child(self.conflict_banner(cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(section_card("Run history", history, cx))
                    .child(button_row().child(
                        button("reload-runs", "Reload", Kind::Plain, cx).on_click(
                            cx.listener(|this, _, window, cx| this.load_runs(window, cx)),
                        ),
                    )),
            )
            .into_any_element()
    }
}

impl Render for SchedulesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let main = if self.form.is_some() {
            self.render_form(cx)
        } else {
            self.render_detail(stack, cx)
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .when(!self.caps.manage_content, |d| {
                d.child(muted(
                    "Only editors, owners and instance admins can change schedules.",
                    cx,
                ))
            })
            .child(self.render_list(stack, cx))
            .child(main)
    }
}

#[cfg(test)]
impl SchedulesView {
    pub(crate) fn test_names(&self) -> Vec<String> {
        self.schedules
            .ready()
            .map(|s| s.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn test_runs(&self) -> Vec<String> {
        match &self.runs {
            Load::Ready(_) => self.runs_now().iter().map(run_label).collect(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn test_select_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.schedules.ready().and_then(|s| s.first()).map(|s| s.id);
        if let Some(id) = id {
            self.select(id, window, cx);
        }
    }

    pub(crate) fn test_run_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_now(window, cx);
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Fill the form for a new schedule and save it.
    pub(crate) fn test_create(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(None, window, cx);
        self.inputs
            .name
            .update(cx, |i, cx| i.set_text(name, window, cx));
        self.inputs
            .prompt
            .update(cx, |i, cx| i.set_text("do it", window, cx));
        self.submit(window, cx);
    }

    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn test_conflict(&self) -> bool {
        self.conflict
    }

    /// Open the form of the selected schedule and change its name.
    pub(crate) fn test_edit_name(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = self.selected_schedule().cloned();
        self.open_form(s, window, cx);
        self.inputs
            .name
            .update(cx, |i, cx| i.set_text(name, window, cx));
    }

    pub(crate) fn test_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(window, cx);
    }

    pub(crate) fn test_reload_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_after_conflict(window, cx);
    }

    pub(crate) fn test_form_name(&self, cx: &gpui::App) -> String {
        self.inputs.name.read(cx).text().to_owned()
    }

    pub(crate) fn test_open_new_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(None, window, cx);
    }

    pub(crate) fn test_form_open(&self) -> bool {
        self.form.is_some()
    }
}
