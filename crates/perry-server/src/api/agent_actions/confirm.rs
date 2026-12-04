//! The confirmation of an agent action (design-v10 section 5).
//!
//! The server makes a dialog with the shape of a pi `confirm` request and sends it to the
//! clients of the session as `ui_request`. Only the user of the call can answer it. The
//! answer comes through `POST /sessions/{s}/ui-response`, and the route gives it to
//! [`Confirmations::answer`] before it looks at the runner. The runner never sees the request
//! or the answer, so the extension cannot make or answer a confirmation.
//!
//! The wait ends with a verdict: [`Verdict::Allow`] only for an answer of the right user.
//! Any other end (no, no answer, the session ended, the connection of the runner ended, the
//! task is dropped) is not an allow, so the action does not run.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use perry_protocol::client_ws::ServerMsg;
use perry_protocol::{SessionId, Topic, WorkspaceId};
use serde_json::json;
use tokio::sync::oneshot;

use crate::api::state::AppState;
use crate::db::SessionStatus;

/// The longest wait for an answer (design-v10 section 5).
pub const CONFIRM_WAIT: Duration = Duration::from_secs(10 * 60);

/// The start of the id of each confirmation that the server makes. An id with this start
/// never goes to the runner.
pub const ID_PREFIX: &str = "perry-confirm-";

/// The end of a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The user of the call said yes.
    Allow,
    /// The user of the call said no.
    Deny,
    /// Nobody answered in time.
    Timeout,
    /// The session or the runner connection ended.
    Cancelled,
}

/// What the route learns from [`Confirmations::answer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerOutcome {
    /// The id is not one of the server. The route handles it as a pi dialog.
    NotServer,
    /// The id is one of the server, but nothing waits for it (answered, ended or unknown).
    NotPending,
    /// The user is not the user of the call. The request stays open.
    WrongUser,
    /// The answer reached the waiting call.
    Accepted,
}

struct Waiter {
    workspace: WorkspaceId,
    /// The user who can answer.
    user_id: String,
    /// `None` after the first answer or a cancel: the first one wins.
    tx: Option<oneshot::Sender<Verdict>>,
    /// A cancel came. It stays after an `Allow`, so a cancel between the answer and the
    /// action still wins (see [`ask`]).
    cancelled: bool,
}

/// The open confirmations of the server.
pub struct Confirmations {
    inner: Mutex<HashMap<(SessionId, String), Waiter>>,
    wait: Mutex<Duration>,
}

impl Default for Confirmations {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            wait: Mutex::new(CONFIRM_WAIT),
        }
    }
}

