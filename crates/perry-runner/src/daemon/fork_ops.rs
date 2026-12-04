//! A fork from a user message (WI-064, design-v4 section 7.4).
//!
//! The runner starts pi on the session file of the parent and sends the pi `fork` command.
//! Pi then makes a new session file that ends before the chosen message, and the same process
//! is the process of the new session. The parent file does not change. This is better than
//! `--fork <file>` followed by `fork`: that start makes a full copy of the parent that nobody
//! uses.

use std::path::{Path, PathBuf};

use perry_protocol::SessionId;
use serde_json::{Value, json};

use super::{OpError, State};
use crate::backend::SessionConfig;
use crate::error::Error;

/// The values of a `fork_session` request, without the ids.
pub(super) struct ForkParams {
    pub cwd: String,
    pub parent_pi_session_file: String,
    pub entry_id: String,
    pub model: Option<String>,
    pub env: std::collections::BTreeMap<String, String>,
}

/// What a successful fork gives.
pub(super) struct Forked {
    /// The text of the message that the session was forked from.
    pub text: String,
    pub pi_session_id: Option<String>,
    pub pi_session_file: Option<String>,
}

/// Fork a new session. On an error, no process and no session entry stay.
pub(super) async fn fork(
    state: &State,
    session_id: SessionId,
    params: ForkParams,
    session_env: std::collections::BTreeMap<String, String>,
) -> Result<Forked, OpError> {
    let ForkParams {
        cwd,
        parent_pi_session_file,
        entry_id,
        model,
        ..
    } = params;
    let key = session_id.to_string();
    let session_dir = state.config.session_dir();
    let parent = PathBuf::from(&parent_pi_session_file);
    if !super::conn::inside_session_dir(&session_dir, &parent).await {
        return Err(OpError::new(
            "invalid_input",
            "the parent file is not in the session directory",
        ));
    }
    if !tokio::fs::try_exists(&parent).await.unwrap_or(false) {
        return Err(OpError::new(
            "not_found",
            "the parent has no session file yet",
        ));
    }
    tokio::fs::create_dir_all(&session_dir)
        .await
        .map_err(|e| OpError::new("io_error", e.to_string()))?;
    let owned_env: std::collections::BTreeSet<String> = session_env.keys().cloned().collect();
    let config = SessionConfig {
        cwd: PathBuf::from(cwd),
        env: session_env,
        session_dir,
        session_file: Some(parent.clone()),
        session_id: None,
        fork_from: None,
        model,
        no_session: false,
        extra_args: Vec::new(),
        args_hook: Some(crate::extensions::args_hook(
            state.extensions.clone(),
            state.discovery.clone(),
            state.config.agent_dir().join("settings.json"),
        )),
        env_hook: Some(state.ssh.hook(
            session_id,
            Some(state.env_settings.hook(
                owned_env,
                state.delegates.prepare_session_of(session_id, false, None),
            )),
        )),
    };
    let sup = &state.supervisor;
    if let Err(e) = sup.create_session(&key, config).await {
        if !matches!(e, Error::SessionExists(_)) {
            // The start failed. A delegate entry and a token for it would stay for ever.
            state.delegates.forget_session(session_id);
        }
        return Err(e.into());
    }
    let result = run_fork(state, &key, &parent, &entry_id).await;
    if result.is_err() {
        discard(state, session_id, &key, &parent).await;
    }
    result
}

async fn run_fork(
    state: &State,
    key: &str,
    parent: &Path,
    entry_id: &str,
) -> Result<Forked, OpError> {
    let sup = &state.supervisor;
    let response = sup
        .send(key, json!({"type": "fork", "entryId": entry_id}))
        .await?;
    let text = text_of(&response)?;
    // The supervisor reads `get_state` after a successful `fork`, so the status has the new file.
    let status = sup.status(key).await?;
    match &status.session_file {
        Some(file) if file != parent => {}
        _ => {
            return Err(OpError::new(
                "internal",
                "pi did not report a new session file after the fork",
            ));
        }
    }
    Ok(Forked {
        text,
        pi_session_id: status.pi_session_id,
        pi_session_file: status.session_file.map(|p| p.display().to_string()),
    })
}

/// The text of a successful `fork` response, or the error of a cancel or of pi.
fn text_of(response: &Value) -> Result<String, OpError> {
    if response.get("success").and_then(Value::as_bool) != Some(true) {
        let text = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("no error text");
        return Err(OpError::new(
            "invalid_input",
            format!("pi did not fork: {text}"),
        ));
    }
    let data = response.get("data").unwrap_or(&Value::Null);
    if data.get("cancelled").and_then(Value::as_bool) == Some(true) {
        return Err(OpError::new(
            "fork_cancelled",
            "an extension cancelled the fork",
        ));
    }
    Ok(data
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

/// Stop the process of a failed fork and forget the session. When pi made a new file before the
/// failure, remove it: nobody knows its name.
async fn discard(state: &State, session_id: SessionId, key: &str, parent: &Path) {
    let made = state
        .supervisor
        .status(key)
        .await
        .ok()
        .and_then(|s| s.session_file)
        .filter(|file| file != parent);
    if let Err(e) = state.supervisor.remove_session(key).await {
        tracing::warn!(session = %key, %e, "cannot remove a failed fork session");
    }
    state.delegates.forget_session(session_id);
    if let Some(file) = made
        && super::conn::inside_session_dir(&state.config.session_dir(), &file).await
        && let Err(e) = tokio::fs::remove_file(&file).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(session = %key, %e, "cannot remove the file of a failed fork");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_of_reads_the_text_the_cancel_and_the_error() {
        let ok = json!({"success": true, "data": {"text": "hi", "cancelled": false}});
        assert_eq!(text_of(&ok).unwrap(), "hi");
        let cancelled = json!({"success": true, "data": {"cancelled": true}});
        assert_eq!(text_of(&cancelled).unwrap_err().code, "fork_cancelled");
        let bad = json!({"success": false, "error": "Invalid entry ID for forking"});
        let err = text_of(&bad).unwrap_err();
        assert_eq!(err.code, "invalid_input");
        assert!(err.message.contains("Invalid entry ID"));
    }
}
