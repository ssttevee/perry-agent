//! Instance > Runners (instance admins, design-v6 section 7, WI-091).
//!
//! The page lists the executors of the instance. "Add executor" makes an enrollment token and
//! shows one install command for Linux and macOS, one for Windows (PowerShell) and one for Docker. The page shows "Waiting for the executor"
//! until the list has an online runner with the planned name. The unique name of the runner is
//! the link: the enrollment answer has no executor id. A row opens a form for the name, the
//! user labels and the access. "Revoke" needs a second click.
//!
//! The list lives in the store. The page loads it when it opens and after each change of its
//! own (a change of the name, the labels or the access sends no event). The `executor_status`
//! event updates the status dots.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, card, load_state, muted, rows_card, rows_stack,
    settings_row, spawn_op,
};
use crate::model::runners::{
    check_name, executor_os, labels_from_rows, os_arch, os_icon, os_name, user_label_rows,
};
use crate::model::settings::{error_text, short_time};
use crate::theme::{CODE_FONT, theme};
use crate::views::dialogs::error_line;
use crate::views::store_model::{ModelEvent, StoreModel};
use crate::widgets::{Kind, Submitted, TextInput, button, icon};
use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FontWeight,
    IntoElement, Render, Subscription, Window, div, prelude::*, px,
};
use perry_protocol::executor::{ExecutorInfo, ExecutorStatus};
use perry_protocol::rest::{Enrollment, UpdateExecutorRequest};
use perry_protocol::{ExecutorId, Workspace, WorkspaceId};
use std::collections::BTreeSet;

/// The "Add executor" panel.
enum Add {
    /// The user types the name.
    Name(Entity<TextInput>),
    /// The server made the token.
    Token {
        name: String,
        enrollment: Enrollment,
        /// The block that the user copied last: `token`, `macos`, `linux` or `windows`.
        copied: Option<&'static str>,
    },
}

/// The edit form of one runner.
struct Edit {
    id: ExecutorId,
    title: String,
    name: Entity<TextInput>,
    labels: Vec<(Entity<TextInput>, Entity<TextInput>)>,
    all_workspaces: bool,
    selected: BTreeSet<WorkspaceId>,
    confirm_revoke: bool,
}

pub struct RunnersView {
    ctx: Ctx,
    load: Load<()>,
    generation: u64,
    add: Option<Add>,
    /// Counts the opens and the closes of the add panel. An answer that comes after a close
    /// is dropped, so a token never comes back after Cancel.
    add_epoch: u64,
    edit: Option<Edit>,
    /// The revoked runner that waits for the confirm of a delete.
    confirm_delete: Option<ExecutorId>,
    error: Option<String>,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for RunnersView {}

impl RunnersView {
    pub fn new(
        ctx: Ctx,
        model: &Entity<StoreModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server = ctx.server;
        let subs = vec![cx.subscribe(model, move |_, _, e: &ModelEvent, cx| {
            if matches!(e, ModelEvent::Executors(s) if *s == server) {
                cx.notify();
            }
        })];
        let mut view = Self {
            ctx,
            load: Load::Loading,
            generation: 0,
            add: None,
            add_epoch: 0,
            edit: None,
            confirm_delete: None,
            error: None,
            busy: false,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    fn executors(&self) -> Vec<ExecutorInfo> {
        let mut list = self.ctx.store.executors(self.ctx.server);
        list.sort_by_key(|e| e.name.to_lowercase());
        list
    }

    fn workspaces(&self) -> Vec<Workspace> {
        self.ctx.store.workspaces(self.ctx.server)
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.load_executors(server).await },
            move |this, result, _, cx| {
                if this.generation != generation {
                    return;
                }
                this.load = match result {
                    Ok(_) => Load::Ready(()),
                    Err(e) => Load::Failed(error_text(&e)),
                };
                cx.notify();
            },
        );
        cx.notify();
    }

    // ---- add ----

    fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::single_line("A name, for example mac-mini", cx));
        self.subs_push(
            cx.subscribe_in(&input, window, |this, _, _: &Submitted, window, cx| {
                this.create_enrollment(window, cx)
            }),
        );
        crate::widgets::input::focus_input(&input, window, cx);
        self.add = Some(Add::Name(input));
        self.add_epoch += 1;
        self.edit = None;
        self.error = None;
        cx.notify();
    }

    fn subs_push(&mut self, sub: Subscription) {
        self._subs.push(sub);
    }

    fn create_enrollment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Add::Name(input)) = &self.add else {
            return;
        };
        if self.busy {
            return;
        }
        let name = match check_name(input.read(cx).text()) {
            Ok(n) => n,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        let planned = name.clone();
        let epoch = self.add_epoch;
        spawn_op(
            window,
            cx,
            async move { store.create_enrollment(server, &name).await },
            move |this, result, _, cx| {
                this.busy = false;
                if this.add_epoch != epoch {
                    // The user closed the panel. Drop the token.
                    cx.notify();
                    return;
                }
                match result {
                    Ok(enrollment) => {
                        this.add = Some(Add::Token {
                            name: planned,
                            enrollment,
                            copied: None,
                        })
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn copy(&mut self, what: &'static str, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        if let Some(Add::Token { copied, .. }) = &mut self.add {
            *copied = Some(what);
        }
        cx.notify();
    }

    fn close_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add = None;
        self.add_epoch += 1;
        self.error = None;
        // The runner may have connected after the last event.
        self.reload(window, cx);
    }

    /// `true` when the new runner is online.
    fn enrolled_online(&self, name: &str) -> bool {
        self.executors()
            .iter()
            .any(|e| e.name == name && e.status == ExecutorStatus::Online && e.revoked_at.is_none())
    }

    // ---- edit ----

    fn label_row(
        &mut self,
        key: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<TextInput>, Entity<TextInput>) {
        let k = cx.new(|cx| TextInput::single_line("key", cx));
        let v = cx.new(|cx| TextInput::single_line("value", cx));
        k.update(cx, |i, cx| i.set_text(key, window, cx));
        v.update(cx, |i, cx| i.set_text(value, window, cx));
        (k, v)
    }

    fn open_edit(&mut self, executor: &ExecutorInfo, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| TextInput::single_line("Name", cx));
        name.update(cx, |i, cx| i.set_text(&executor.name, window, cx));
        let mut labels = Vec::new();
        for (k, v) in user_label_rows(executor) {
            labels.push(self.label_row(&k, &v, window, cx));
        }
        self.edit = Some(Edit {
            id: executor.id,
            title: executor.name.clone(),
            name,
            labels,
            all_workspaces: executor.workspaces.is_none(),
            selected: executor
                .workspaces
                .clone()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            confirm_revoke: false,
        });
        self.add = None;
        self.add_epoch += 1;
        self.error = None;
        cx.notify();
    }

    fn add_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.label_row("", "", window, cx);
        if let Some(edit) = &mut self.edit {
            edit.labels.push(row);
            cx.notify();
        }
    }

    fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.edit else { return };
        if self.busy {
            return;
        }
        let name = match check_name(edit.name.read(cx).text()) {
            Ok(n) => n,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        let rows: Vec<(String, String)> = edit
            .labels
            .iter()
            .map(|(k, v)| (k.read(cx).text().to_owned(), v.read(cx).text().to_owned()))
            .collect();
        let labels = match labels_from_rows(&rows) {
            Ok(l) => l,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        let workspaces = if edit.all_workspaces {
            None
        } else {
            Some(edit.selected.iter().copied().collect())
        };
        let request = UpdateExecutorRequest {
            name: Some(name),
            labels: Some(labels),
            workspaces: Some(workspaces),
        };
        let id = edit.id;
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.update_executor(server, id, request).await },
            move |this, result, _, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        if this.edit.as_ref().is_some_and(|e| e.id == id) {
                            this.edit = None;
                        }
                        cx.emit(SectionEvent::Flash(Flash::Info(
                            "Executor saved.".to_owned(),
                        )));
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn revoke(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.edit else { return };
        if self.busy {
            return;
        }
        if !edit.confirm_revoke {
            edit.confirm_revoke = true;
            cx.notify();
            return;
        }
        let (id, title) = (edit.id, edit.title.clone());
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.revoke_executor(server, id).await },
            move |this, result, _, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        if this.edit.as_ref().is_some_and(|e| e.id == id) {
                            this.edit = None;
                        }
                        cx.emit(SectionEvent::Flash(Flash::Info(format!(
                            "Executor {title} revoked."
                        ))));
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// The "Delete" button of a revoked row: the first click asks, the second one deletes.
    fn delete(&mut self, executor: &ExecutorInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || executor.revoked_at.is_none() {
            return;
        }
        if self.confirm_delete != Some(executor.id) {
            self.confirm_delete = Some(executor.id);
            cx.notify();
            return;
        }
        let (id, name) = (executor.id, executor.name.clone());
        self.confirm_delete = None;
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.delete_executor(server, id).await },
            move |this, result, _, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(SectionEvent::Flash(Flash::Info(format!(
                        "Executor {name} deleted."
                    )))),
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Close the open confirm or form, the innermost first (`Escape`). Returns `true` if
    /// something closed. A close of the add panel drops a late answer of the server.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.confirm_delete.take().is_some() {
            cx.notify();
            return true;
        }
        if let Some(edit) = &mut self.edit {
            if std::mem::take(&mut edit.confirm_revoke) {
                cx.notify();
                return true;
            }
            self.edit = None;
            self.error = None;
            cx.notify();
            return true;
        }
        if self.add.is_some() {
            self.close_add(window, cx);
            cx.notify();
            return true;
        }
        false
    }

    // ---- render ----

    fn status_dot(&self, status: ExecutorStatus, revoked: bool, cx: &gpui::App) -> gpui::Div {
        let t = theme(cx);
        let color = if revoked {
            t.error
        } else if status == ExecutorStatus::Online {
            t.ok
        } else {
            t.muted
        };
        div().flex_none().size(px(8.)).rounded_full().bg(color)
    }

    fn render_row(
        &self,
        index: usize,
        e: &ExecutorInfo,
        workspaces: &[Workspace],
        stack: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let revoked = e.revoked_at.is_some();
        let os = executor_os(e);
        let mut chips = div().flex().flex_row().flex_wrap().gap_1();
        for (k, v) in &e.user_labels {
            chips = chips.child(
                div()
                    .px_2()
                    .rounded_md()
                    .bg(t.active)
                    .text_size(px(11.))
                    .text_color(t.secondary)
                    .child(if v.is_empty() {
                        k.clone()
                    } else {
                        format!("{k}={v}")
                    }),
            );
        }
        let mut facts: Vec<String> = Vec::new();
        let arch = os_arch(e);
        if !arch.is_empty() {
            facts.push(format!("{} · {arch}", os_name(os)));
        }
        if let Some(v) = &e.version {
            facts.push(format!("v{v}"));
        }
        facts.push(match (&e.last_seen_at, e.status) {
            (_, ExecutorStatus::Online) => "online".to_owned(),
            (Some(t), _) => format!("last seen {}", short_time(t)),
            (None, _) => "never connected".to_owned(),
        });
        if let Some(a) = &e.last_address {
            facts.push(a.clone());
        }
        if revoked {
            facts.push("revoked".to_owned());
        }
        facts.push(crate::model::runners::access_text(
            &e.workspaces,
            workspaces,
        ));
        let desc = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted(facts.join(" · "), cx))
            .when(!e.user_labels.is_empty(), |d| d.child(chips))
            .into_any_element();
        let label = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(self.status_dot(e.status, revoked, cx))
            .child(icon(os_icon(os), t.muted))
            .child(e.name.clone());
        let executor = e.clone();
        let deleting = self.confirm_delete == Some(e.id);
        let to_delete = e.clone();
        settings_row(
            label,
            Some(desc),
            div()
                .flex()
                .flex_row()
                .gap_2()
                .when(!revoked, |d| {
                    d.child(
                        button(("edit-runner", index), "Edit", Kind::Plain, cx).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.open_edit(&executor, window, cx)
                            }),
                        ),
                    )
                })
                .when(revoked, |d| {
                    d.child(
                        button(
                            ("delete-runner", index),
                            if deleting { "Confirm delete" } else { "Delete" },
                            Kind::Danger,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.delete(&to_delete, window, cx),
                        )),
                    )
                })
                .when(revoked && deleting, |d| {
                    d.child(
                        button(("cancel-delete-runner", index), "Cancel", Kind::Plain, cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_delete = None;
                                cx.notify();
                            })),
                    )
                }),
            stack,
        )
        .into_any_element()
    }

    fn command_block(
        &self,
        id: &'static str,
        title: &str,
        command: &str,
        copied: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let text = command.to_owned();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(title.to_owned()),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .bg(t.code_bg)
                    .child(
                        div()
                            .id(format!("command-{id}"))
                            .flex_1()
                            .min_w_0()
                            .font_family(CODE_FONT)
                            .text_size(px(12.))
                            .text_color(t.code_text)
                            .child(command.to_owned()),
                    )
                    .child(
                        button(
                            format!("copy-command-{id}"),
                            if copied { "Copied" } else { "Copy" },
                            Kind::Plain,
                            cx,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.copy(id, text.clone(), cx)),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_add(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = theme(cx).clone();
        match &self.add {
            None => None,
            Some(Add::Name(input)) => {
                let input = input.clone();
                Some(
                    card(cx)
                        .gap_3()
                        .child(div().font_weight(FontWeight::MEDIUM).child("Add executor"))
                        .child(muted(
                            "Give the executor a name. Perry then shows the commands that enroll it.",
                            cx,
                        ))
                        .child(input)
                        .child(
                            button_row()
                                .child(
                                    button(
                                        "create-enrollment",
                                        if self.busy {
                                            "Working…"
                                        } else {
                                            "Create token"
                                        },
                                        Kind::Primary,
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| this.create_enrollment(window, cx),
                                    )),
                                )
                                .child(button("cancel-add", "Cancel", Kind::Plain, cx).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.add = None;
                                        this.add_epoch += 1;
                                        this.error = None;
                                        cx.notify();
                                    }),
                                )),
                        )
                        .into_any_element(),
                )
            }
            Some(Add::Token {
                name,
                enrollment,
                copied,
            }) => {
                let connected = self.enrolled_online(name);
                let (name, enrollment, copied) = (name.clone(), enrollment.clone(), *copied);
                let status = if connected {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(t.ok)
                        .child(icon("check", t.ok))
                        .child(format!("Connected: {name}"))
                } else {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(t.muted)
                        .child(icon("clock", t.muted))
                        .child("Waiting for the executor")
                };
                Some(
                    card(cx)
                        .gap_3()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(format!("Add executor: {name}")),
                        )
                        .child(muted(
                            format!(
                                "Run one of these commands on the machine. It installs the executor as a \
                                 service. The token works once and expires at {}. Perry shows it \
                                 only now.",
                                short_time(&enrollment.expires_at)
                            ),
                            cx,
                        ))
                        .children(enrollment.note.as_ref().map(|note| muted(note.clone(), cx)))
                        .child(self.command_block(
                            "token",
                            "Token",
                            &enrollment.token,
                            copied == Some("token"),
                            cx,
                        ))
                        .child(self.command_block(
                            "unix",
                            "Linux / macOS (a terminal)",
                            &enrollment.commands.linux,
                            copied == Some("unix"),
                            cx,
                        ))
                        .child(self.command_block(
                            "windows",
                            "Windows (PowerShell)",
                            &enrollment.commands.windows,
                            copied == Some("windows"),
                            cx,
                        ))
                        .children((!enrollment.commands.docker.is_empty()).then(|| {
                            self.command_block(
                                "docker",
                                "Docker",
                                &enrollment.commands.docker,
                                copied == Some("docker"),
                                cx,
                            )
                        }))
                        .child(status)
                        .child(button_row().child(
                            button("close-add", "Done", Kind::Primary, cx).on_click(
                                cx.listener(|this, _, window, cx| this.close_add(window, cx)),
                            ),
                        ))
                        .into_any_element(),
                )
            }
        }
    }

    fn render_edit(&mut self, stack: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = theme(cx).clone();
        let workspaces = self.workspaces();
        let busy = self.busy;
        let edit = self.edit.as_ref()?;
        let mut label_rows = div().flex().flex_col().gap_2();
        for (i, (k, v)) in edit.labels.iter().enumerate() {
            label_rows = label_rows.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(k.clone()))
                    .child(div().flex_1().min_w_0().child(v.clone()))
                    .child(
                        div()
                            .id(("remove-label", i))
                            .flex_none()
                            .p_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|d| d.bg(t.hover))
                            .child(icon("x", t.muted))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(edit) = &mut this.edit
                                    && i < edit.labels.len()
                                {
                                    edit.labels.remove(i);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        label_rows = label_rows.child(
            div().child(
                button("add-label", "+ Add label", Kind::Plain, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.add_label(window, cx))),
            ),
        );
        let mut access = div().flex().flex_col().gap_1().child(self.checkbox(
            "access-all",
            "All workspaces",
            edit.all_workspaces,
            cx.listener(|this, _, _, cx| {
                if let Some(edit) = &mut this.edit {
                    edit.all_workspaces = !edit.all_workspaces;
                }
                cx.notify();
            }),
            cx,
        ));
        if !edit.all_workspaces {
            for (i, w) in workspaces.iter().enumerate() {
                let id = w.id;
                access = access.child(div().pl_4().child(self.checkbox(
                    ("access-ws", i),
                    &w.name,
                    edit.selected.contains(&id),
                    cx.listener(move |this, _, _, cx| {
                        if let Some(edit) = &mut this.edit
                            && !edit.selected.remove(&id)
                        {
                            edit.selected.insert(id);
                        }
                        cx.notify();
                    }),
                    cx,
                )));
            }
        }
        let rows = vec![
            settings_row(
                "Name",
                Some(muted("The name is unique. An agent can use it as a target.", cx).into_any_element()),
                div().w(px(320.)).max_w_full().child(edit.name.clone()),
                stack,
            )
            .into_any_element(),
            settings_row(
                "Labels",
                Some(
                    muted(
                        "Extra key and value pairs. An agent can pick an executor with a label selector. \
                         The executor reports os, arch, docker and hostname itself.",
                        cx,
                    )
                    .into_any_element(),
                ),
                div().w(px(420.)).max_w_full().child(label_rows),
                true,
            )
            .into_any_element(),
            settings_row(
                "Workspaces",
                Some(muted("The workspaces that can use this executor.", cx).into_any_element()),
                access,
                stack,
            )
            .into_any_element(),
            settings_row(
                "Revoke",
                Some(
                    muted(
                        "The executor loses access and its connection closes. To use the machine again, add it as a new executor.",
                        cx,
                    )
                    .into_any_element(),
                ),
                button(
                    "revoke-runner",
                    if edit.confirm_revoke { "Confirm revoke" } else { "Revoke" },
                    Kind::Danger,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.revoke(window, cx))),
                stack,
            )
            .into_any_element(),
        ];
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Edit executor: {}", edit.title)),
                )
                .child(rows_card(rows, cx))
                .child(
                    button_row()
                        .child(
                            button(
                                "save-runner",
                                if busy { "Working…" } else { "Save" },
                                Kind::Primary,
                                cx,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_edit(window, cx)),
                            ),
                        )
                        .child(button("cancel-edit", "Cancel", Kind::Plain, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.edit = None;
                                this.error = None;
                                cx.notify();
                            }),
                        )),
                )
                .into_any_element(),
        )
    }

    fn checkbox(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        on: bool,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
        cx: &gpui::App,
    ) -> gpui::Stateful<gpui::Div> {
        let t = theme(cx).clone();
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .py_1()
            .cursor_pointer()
            .on_click(handler)
            .child(
                div()
                    .flex_none()
                    .size(px(16.))
                    .rounded_sm()
                    .border_1()
                    .border_color(t.input_border)
                    .when(on, |d| d.bg(t.primary).border_color(t.primary))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |d| d.child(icon("check", t.on_primary))),
            )
            .child(div().text_size(px(13.)).child(label.to_owned()))
    }
}

