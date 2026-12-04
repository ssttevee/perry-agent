//! The git author of a pi process (design-v11 section 4).
//!
//! The server adds `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME` and
//! `GIT_COMMITTER_EMAIL` to the environment of each new pi process. The values come from the
//! profile of the acting user (design-v10 section 3): the owner of a private session, or the
//! user who sent the last prompt of a shared session (a new session has its creator). A child
//! session has the user of its root session.
//!
//! - A variable that the environment settings set (design-v9 section 11) is not added. The
//!   settings win, so the user can choose an author for a workspace or the instance.
//! - A missing name or email is left out. Perry never makes up an identity. A dotfile
//!   `.gitconfig` can then give a default.
//! - The process keeps its environment. A shared session that gets a prompt from another user
//!   keeps the author of its process until the process starts again (an idle stop or a
//!   restart). This is a limit of the design: the environment of a process cannot change.

use std::collections::BTreeMap;

use super::agent_actions::acting_user;
use super::state::AppState;
use crate::db;
use crate::layers::env as env_layers;

/// A value that git can take: not empty, no control character, at most 256 bytes.
fn clean(value: Option<&str>) -> Option<&str> {
    let v = value?.trim();
    let ok = !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control);
    ok.then_some(v)
}

/// Make the variables for a name and an email. `settings` is the effective environment of the
/// workspace: a name that it has is left out.
pub fn author_env(
    name: Option<&str>,
    email: Option<&str>,
    settings: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut add = |names: [&str; 2], value: Option<&str>| {
        let Some(value) = clean(value) else { return };
        for n in names {
            if !settings.contains_key(n) {
                out.insert(n.to_owned(), value.to_owned());
            }
        }
    };
    add(["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"], name);
    add(["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"], email);
    out
}

/// The author variables for the pi process of a session. A failure is logged and gives an empty
/// map: a session must start without an author.
pub async fn session_env(st: &AppState, session: &db::Session) -> BTreeMap<String, String> {
    match try_session_env(st, session).await {
        Ok(env) => env,
        Err(err) => {
            tracing::warn!(session = %session.id, error = ?err, "cannot find the git author");
            BTreeMap::new()
        }
    }
}

async fn try_session_env(
    st: &AppState,
    session: &db::Session,
) -> Result<BTreeMap<String, String>, super::error::ApiErr> {
    let user_id = acting_user(st, session)
        .await?
        .unwrap_or_else(|| session.created_by.clone());
    let Some(user) = st.db.get_user(&user_id).await? else {
        return Ok(BTreeMap::new());
    };
    let settings = env_layers::effective(&st.db, &session.workspace_id)
        .await?
        .to_map();
    Ok(author_env(
        user.display_name.as_deref(),
        user.email.as_deref(),
        &settings,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four variable names.
    const NAMES: [&str; 4] = [
        "GIT_AUTHOR_NAME",
        "GIT_AUTHOR_EMAIL",
        "GIT_COMMITTER_NAME",
        "GIT_COMMITTER_EMAIL",
    ];

    fn settings(names: &[&str]) -> BTreeMap<String, String> {
        names
            .iter()
            .map(|n| ((*n).to_owned(), "x".to_owned()))
            .collect()
    }

    #[test]
    fn name_and_email_fill_the_four_variables() {
        let env = author_env(Some(" Ada L "), Some("ada@example.test"), &settings(&[]));
        assert_eq!(env.len(), 4);
        assert_eq!(env["GIT_AUTHOR_NAME"], "Ada L");
        assert_eq!(env["GIT_COMMITTER_NAME"], "Ada L");
        assert_eq!(env["GIT_AUTHOR_EMAIL"], "ada@example.test");
        assert_eq!(env["GIT_COMMITTER_EMAIL"], "ada@example.test");
    }

    #[test]
    fn a_missing_field_is_left_out_and_never_made_up() {
        let only_email = author_env(None, Some("a@example.test"), &settings(&[]));
        assert_eq!(only_email.len(), 2);
        assert!(!only_email.contains_key("GIT_AUTHOR_NAME"));
        assert!(author_env(None, None, &settings(&[])).is_empty());
        assert!(author_env(Some("  "), Some(""), &settings(&[])).is_empty());
    }

    #[test]
    fn a_value_with_a_control_character_is_left_out() {
        assert!(author_env(Some("a\nb"), Some("a\0b"), &settings(&[])).is_empty());
        let long = "a".repeat(257);
        assert!(author_env(Some(&long), None, &settings(&[])).is_empty());
    }

    #[test]
    fn the_environment_settings_win_for_each_name() {
        let env = author_env(
            Some("A"),
            Some("a@example.test"),
            &settings(&["GIT_AUTHOR_NAME"]),
        );
        assert!(!env.contains_key("GIT_AUTHOR_NAME"));
        assert_eq!(env["GIT_COMMITTER_NAME"], "A");
        assert_eq!(env.len(), 3);
        let all = author_env(Some("A"), Some("a@b.test"), &settings(&NAMES));
        assert!(all.is_empty());
    }
}
