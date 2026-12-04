//! Linked workspaces (design v9, section 6). Sessions in linked workspaces can send messages to
//! each other. An owner of both workspaces, or an instance admin, makes a link. An owner of
//! one of the workspaces, or an instance admin, removes it.

use super::common::{
    Ctx, Flash, Load, SectionEvent, load_state, muted, rows_card, rows_stack, section_card,
    settings_row, spawn_op,
};
use crate::model::settings::{Caps, error_text};
use crate::views::dialogs::error_line;
use crate::views::store_model::{ModelEvent, StoreModel};
use crate::widgets::{Kind, button};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div,
    prelude::*,
};
use perry_client_core::Error;
use perry_protocol::workspace_links::{
    LINK_ERROR_ALREADY_LINKED, LINK_ERROR_SELF_LINK, WorkspaceLink,
};
use perry_protocol::{Role, Workspace, WorkspaceId};

/// The text of a list that an older server cannot give.
pub(crate) const UNSUPPORTED: &str =
    "This server does not support linked workspaces. Update the server.";

/// What the user did when an error came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkOp {
    List,
    Create,
    Remove,
}

/// The text for an error of a link call. A 404 of the list means an older server. A 404 of
/// the other calls means that a workspace or a link is not there (or the user cannot see it).
pub(crate) fn link_error_text(op: LinkOp, error: &Error) -> String {
    match (op, error) {
        (LinkOp::List, Error::Api { status: 404, .. }) => UNSUPPORTED.to_owned(),
        (_, Error::Api { code, .. }) if code == LINK_ERROR_SELF_LINK => {
            "A workspace cannot link to itself.".to_owned()
        }
        (_, Error::Api { code, .. }) if code == LINK_ERROR_ALREADY_LINKED => {
            "These workspaces are linked already.".to_owned()
        }
        (LinkOp::Create, Error::Api { status: 403, .. }) => {
            "You cannot link these workspaces. You must be an owner of both workspaces, or an instance admin."
                .to_owned()
        }
        (LinkOp::Remove, Error::Api { status: 403, .. }) => {
            "You cannot remove this link. You must be an owner of one of the workspaces, or an instance admin."
                .to_owned()
        }
        (LinkOp::Create, Error::Api { status: 404, .. }) => {
            "The workspace was not found. You may not have access to it, or this server does not support linked workspaces."
                .to_owned()
        }
        (LinkOp::Remove, Error::Api { status: 404, .. }) => "The link is gone already.".to_owned(),
        _ => error_text(error),
    }
}

