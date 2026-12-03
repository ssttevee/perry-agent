//! Instance > Updates (instance admins, design-v8 section 7, WI-114).
//!
//! The page shows the build of the server, the last updates with their result, and a field
//! for a tag or a server image name with an "Update" button. The button needs a second click, because an update
//! restarts the server. While an update runs, the page asks for the list every 3 seconds. The
//! server goes away for a short time during the swap. The page then shows the error of the
//! failed call and tries again.

use super::common::{
    Ctx, Flash, Load, SectionEvent, load_state, muted, rows_card, rows_stack, settings_row,
    spawn_op,
};
use crate::model::settings::{error_text, short_time};
use crate::theme::{CODE_FONT, theme};
use crate::views::dialogs::error_line;
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription,
    Window, div, prelude::*, px,
};
use perry_protocol::rest::UpdateInfo;
use std::time::Duration;

/// The time between two asks while an update runs.
const POLL: Duration = Duration::from_secs(3);

/// The text of a state.
pub fn state_text(state: &str) -> &'static str {
    match state {
        "pulling" => "Pulling the images",
        "started" => "Updating",
        "done" => "Done",
        "rolled_back" => "Rolled back",
        "failed" => "Failed",
        _ => "Unknown",
    }
}

/// True while the server works on the update.
pub fn is_running(state: &str) -> bool {
    matches!(state, "pulling" | "started")
}

pub struct UpdatesView {
    ctx: Ctx,
    load: Load<Vec<UpdateInfo>>,
    build: Option<String>,
    tag: Entity<TextInput>,
    confirm: bool,
    busy: bool,
    error: Option<String>,
    generation: u64,
    /// Counts the scheduled polls. A poll of an old count does nothing.
    poll_epoch: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for UpdatesView {}

impl UpdatesView {
    pub fn new(ctx: Ctx, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tag =
            cx.new(|cx| TextInput::single_line("A tag (dev-1a2b3c4) or a server image name", cx));
        let subs = vec![
            cx.subscribe_in(&tag, window, |this, _, _: &Submitted, window, cx| {
                this.start(window, cx)
            }),
            // A change of the tag takes back the confirm.
            cx.observe(&tag, |this, _, cx| {
                this.confirm = false;
                cx.notify();
            }),
        ];
        let mut view = Self {
            ctx,
            load: Load::Loading,
            build: None,
            tag,
            confirm: false,
            busy: false,
            error: None,
            generation: 0,
            poll_epoch: 0,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    fn items(&self) -> &[UpdateInfo] {
        self.load.ready().map_or(&[], Vec::as_slice)
    }

    fn running(&self) -> bool {
        self.items().iter().any(|u| is_running(&u.state))
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move {
                let build = store.server_build(server).await.ok().flatten();
                store.load_updates(server).await.map(|list| (list, build))
            },
            move |this, result, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok((list, build)) => {
                        this.build = build;
                        this.load = Load::Ready(list);
                        this.error = None;
                    }
                    Err(e) => {
                        // Keep the old list while the server restarts.
                        if this.load.ready().is_none() {
                            this.load = Load::Failed(error_text(&e));
                        } else {
                            this.error = Some(error_text(&e));
                        }
                    }
                }
                this.schedule_poll(window, cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    /// While an update runs (or the list could not load during one), ask again after `POLL`.
    fn schedule_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.poll_epoch += 1;
        if !self.running() {
            return;
        }
        let epoch = self.poll_epoch;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(POLL).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.poll_epoch == epoch {
                    this.reload(window, cx);
                }
            });
        })
        .detach();
    }

    /// The first click asks. The second click starts the update.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.running() {
            return;
        }
        let tag = self.tag.read(cx).text().trim().to_owned();
        if tag.is_empty() {
            self.error = Some("Type a tag or a full server image name.".to_owned());
            cx.notify();
            return;
        }
        if !self.confirm {
            self.confirm = true;
            self.error = None;
            cx.notify();
            return;
        }
        self.confirm = false;
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        let shown = tag.clone();
        spawn_op(
            window,
            cx,
            async move { store.start_update(server, &tag).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.tag.update(cx, |i, cx| i.set_text("", window, cx));
                        cx.emit(SectionEvent::Flash(Flash::Info(format!(
                            "The update to {shown} started. The server restarts soon."
                        ))));
                        this.reload(window, cx);
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Close the confirm (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if std::mem::take(&mut self.confirm) {
            cx.notify();
            return true;
        }
        false
    }

    // ---- render ----

    fn render_row(
        &self,
        index: usize,
        u: &UpdateInfo,
        stack: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let color = match u.state.as_str() {
            "done" => t.ok,
            "rolled_back" | "failed" => t.error,
            _ => t.muted,
        };
        let name = u.tag.clone().unwrap_or_else(|| u.to_server_image.clone());
        let mut facts = vec![short_time(&u.created_at)];
        if let Some(done) = &u.finished_at {
            facts.push(format!("ended {}", short_time(done)));
        }
        let mut desc = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted(facts.join(" · "), cx));
        if let Some(reason) = &u.reason {
            desc = desc.child(muted(reason.clone(), cx));
        }
        if let Some(log) = &u.log_path
            && !is_running(&u.state)
            && u.state != "done"
        {
            desc = desc.child(
                div()
                    .text_size(px(11.))
                    .font_family(CODE_FONT)
                    .text_color(t.muted)
                    .child(format!("Log: {log}")),
            );
        }
        let _ = index;
        settings_row(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().flex_none().size(px(8.)).rounded_full().bg(color))
                .child(name),
            Some(desc.into_any_element()),
            div()
                .text_size(px(12.))
                .text_color(color)
                .child(state_text(&u.state)),
            stack,
        )
        .into_any_element()
    }
}

