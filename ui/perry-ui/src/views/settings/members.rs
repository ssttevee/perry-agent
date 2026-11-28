//! Members and roles (design section 7). Owners and instance admins change them.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, card, choice, load_state, muted, spawn_op, title,
};
use crate::model::settings::{Caps, error_text, parse_user_id};
use crate::theme::theme;
use crate::views::dialogs::{error_line, field};
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};
use perry_protocol::{Member, Role, UserId, WorkspaceId};

pub struct MembersView {
    ctx: Ctx,
    workspace: WorkspaceId,
    caps: Caps,
    members: Load<Vec<Member>>,
    /// Counts the loads. A late answer of an old load is dropped.
    generation: u64,
    user_id: Entity<TextInput>,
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
    pub fn new(
        ctx: Ctx,
        workspace: WorkspaceId,
        caps: Caps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let user_id = cx.new(|cx| TextInput::single_line("User ID", cx));
        let subs = vec![
            cx.subscribe_in(&user_id, window, |this, _, _: &Submitted, window, cx| {
                this.add(window, cx)
            }),
        ];
        let mut view = Self {
            ctx,
            workspace,
            caps,
            members: Load::Loading,
            generation: 0,
            user_id,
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

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_members {
            return;
        }
        let user = match parse_user_id(self.user_id.read(cx).text()) {
            Ok(u) => u,
            Err(e) => {
                self.error = Some(e.to_owned());
                cx.notify();
                return;
            }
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

fn role_name(role: Role) -> &'static str {
    ROLES
        .iter()
        .find(|(r, _)| *r == role)
        .map_or("", |(_, n)| n)
}

impl Render for MembersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let can = self.caps.manage_members;
        let mut list = div().flex().flex_col().gap_2();
        if let Some(state) = load_state(&self.members, cx) {
            list = list.child(state);
        }
        if let Load::Ready(members) = &self.members {
            for (i, m) in members.iter().enumerate() {
                let user = m.user.id;
                let name = m
                    .user
                    .display_name
                    .clone()
                    .or_else(|| m.user.email.clone())
                    .unwrap_or_else(|| user.to_string());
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
                }
                list = list.child(
                    card(cx)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.muted)
                                        .child(role_name(m.role)),
                                ),
                        )
                        .child(muted(
                            format!("{} · {}", m.user.email.clone().unwrap_or_default(), user),
                            cx,
                        ))
                        .child(actions),
                );
            }
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(title("Members"))
            .child(list)
            .children(error_line(&self.error, cx));
        if can {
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
            body = body.child(
                card(cx)
                    .gap_2()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Add a member"))
                    .child(field("User ID", &self.user_id, cx))
                    .child(roles)
                    .child(muted(
                        "The user must have signed in to this server once. Ask them for their user ID.",
                        cx,
                    ))
                    .child(
                        button(
                            "add-member",
                            if self.busy { "Working…" } else { "Add member" },
                            Kind::Primary,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            );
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

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}
