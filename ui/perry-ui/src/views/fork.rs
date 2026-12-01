//! Fork from a message in the shell (WI-064, design-v4 section 7.4). The pane of a session asks
//! with `PaneEvent::Fork`. The shell calls the server, opens the new session, and for "Edit and
//! resend" puts the text of the message in the prompt box of the new session.

use crate::views::shell::PerryApp;
use gpui::{Context, Window};
use perry_client_core::{Error, ServerId, SessionKey};
use perry_protocol::ForkSessionResponse;

/// The note after a fork of a worktree session.
pub const WORKTREE_NOTE: &str = "The new session has its own worktree. It starts at the last commit of the old worktree. Uncommitted changes do not come with it.";

/// The text of a failed fork for the notice bar.
pub fn fork_error_text(error: &Error) -> String {
    match error {
        Error::Api { code, message, .. } => match code.as_str() {
            "fork_cancelled" => "An extension cancelled the fork.".to_owned(),
            "invalid_entry" => "Pi cannot fork from this message.".to_owned(),
            "runner_outdated" => {
                "The workspace container is too old for a fork. Recreate the workspace container."
                    .to_owned()
            }
            _ => format!("Cannot fork the session: {message}"),
        },
        other => format!("Cannot fork the session: {other}"),
    }
}

impl PerryApp {
    /// Fork `key` at the user message `entry_id`. One call runs at a time.
    pub(crate) fn fork_from_message(
        &mut self,
        key: SessionKey,
        entry_id: String,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fork_pending {
            return;
        }
        self.fork_pending = true;
        let store = self.store(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = store.fork_session(key, &entry_id).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.fork_pending = false;
                match result {
                    Ok(response) => this.finish_fork(key.server, response, edit, window, cx),
                    Err(e) => this.show_error(fork_error_text(&e), cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_fork(
        &mut self,
        server: ServerId,
        response: ForkSessionResponse,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_key = SessionKey::new(server, response.session.id);
        self.open_session(new_key, window, cx);
        if edit && let Some(pane) = self.pane().cloned() {
            pane.update(cx, |pane, cx| {
                pane.restore_prompt(&response.text, None, window, cx)
            });
        }
        if response.session.worktree.is_some() {
            self.show_info(WORKTREE_NOTE.to_owned(), cx);
        }
        cx.notify();
    }
}