impl Render for RunnersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let executors = self.executors();
        let workspaces = self.workspaces();
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.load, cx)
            && executors.is_empty()
        {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        } else if executors.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted(
                        "No executors yet. An executor is a machine that runs commands for agents.",
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        for (i, e) in executors.iter().enumerate() {
            rows.push(self.render_row(i, e, &workspaces, stack, cx));
        }
        let add_open = self.add.is_some();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(muted(
                "Executors are other machines that run commands for agents with the run_on tool. \
                 An executor connects out to Perry, so it needs no open port.",
                cx,
            ))
            .when(!add_open && self.edit.is_none(), |d| {
                d.child(
                    div().child(
                        button("add-runner", "Add executor", Kind::Primary, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))),
                    ),
                )
            })
            .children(self.render_add(cx))
            .children(self.render_edit(stack, cx))
            .child(rows_card(rows, cx))
            .children(error_line(&self.error, cx))
    }
}

#[cfg(test)]
impl RunnersView {
    pub(crate) fn test_open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_add(window, cx);
    }

    pub(crate) fn test_set_add_name(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Add::Name(input)) = &self.add {
            input.update(cx, |i, cx| i.set_text(name, window, cx));
        }
    }

    pub(crate) fn test_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create_enrollment(window, cx);
    }

    /// The user presses Cancel in the add panel.
    pub(crate) fn test_cancel_add(&mut self, cx: &mut Context<Self>) {
        self.add = None;
        self.add_epoch += 1;
        cx.notify();
    }

    /// `(token, waiting)`: the token of the add panel, and `true` while it waits.
    pub(crate) fn test_add_state(&self) -> Option<(String, bool)> {
        match &self.add {
            Some(Add::Token {
                name, enrollment, ..
            }) => Some((enrollment.token.clone(), !self.enrolled_online(name))),
            _ => None,
        }
    }

    pub(crate) fn test_names(&self) -> Vec<String> {
        self.executors().into_iter().map(|e| e.name).collect()
    }

    pub(crate) fn test_open_edit(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let e = self
            .executors()
            .into_iter()
            .find(|e| e.name == name)
            .unwrap();
        self.open_edit(&e, window, cx);
    }

    pub(crate) fn test_edit(
        &mut self,
        name: &str,
        labels: &[(&str, &str)],
        all: bool,
        selected: &[WorkspaceId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (n, wins) = {
            let edit = self.edit.as_ref().unwrap();
            (edit.name.clone(), edit.labels.len())
        };
        n.update(cx, |i, cx| i.set_text(name, window, cx));
        let _ = wins;
        let mut rows = Vec::new();
        for (k, v) in labels {
            rows.push(self.label_row(k, v, window, cx));
        }
        let edit = self.edit.as_mut().unwrap();
        edit.labels = rows;
        edit.all_workspaces = all;
        edit.selected = selected.iter().copied().collect();
    }

    pub(crate) fn test_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_edit(window, cx);
    }

    pub(crate) fn test_revoke(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revoke(window, cx);
    }

    /// Click "Delete" of the runner with this name.
    pub(crate) fn test_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.executors().into_iter().find(|e| e.name == name) {
            self.delete(&e, window, cx);
        }
    }

    pub(crate) fn test_confirming_delete(&self) -> bool {
        self.confirm_delete.is_some()
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn test_editing(&self) -> bool {
        self.edit.is_some()
    }
}
