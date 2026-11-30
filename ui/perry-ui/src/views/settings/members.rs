//! Members and roles (design section 7). Owners and instance admins change them.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, choice, load_state, muted, rows_card, rows_stack,
    section_card, settings_row, spawn_op,
};
use crate::model::settings::{Caps, error_text, parse_user_id};
use crate::views::dialogs::error_line;
use crate::widgets::input::Changed;
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription,
    Window, div, prelude::*, px,
};
use perry_protocol::{Member, Role, User, UserId, WorkspaceId};

/// The fewest characters of a lookup. A shorter text finds nobody.
const MIN_QUERY: usize = 2;

pub struct MembersView {
    ctx: Ctx,
    workspace: WorkspaceId,
    caps: Caps,
    members: Load<Vec<Member>>,
    /// Counts the loads. A late answer of an old load is dropped.
    generation: u64,
    /// The lookup field: a name, an email or a user ID.
    user_id: Entity<TextInput>,
    /// The users that the last lookup found (without the members).
    results: Vec<User>,
    /// Counts the lookups. A late answer of an old lookup is dropped.
    search_generation: u64,
    searching: bool,
    /// The user that the user chose from the results.
    selected: Option<User>,
    /// The text that the choice put into the field. A change event with this text is not a new
    /// lookup.
    chosen_text: Option<String>,
    role: Role,
    error: Option<String>,
    busy: bool,
    confirm_remove: Option<UserId>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for MembersView {}

const ROLES: [(Role, &str); 3] = [
    (Role::Owner, "Owner"),
    (Role::Editor, "Editor"),
    (Role::Viewer, "Viewer"),
];

impl MembersView {
    /// Close the open confirm or form (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.confirm_remove.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn new(
        ctx: Ctx,
        workspace: WorkspaceId,
        caps: Caps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let user_id = cx.new(|cx| TextInput::single_line("Name, email or user ID", cx));
        let subs = vec![
            cx.subscribe_in(&user_id, window, |this, _, _: &Submitted, window, cx| {
                this.add(window, cx)
            }),
            cx.subscribe_in(&user_id, window, |this, _, _: &Changed, window, cx| {
                this.on_query_changed(window, cx)
            }),
        ];
        let mut view = Self {
            ctx,
            workspace,
            caps,
            members: Load::Loading,
            generation: 0,
            user_id,
            results: Vec::new(),
            search_generation: 0,
            searching: false,
            selected: None,
            chosen_text: None,
            role: Role::Editor,
            error: None,
            busy: false,
            confirm_remove: None,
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

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.members(server, ws).await },
            move |this, result, _, cx| {
                if this.generation != generation {
                    return;
                }
                this.members = match result {
                    Ok(items) => Load::Ready(items),
                    Err(e) => Load::Failed(error_text(&e)),
                };
                cx.notify();
            },
        );
        cx.notify();
    }

    /// The text of the lookup field changed: look the user up on the server.
    fn on_query_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.user_id.read(cx).text().trim().to_owned();
        if self.chosen_text.as_deref() == Some(text.as_str()) {
            return;
        }
        self.chosen_text = None;
        self.selected = None;
        self.search_generation += 1;
        let generation = self.search_generation;
        self.results.clear();
        self.searching = false;
        if text.chars().count() < MIN_QUERY || !self.caps.manage_members {
            cx.notify();
            return;
        }
        self.searching = true;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move { store.search_users(server, &text).await },
            move |this, result, _, cx| {
                if this.search_generation != generation {
                    return;
                }
                this.searching = false;
                match result {
                    Ok(users) => {
                        // A user who is a member already is not an answer to "Add member".
                        let members: Vec<UserId> = this
                            .members
                            .ready()
                            .map(|m| m.iter().map(|m| m.user.id).collect())
                            .unwrap_or_default();
                        this.results = users
                            .into_iter()
                            .filter(|u| !members.contains(&u.id))
                            .collect();
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// The user chose a user from the results.
    fn choose(&mut self, user: User, window: &mut Window, cx: &mut Context<Self>) {
        let label = user_label(&user);
        self.chosen_text = Some(label.clone());
        self.selected = Some(user);
        self.error = None;
        self.user_id
            .update(cx, |i, cx| i.set_text(&label, window, cx));
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_members {
            return;
        }
        // A chosen user wins. Without a choice the text must be a user ID.
        let user = match &self.selected {
            Some(u) => u.id,
            None => match parse_user_id(self.user_id.read(cx).text()) {
                Ok(u) => u,
                Err(_) => {
                    self.error =
                        Some("Choose a user from the results, or paste a user ID.".to_owned());
                    cx.notify();
                    return;
                }
            },
        };
        self.busy = true;
        self.error = None;
        let (store, server, ws, role) = (
            self.ctx.store.clone(),
            self.ctx.server,
            self.workspace,
            self.role,
        );
        spawn_op(
            window,
            cx,
            async move { store.add_member(server, ws, user, role).await },
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.selected = None;
                        this.chosen_text = None;
                        this.user_id.update(cx, |i, cx| i.set_text("", window, cx));
                        cx.emit(SectionEvent::Flash(Flash::Info("Member added.".into())));
                        this.reload(window, cx);
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn change_role(
        &mut self,
        user: UserId,
        role: Role,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || !self.caps.manage_members {
            return;
        }
        self.busy = true;
        self.error = None;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.set_member_role(server, ws, user, role).await },
            |this, result, window, cx| {
                this.busy = false;
                if let Err(e) = result {
                    this.error = Some(error_text(&e));
                }
                // Reload also after an error. The list then shows the real state.
                this.reload(window, cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    fn remove(&mut self, user: UserId, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_members {
            return;
        }
        self.confirm_remove = None;
        self.busy = true;
        self.error = None;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.remove_member(server, ws, user).await },
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(SectionEvent::Flash(Flash::Info("Member removed.".into()))),
                    Err(e) => this.error = Some(error_text(&e)),
                }
                this.reload(window, cx);
                cx.notify();
            },
        );
        cx.notify();
    }
}

/// A short name for a user: the display name, else the email, else the ID.
fn user_label(user: &User) -> String {
    user.display_name
        .clone()
        .or_else(|| user.email.clone())
        .unwrap_or_else(|| user.id.to_string())
}

fn role_name(role: Role) -> &'static str {
    ROLES
        .iter()
        .find(|(r, _)| *r == role)
        .map_or("", |(_, n)| n)
}

impl Render for MembersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let can = self.caps.manage_members;
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.members, cx) {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(members) = &self.members {
            for (i, m) in members.iter().enumerate() {
                let user = m.user.id;
                let name = user_label(&m.user);
                let confirming = self.confirm_remove == Some(user);
                let mut actions = button_row();
                if can {
                    for (j, (role, label)) in ROLES.iter().enumerate() {
                        let role = *role;
                        actions = actions.child(
                            choice(("role", i * 10 + j), *label, m.role == role, cx).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    if this.members.ready().is_some() {
                                        this.change_role(user, role, window, cx);
                                    }
                                }),
                            ),
                        );
                    }
                    actions = actions.child(
                        button(
                            ("remove-member", i),
                            if confirming {
                                "Confirm remove"
                            } else {
                                "Remove"
                            },
                            Kind::Danger,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.confirm_remove == Some(user) {
                                    this.remove(user, window, cx);
                                } else {
                                    this.confirm_remove = Some(user);
                                    cx.notify();
                                }
                            },
                        )),
                    );
                } else {
                    actions = actions.child(muted(role_name(m.role), cx));
                }
                let desc = muted(
                    format!("{} · {}", m.user.email.clone().unwrap_or_default(), user),
                    cx,
                )
                .into_any_element();
                rows.push(settings_row(name, Some(desc), actions, stack).into_any_element());
            }
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(rows_card(rows, cx))
            .children(error_line(&self.error, cx));
        if can {
            let mut add_rows: Vec<AnyElement> = Vec::new();
            add_rows.push(
                settings_row(
                    "Find a user",
                    Some(
                        muted("Type a name or an email. You can also paste a user ID.", cx)
                            .into_any_element(),
                    ),
                    div().w(px(320.)).max_w_full().child(self.user_id.clone()),
                    stack,
                )
                .into_any_element(),
            );
            if self.searching {
                add_rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("Searching…", cx))
                        .into_any_element(),
                );
            }
            for (i, u) in self.results.iter().enumerate() {
                let chosen = self.selected.as_ref().is_some_and(|s| s.id == u.id);
                let user = u.clone();
                let desc = muted(u.email.clone().unwrap_or_default(), cx).into_any_element();
                add_rows.push(
                    settings_row(
                        user_label(u),
                        Some(desc),
                        choice(
                            ("pick-user", i),
                            if chosen { "Selected" } else { "Select" },
                            chosen,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.choose(user.clone(), window, cx),
                        )),
                        stack,
                    )
                    .into_any_element(),
                );
            }
            let mut roles = button_row();
            for (j, (role, label)) in ROLES.iter().enumerate() {
                let role = *role;
                roles = roles.child(
                    choice(("new-role", j), *label, self.role == role, cx).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.role = role;
                            cx.notify();
                        },
                    )),
                );
            }
            add_rows.push(settings_row("Role", None, roles, stack).into_any_element());
            add_rows.push(
                settings_row(
                    "Add member",
                    Some(
                        muted("The user must have signed in to this server once.", cx)
                            .into_any_element(),
                    ),
                    button(
                        "add-member",
                        if self.busy {
                            "Working…"
                        } else {
                            "Add member"
                        },
                        Kind::Primary,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    stack,
                )
                .into_any_element(),
            );
            body = body.child(section_card("Add a member", add_rows, cx));
        } else {
            body = body.child(muted(
                "Only owners and instance admins can change members.",
                cx,
            ));
        }
        body
    }
}

#[cfg(test)]
impl MembersView {
    pub(crate) fn test_members(&self) -> Vec<(String, Role)> {
        self.members
            .ready()
            .map(|m| {
                m.iter()
                    .map(|m| (m.user.display_name.clone().unwrap_or_default(), m.role))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn test_add(&mut self, user: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.user_id
            .update(cx, |i, cx| i.set_text(user, window, cx));
        self.add(window, cx);
    }

    /// Type into the lookup field. This starts a lookup like the user typing.
    pub(crate) fn test_type(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.user_id
            .update(cx, |i, cx| i.set_text(text, window, cx));
    }

    /// The display names that the last lookup found.
    pub(crate) fn test_results(&self) -> Vec<String> {
        self.results.iter().map(user_label).collect()
    }

    pub(crate) fn test_choose(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(u) = self.results.get(index).cloned() {
            self.choose(u, window, cx);
        }
    }

    pub(crate) fn test_add_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add(window, cx);
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}