impl Confirmations {
    /// The longest wait for an answer. It is [`CONFIRM_WAIT`] unless a test changed it.
    pub fn wait(&self) -> Duration {
        *self.wait.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Change the longest wait. Only the tests do it.
    #[doc(hidden)]
    pub fn set_wait(&self, wait: Duration) {
        *self.wait.lock().unwrap_or_else(|e| e.into_inner()) = wait;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(SessionId, String), Waiter>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn register(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        request_id: &str,
        user_id: &str,
    ) -> oneshot::Receiver<Verdict> {
        let (tx, rx) = oneshot::channel();
        self.lock().insert(
            (session, request_id.to_owned()),
            Waiter {
                workspace,
                user_id: user_id.to_owned(),
                tx: Some(tx),
                cancelled: false,
            },
        );
        rx
    }

    pub(super) fn was_cancelled(&self, session: SessionId, request_id: &str) -> bool {
        self.lock()
            .get(&(session, request_id.to_owned()))
            .is_some_and(|w| w.cancelled)
    }

    fn remove(&self, session: SessionId, request_id: &str) {
        self.lock().remove(&(session, request_id.to_owned()));
    }

    /// An answer from `user_id`. The check of the user and the claim are one step under the
    /// lock, so a wrong user cannot use up the request and two answers have one winner.
    /// `allow` is the answer: `true` is yes. Anything else is no.
    pub fn answer(
        &self,
        session: SessionId,
        request_id: &str,
        user_id: &str,
        allow: bool,
    ) -> AnswerOutcome {
        let mut map = self.lock();
        let Some(waiter) = map.get_mut(&(session, request_id.to_owned())) else {
            return if request_id.starts_with(ID_PREFIX) {
                AnswerOutcome::NotPending
            } else {
                AnswerOutcome::NotServer
            };
        };
        if waiter.user_id != user_id {
            return AnswerOutcome::WrongUser;
        }
        let Some(tx) = waiter.tx.take() else {
            return AnswerOutcome::NotPending;
        };
        let verdict = if allow { Verdict::Allow } else { Verdict::Deny };
        match tx.send(verdict) {
            Ok(()) => AnswerOutcome::Accepted,
            // The call is gone (its task was dropped).
            Err(_) => AnswerOutcome::NotPending,
        }
    }

    /// End all open confirmations of a session. The waiting calls get `Cancelled`.
    pub fn cancel_session(&self, session: SessionId) {
        for ((s, _), waiter) in self.lock().iter_mut() {
            if *s == session {
                waiter.cancelled = true;
                if let Some(tx) = waiter.tx.take() {
                    let _ = tx.send(Verdict::Cancelled);
                }
            }
        }
    }

    /// End all open confirmations of a workspace (its runner connection ended).
    pub fn cancel_workspace(&self, workspace: WorkspaceId) {
        for waiter in self.lock().values_mut() {
            if waiter.workspace == workspace {
                waiter.cancelled = true;
                if let Some(tx) = waiter.tx.take() {
                    let _ = tx.send(Verdict::Cancelled);
                }
            }
        }
    }

    /// The ids of the open confirmations of a session, sorted. For the tests.
    #[cfg(test)]
    pub fn open_ids(&self, session: SessionId) -> Vec<String> {
        let mut ids: Vec<String> = self
            .lock()
            .iter()
            .filter(|((s, _), w)| *s == session && w.tx.is_some())
            .map(|((_, r), _)| r.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Whether a session has an open confirmation.
    pub fn has_session(&self, session: SessionId) -> bool {
        self.lock().keys().any(|(s, _)| *s == session)
    }
}

/// What the user sees.
pub struct Dialog<'a> {
    pub title: &'a str,
    pub message: &'a str,
}

/// Ends the dialog when the wait ends, also when the task of the call is dropped.
struct Cleanup {
    st: AppState,
    workspace: WorkspaceId,
    session: SessionId,
    request_id: String,
    done: bool,
}

impl Cleanup {
    /// Remove the waiter and the pending request, tell the clients, and leave `waiting_ui`
    /// when nothing else waits.
    fn end_sync(&self) {
        self.st
            .agent_confirms
            .remove(self.session, &self.request_id);
        if self
            .st
            .hub
            .remove_pending_ui(self.session, &self.request_id)
        {
            self.st.hub.publish(
                self.workspace,
                &[Topic::Session(self.session)],
                &ServerMsg::UiResolved {
                    session_id: self.session,
                    request_id: self.request_id.clone(),
                },
            );
        }
    }

    async fn end(mut self) {
        self.done = true;
        self.end_sync();
        restore_status(&self.st, self.session).await;
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        // The task of the call was dropped in the wait. Do the same work in a new task.
        self.end_sync();
        let st = self.st.clone();
        let session = self.session;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move { restore_status(&st, session).await });
        }
    }
}

/// A session that waited for the user goes back to `running` when no request is open.
async fn restore_status(st: &AppState, session: SessionId) {
    if st.hub.has_pending_ui(session) {
        return;
    }
    if let Ok(Some(row)) = st.db.get_session(&session.to_string()).await
        && row.status == SessionStatus::WaitingUi
    {
        st.set_status(&row, SessionStatus::Running).await;
    }
}

/// Ask `user_id` in the app and wait for the answer, at most `wait`.
///
/// The request is in the hub before the call publishes it, so a client that subscribes later
/// gets it too.
pub async fn ask(
    st: &AppState,
    workspace: WorkspaceId,
    session: SessionId,
    user_id: &str,
    dialog: Dialog<'_>,
    wait: Duration,
) -> Verdict {
    let request_id = format!("{ID_PREFIX}{}", uuid::Uuid::now_v7());
    let rx = st
        .agent_confirms
        .register(workspace, session, &request_id, user_id);
    let cleanup = Cleanup {
        st: st.clone(),
        workspace,
        session,
        request_id: request_id.clone(),
        done: false,
    };
    let request = json!({
        "type": "extension_ui_request",
        "id": request_id,
        "method": "confirm",
        "title": dialog.title,
        "message": dialog.message,
    });
    if !st
        .hub
        .add_pending_server_ui(workspace, session, &request_id, request.clone())
    {
        cleanup.end().await;
        return Verdict::Cancelled;
    }
    st.hub.publish(
        workspace,
        &[Topic::Session(session)],
        &ServerMsg::UiRequest {
            session_id: session,
            request,
        },
    );
    if let Ok(Some(row)) = st.db.get_session(&session.to_string()).await {
        if let Err(err) = st.db.record_ui_request(&row.id).await {
            tracing::error!(%err, "cannot record a UI request");
        }
        st.set_status(&row, SessionStatus::WaitingUi).await;
    }
    let verdict = match tokio::time::timeout(wait, rx).await {
        Ok(Ok(verdict)) => verdict,
        // The sender is gone without a verdict. This is not an allow.
        Ok(Err(_)) => Verdict::Cancelled,
        Err(_) => Verdict::Timeout,
    };
    // A cancel that came after the answer wins: the turn or the connection is gone.
    let verdict =
        if verdict == Verdict::Allow && st.agent_confirms.was_cancelled(session, &request_id) {
            Verdict::Cancelled
        } else {
            verdict
        };
    cleanup.end().await;
    verdict
}