pub struct WorkspaceLinksView {
    ctx: Ctx,
    workspace: WorkspaceId,
    caps: Caps,
    is_admin: bool,
    links: Load<Vec<WorkspaceLink>>,
    /// Counts the loads. A late answer of an old load is dropped.
    generation: u64,
    error: Option<String>,
    busy: bool,
    /// The ID of the link that waits for the confirm of a remove.
    confirm_remove: Option<String>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for WorkspaceLinksView {}

impl WorkspaceLinksView {
    pub fn new(
        ctx: Ctx,
        model: &Entity<StoreModel>,
        workspace: WorkspaceId,
        caps: Caps,
        is_admin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server = ctx.server;
        let subs = vec![cx.subscribe_in(
            model,
            window,
            move |this, _, e: &ModelEvent, window, cx| match e {
                ModelEvent::WorkspaceLinks(s, w) if *s == server && *w == this.workspace => {
                    this.reload(window, cx)
                }
                // The list of workspaces decides which workspaces the user can link.
                ModelEvent::Lists => cx.notify(),
                _ => {}
            },
        )];
        let mut view = Self {
            ctx,
            workspace,
            caps,
            is_admin,
            links: Load::Loading,
            generation: 0,
            error: None,
            busy: false,
            confirm_remove: None,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    /// Close the open confirm (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.confirm_remove.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn set_caps(&mut self, caps: Caps, is_admin: bool, cx: &mut Context<Self>) {
        if self.caps != caps || self.is_admin != is_admin {
            self.caps = caps;
            self.is_admin = is_admin;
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
            async move { store.workspace_links(server, ws).await },
            move |this, result, _, cx| {
                if this.generation != generation {
                    return;
                }
                this.links = match result {
                    Ok(items) => Load::Ready(items),
                    Err(e) => Load::Failed(link_error_text(LinkOp::List, &e)),
                };
                cx.notify();
            },
        );
        cx.notify();
    }

    /// The workspaces that the user can link to this one: not this one, not archived, not
    /// linked yet, and owned by the user (an admin can link all).
    fn candidates(&self) -> Vec<Workspace> {
        let linked: Vec<WorkspaceId> = self
            .links
            .ready()
            .map(|l| l.iter().map(|l| l.workspace.id).collect())
            .unwrap_or_default();
        let mut list: Vec<Workspace> = self
            .ctx
            .store
            .workspaces(self.ctx.server)
            .into_iter()
            .filter(|w| {
                w.id != self.workspace
                    && w.archived_at.is_none()
                    && !linked.contains(&w.id)
                    && (self.is_admin || w.my_role == Some(Role::Owner))
            })
            .collect();
        list.sort_by_key(|w| w.name.to_lowercase());
        list
    }

    /// The user can remove a link: an owner here or an admin (`caps`), or an owner of the
    /// linked workspace (design v9 section 3). An archived workspace has no write rights.
    fn can_remove(&self, link: &WorkspaceLink) -> bool {
        if self.caps.manage_members {
            return true;
        }
        let workspaces = self.ctx.store.workspaces(self.ctx.server);
        let here_open = workspaces
            .iter()
            .any(|w| w.id == self.workspace && w.archived_at.is_none());
        here_open
            && workspaces.iter().any(|w| {
                w.id == link.workspace.id
                    && w.archived_at.is_none()
                    && w.my_role == Some(Role::Owner)
            })
    }

    fn create(&mut self, other: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_members {
            return;
        }
        self.busy = true;
        self.error = None;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.create_workspace_link(server, ws, other).await },
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => cx.emit(SectionEvent::Flash(Flash::Info("Workspace linked.".into()))),
                    Err(e) => this.error = Some(link_error_text(LinkOp::Create, &e)),
                }
                // Load again also after an error. The list then shows the real state.
                this.reload(window, cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    fn remove(&mut self, link: String, window: &mut Window, cx: &mut Context<Self>) {
        let allowed = self
            .links
            .ready()
            .and_then(|l| l.iter().find(|l| l.id == link))
            .is_some_and(|l| self.can_remove(l));
        if self.busy || !allowed {
            return;
        }
        self.confirm_remove = None;
        self.busy = true;
        self.error = None;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.remove_workspace_link(server, ws, &link).await },
            |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(SectionEvent::Flash(Flash::Info("Link removed.".into()))),
                    Err(e) => this.error = Some(link_error_text(LinkOp::Remove, &e)),
                }
                this.reload(window, cx);
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for WorkspaceLinksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let can = self.caps.manage_members;
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.links, cx) {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(links) = &self.links {
            if links.is_empty() {
                rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("No workspace is linked.", cx))
                        .into_any_element(),
                );
            }
            for (i, link) in links.iter().enumerate() {
                let id = link.id.clone();
                let confirming = self.confirm_remove.as_deref() == Some(id.as_str());
                let desc = muted(link.workspace.slug.clone(), cx).into_any_element();
                let can_remove = self.can_remove(link);
                let actions = div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .children(can_remove.then(|| {
                        button(
                            ("remove-link", i),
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
                                if this.confirm_remove.as_deref() == Some(id.as_str()) {
                                    this.remove(id.clone(), window, cx);
                                } else {
                                    this.confirm_remove = Some(id.clone());
                                    cx.notify();
                                }
                            },
                        ))
                    }));
                rows.push(
                    settings_row(link.workspace.name.clone(), Some(desc), actions, stack)
                        .into_any_element(),
                );
            }
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(muted(
                "A link lets sessions of two workspaces send messages to each other. It works in both directions.",
                cx,
            ))
            .child(rows_card(rows, cx))
            .children(error_line(&self.error, cx));
        if !can {
            return body.child(muted(
                "Only owners and instance admins can change links.",
                cx,
            ));
        }
        // An older server has no links. The list shows the reason, and there is nothing to link.
        if matches!(self.links, Load::Ready(_)) {
            let mut add_rows: Vec<AnyElement> = Vec::new();
            let candidates = self.candidates();
            if candidates.is_empty() {
                let text = if self.is_admin {
                    "No other workspace is free to link."
                } else {
                    "No other workspace is free to link. You must be an owner of the other workspace."
                };
                add_rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted(text, cx))
                        .into_any_element(),
                );
            }
            for (i, w) in candidates.iter().enumerate() {
                let other = w.id;
                add_rows.push(
                    settings_row(
                        w.name.clone(),
                        Some(muted(w.slug.clone(), cx).into_any_element()),
                        button(
                            ("link-workspace", i),
                            if self.busy { "Wait…" } else { "Link" },
                            Kind::Primary,
                            cx,
                        )
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.create(other, window, cx)),
                        ),
                        stack,
                    )
                    .into_any_element(),
                );
            }
            body = body.child(section_card("Link a workspace", add_rows, cx));
        }
        body
    }
}

#[cfg(test)]
impl WorkspaceLinksView {
    /// The names of the linked workspaces, in order.
    pub(crate) fn test_links(&self) -> Vec<String> {
        self.links
            .ready()
            .map(|l| l.iter().map(|l| l.workspace.name.clone()).collect())
            .unwrap_or_default()
    }

    /// The text of a list that failed to load.
    pub(crate) fn test_load_error(&self) -> Option<&str> {
        match &self.links {
            Load::Failed(e) => Some(e),
            _ => None,
        }
    }

    /// The names of the workspaces that the user can link.
    pub(crate) fn test_candidates(&self) -> Vec<String> {
        self.candidates().into_iter().map(|w| w.name).collect()
    }

    pub(crate) fn test_link_workspace(
        &mut self,
        other: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create(other, window, cx);
    }

    /// Remove by the position in the list. The first call asks for the confirm. The second
    /// call removes, like two clicks.
    pub(crate) fn test_click_remove(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The page draws no "Remove" button without the right.
        let Some(link) = self.links.ready().and_then(|l| l.get(index)) else {
            return;
        };
        if !self.can_remove(link) {
            return;
        }
        let Some(id) = self
            .links
            .ready()
            .and_then(|l| l.get(index))
            .map(|l| l.id.clone())
        else {
            return;
        };
        if self.confirm_remove.as_deref() == Some(id.as_str()) {
            self.remove(id, window, cx);
        } else {
            self.confirm_remove = Some(id);
            cx.notify();
        }
    }

    pub(crate) fn test_confirming(&self) -> bool {
        self.confirm_remove.is_some()
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}
