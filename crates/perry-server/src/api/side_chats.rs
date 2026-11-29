//! Side chats, version 2 (WI-063): locks, start data and titles (design-v4 sections 5.0, 5.1
//! and 5.4).
//!
//! # Lock order
//!
//! The lock of the parent comes first, then the lock of the side chat. No code takes the lock
//! of a side chat and then the lock of its parent. All locks come from
//! [`AppState::parent_lock`] (one lock for each session id). These operations follow the order:
//!
//! - the start of a side chat (the fork): the parent lock, then the lock of the new row;
//! - a prompt, a model change or a read of a side chat that starts it again: [`lock_side_chat`];
//! - the archive, restore and delete of a side chat (`sessions.rs`): the parent lock, then the
//!   lock of the side chat;
//! - the archive of the parent: its own lock first, then the lock of each child (the cascade).

use perry_protocol::runner::SideChatOf;
use tokio::sync::OwnedMutexGuard;

use super::error::{ApiErr, ApiResult};
use super::mapping;
use super::state::AppState;
use crate::db::{self, SessionTrigger, UpdateSession};

/// The most characters of a title that comes from the first prompt.
pub const TITLE_MAX_CHARS: usize = 48;

/// The locks of a side chat and of its parent. Drop the value to release both.
pub(crate) struct SideChatGuards {
    _parent: OwnedMutexGuard<()>,
    _side_chat: OwnedMutexGuard<()>,
}

/// Take the locks of a side chat in the right order and read its row again.
///
/// Returns `None` for the guards when `row` is not a side chat. The row can have changed while
/// the call waited, so the caller must use the returned row. An archived side chat gets 409.
pub(crate) async fn lock_side_chat(
    st: &AppState,
    row: &db::Session,
) -> ApiResult<(Option<SideChatGuards>, db::Session)> {
    let (Some(parent_id), SessionTrigger::SideChat) = (&row.parent_session_id, row.trigger) else {
        return Ok((None, row.clone()));
    };
    let parent = st.parent_lock(parent_id).lock_owned().await;
    let own = st.parent_lock(&row.id).lock_owned().await;
    let fresh = st
        .db
        .get_session(&row.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    if fresh.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    Ok((
        Some(SideChatGuards {
            _parent: parent,
            _side_chat: own,
        }),
        fresh,
    ))
}

/// What the runner needs to start a side chat: its parent, the parent file now and the fork
/// point that the server stored. `None` for all other sessions.
pub(crate) async fn side_chat_of(
    st: &AppState,
    row: &db::Session,
) -> ApiResult<Option<SideChatOf>> {
    if row.trigger != SessionTrigger::SideChat {
        return Ok(None);
    }
    let Some(parent_id) = &row.parent_session_id else {
        return Ok(None);
    };
    let parent_file = st
        .db
        .get_session(parent_id)
        .await?
        .and_then(|parent| parent.pi_session_file);
    Ok(Some(SideChatOf {
        parent_session_id: mapping::id(parent_id)?,
        parent_pi_session_file: parent_file,
        fork_entry_id: row.fork_entry_id.clone(),
    }))
}

/// The title that a side chat gets from its first prompt: the first 48 characters, with white
/// space collapsed. `None` when the prompt has no text.
pub fn title_from_prompt(text: &str) -> Option<String> {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // The cut can end after a space. Remove it.
    let cut: String = flat.chars().take(TITLE_MAX_CHARS).collect();
    let cut = cut.trim_end();
    (!cut.is_empty()).then(|| cut.to_owned())
}

/// True when `title` is a title that the server made at the start: "Side chat N".
pub fn is_default_title(title: Option<&str>) -> bool {
    let Some(title) = title else { return true };
    match title.strip_prefix("Side chat ") {
        Some(n) => !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// Give a side chat the title of its first prompt. The caller holds the lock of the side chat
/// (see [`lock_side_chat`]) and has just sent the prompt. Nothing changes when the side chat
/// had a prompt before, or when the user changed the title.
pub(crate) async fn title_from_first_prompt(
    st: &AppState,
    before: &db::Session,
    text: &str,
) -> ApiResult<()> {
    if before.trigger != SessionTrigger::SideChat
        || before.last_prompt_at.is_some()
        || !is_default_title(before.title.as_deref())
    {
        return Ok(());
    }
    let Some(title) = title_from_prompt(text) else {
        return Ok(());
    };
    st.db
        .update_session(
            &before.id,
            UpdateSession {
                title: Some(Some(title)),
                ..Default::default()
            },
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_has_48_characters_and_one_space_between_words() {
        assert_eq!(
            title_from_prompt("  fix \n the   bug ").as_deref(),
            Some("fix the bug")
        );
        let long = "é".repeat(100);
        assert_eq!(title_from_prompt(&long).unwrap().chars().count(), 48);
        assert_eq!(title_from_prompt("  \n "), None);
    }

    #[test]
    fn a_cut_title_has_no_space_at_its_end() {
        // The 48th character is a space. The cut must remove it.
        let text = format!("{} later", "x".repeat(47));
        let title = title_from_prompt(&text).unwrap();
        assert_eq!(title, "x".repeat(47));
        // A cut inside a word keeps the word part.
        let text = format!("{} later", "x".repeat(46));
        assert_eq!(
            title_from_prompt(&text).unwrap(),
            format!("{} l", "x".repeat(46))
        );
    }

    #[test]
    fn a_default_title_is_side_chat_and_a_number() {
        assert!(is_default_title(None));
        assert!(is_default_title(Some("Side chat 3")));
        assert!(!is_default_title(Some("Side chat")));
        assert!(!is_default_title(Some("Side chat 3b")));
        assert!(!is_default_title(Some("My name")));
    }
}
