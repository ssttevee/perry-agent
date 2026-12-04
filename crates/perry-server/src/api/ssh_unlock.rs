//! The unlock of a locked SSH key (WI-164, design-v11 section 3.3).
//!
//! The runner sends `RunnerRequest::SshUnlock` when ssh needs a key that has a passphrase. The
//! server finds the user of the session (design-v10 section 3), checks that this session may
//! use the key, shows a password dialog to that user, and waits for the answer. The passphrase
//! goes back to the runner in the answer of the request. The server does not store it, write it
//! to the record or the log, or send it to a client. The dialog is a server-made `ui_request`
//! with the `password` flag (see `confirm::ask_password`).
//!
//! Which session may use which key:
//!
//! - an instance key: all sessions of all workspaces,
//! - a workspace key: the sessions of that workspace,
//! - a user key: only a private session of the owner of the key, and only for the owner. A
//!   shared session never gets a user key, and it cannot unlock one.

use perry_protocol::runner::{ApiKey, RunnerResponse};
use perry_protocol::{SessionId, WorkspaceId};

use super::agent_actions::confirm::{PasswordDialog, PasswordOutcome, ask_password};
use super::error::ApiErr;
use super::state::AppState;
use crate::db::{Action, SecretScope};

fn error(code: &str, message: impl Into<String>) -> RunnerResponse {
    RunnerResponse::Error {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// `RunnerRequest::SshUnlock`.
pub async fn handle(
    st: &AppState,
    workspace: WorkspaceId,
    session_id: SessionId,
    key_id: String,
    retry: bool,
) -> RunnerResponse {
    match run(st, workspace, session_id, &key_id, retry).await {
        Ok(passphrase) => RunnerResponse::SshUnlockAnswer {
            passphrase: ApiKey(passphrase),
        },
        Err((code, message)) => error(code, message),
    }
}

/// The user and the key of one request, after the checks.
struct Checked {
    user_id: String,
    key: crate::db::SshKeyRow,
}

type Failure = (&'static str, String);

fn fail(err: ApiErr) -> Failure {
    let code = match err.code {
        "not_found" => "not_found",
        "forbidden" => "forbidden",
        _ => "unavailable",
    };
    (code, err.message)
}

fn db_fail(err: crate::db::DbError) -> Failure {
    fail(err.into())
}

/// The checks of the request. They run before the dialog and again after the answer, so a
/// change in between (the session became shared, the key was deleted or replaced, the user of
/// the session changed) ends the unlock.
async fn check(
    st: &AppState,
    workspace: WorkspaceId,
    session_id: SessionId,
    key_id: &str,
    expected: Option<&Checked>,
) -> Result<Checked, Failure> {
    let session = st
        .db
        .get_session(&session_id.to_string())
        .await
        .map_err(db_fail)?
        .filter(|s| s.workspace_id == workspace.to_string())
        .ok_or(("not_found", "the session does not exist".to_owned()))?;
    let Some(user_id) = super::agent_actions::acting_user(st, &session)
        .await
        .map_err(fail)?
    else {
        return Err((
            "forbidden",
            "no person sent a prompt to this session, so nobody can unlock the key".to_owned(),
        ));
    };
    for action in [Action::View, Action::UseSessions] {
        if !st
            .db
            .can(&user_id, action, Some(&session.workspace_id))
            .await
            .map_err(db_fail)?
        {
            return Err((
                "forbidden",
                "the user of this session cannot use sessions of this workspace".to_owned(),
            ));
        }
    }
    let key = st
        .db
        .get_ssh_key(key_id)
        .await
        .map_err(db_fail)?
        .ok_or(("not_found", "the key does not exist".to_owned()))?;
    if !key.has_passphrase {
        return Err(("forbidden", "this key has no passphrase".to_owned()));
    }
    match key.scope {
        SecretScope::Global => {}
        SecretScope::Workspace => {
            if key.owner_id.as_deref() != Some(session.workspace_id.as_str()) {
                // The same text as a missing key: a key of another workspace is not visible.
                return Err(("not_found", "the key does not exist".to_owned()));
            }
        }
        SecretScope::User => {
            // A user key is for the owner in a private session of the owner. Nothing else.
            let owner = crate::ssh_keys::private_owner(st, &session)
                .await
                .map_err(db_fail)?;
            let allowed = owner.as_deref() == key.owner_id.as_deref()
                && owner.as_deref() == Some(user_id.as_str());
            if !allowed {
                return Err(("not_found", "the key does not exist".to_owned()));
            }
        }
    }
    let checked = Checked { user_id, key };
    if let Some(before) = expected
        && (before.user_id != checked.user_id
            || before.key.fingerprint != checked.key.fingerprint
            || before.key.updated_at != checked.key.updated_at)
    {
        return Err((
            "cancelled",
            "the session or the key changed while the dialog was open".to_owned(),
        ));
    }
    Ok(checked)
}

async fn run(
    st: &AppState,
    workspace: WorkspaceId,
    session_id: SessionId,
    key_id: &str,
    retry: bool,
) -> Result<String, Failure> {
    let first = check(st, workspace, session_id, key_id, None).await?;
    let ttl_minutes = (crate::ssh_keys::unlock_ttl_secs() / 60).max(1);
    let title = if retry {
        format!(
            "Wrong passphrase for SSH key \"{}\". Try again",
            first.key.name
        )
    } else {
        format!("Passphrase for SSH key \"{}\"", first.key.name)
    };
    let message = format!(
        "A command in this session needs the SSH key \"{}\" ({}). Enter its passphrase. \
         Perry does not store the passphrase. The key stays unlocked for {ttl_minutes} minutes. \
         If your app is old, it shows a plain text field and the text you type is visible.",
        first.key.name, first.key.fingerprint
    );
    let outcome = ask_password(
        st,
        workspace,
        session_id,
        &first.user_id,
        PasswordDialog {
            title: &title,
            message: &message,
        },
        st.agent_confirms.password_wait(),
    )
    .await;
    match outcome {
        PasswordOutcome::Text(text) => {
            // The state can change during the wait. Check it again before the passphrase
            // leaves the server.
            check(st, workspace, session_id, key_id, Some(&first)).await?;
            Ok(text.0)
        }
        PasswordOutcome::Cancelled => Err(("denied", "the user cancelled the dialog".to_owned())),
        PasswordOutcome::Timeout => Err((
            "timeout",
            "the user did not answer in time".to_owned(),
        )),
        PasswordOutcome::Closed => Err((
            "cancelled",
            "the session stopped before the user answered".to_owned(),
        )),
    }
}