impl Render for UpdatesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let items: Vec<UpdateInfo> = self.items().to_vec();
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.load, cx)
            && items.is_empty()
        {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        } else if items.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted("No update yet.", cx))
                    .into_any_element(),
            );
        }
        for (i, u) in items.iter().enumerate() {
            rows.push(self.render_row(i, u, stack, cx));
        }
        let running = self.running();
        let confirm = self.confirm;
        let label = if running {
            "An update runs"
        } else if confirm {
            "Confirm update"
        } else {
            "Update"
        };
        let build = self.build.clone().unwrap_or_else(|| "unknown".to_owned());
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(muted(
                "An update to a tag pulls the images of the tag. An update to a full server image \
                 name (it has a / or a :) uses the image from the local Docker, and pulls it \
                 only when it is missing. The workspace and executor images need the same name \
                 pattern and the same tag. The update swaps the server, checks it, and rolls \
                 back when the check fails. Then the workspace containers move to the new image.",
                cx,
            ))
            .child(muted(format!("Current build: {build}"), cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(200.)).child(self.tag.clone()))
                    .child(
                        button(
                            "start-update",
                            label,
                            if confirm { Kind::Danger } else { Kind::Primary },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    ),
            )
            .when(confirm, |d| {
                d.child(muted(
                    "The server restarts, and the page loses the connection for a short time. \
                     Click again to start.",
                    cx,
                ))
            })
            .children(error_line(&self.error, cx))
            .child(rows_card(rows, cx))
    }
}

#[cfg(test)]
impl UpdatesView {
    pub(crate) fn test_states(&self) -> Vec<String> {
        self.items().iter().map(|u| u.state.clone()).collect()
    }

    pub(crate) fn test_tags(&self) -> Vec<String> {
        self.items().iter().filter_map(|u| u.tag.clone()).collect()
    }

    pub(crate) fn test_build(&self) -> Option<String> {
        self.build.clone()
    }

    pub(crate) fn test_confirm(&self) -> bool {
        self.confirm
    }

    pub(crate) fn test_error(&self) -> Option<String> {
        self.error.clone()
    }

    pub(crate) fn test_set_tag(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.tag.update(cx, |i, cx| i.set_text(tag, window, cx));
    }

    pub(crate) fn test_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(window, cx);
    }

    pub(crate) fn test_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(window, cx);
    }
}
