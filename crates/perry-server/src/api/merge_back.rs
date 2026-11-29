//! Side chats, version 2: merge back (WI-066, design-v4 section 5.3).
//!
//! A side chat adds what it said after the fork point to the next prompt of its parent.
//!
//! - `POST /sessions/{side}/merge-back` stores the text as the pending merge of the parent.
//! - `DELETE /sessions/{parent}/pending-merge` cancels it.
//! - The next normal prompt of the parent carries the text (key `perry_merge_back` in the
//!   command). The runner hands it to the Perry extension. The extension makes the custom
//!   message `perry-merge-back` with `details.merge_id`.
//! - The server marks the merge delivered when that message shows in the event stream. It also
//!   looks for the merge id in the parent transcript before each send and when a client reads
//!   the entries. A merge that the transcript has is never sent again.
//!
//! # Locks
//!
//! The parent lock comes first, then the lock of the side chat (see `side_chats.rs`). A merge
//! takes both. A cancel and each prompt of a top-level session take the parent lock. The prompt
//! holds it until pi accepts the prompt, not until the turn ends. The mark of a delivery needs
//! no lock: it is one conditional update.

use axum::Json;
use axum::extract::State;
use perry_protocol::runner::{MERGE_BACK_CUSTOM_TYPE, MergeBackContext};
use perry_protocol::{self as p, SessionId, WorkspaceId};
use serde_json::{Value, json};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Path};
use super::mapping;
use super::sessions::{check_rpc, ensure_started};
use super::state::AppState;
use crate::db::{self, Action, NewMerge, SessionStatus, SessionTrigger};

/// The most characters of the merge text.
pub const MERGE_MAX_CHARS: usize = 64_000;
/// The most characters of the line of a tool call.
const TOOL_LINE_MAX_CHARS: usize = 240;

const SIDE_NOT_DONE: &str = "Complete a turn in this side chat before you merge it back.";
const PARENT_BUSY: &str =
    "Finish or stop the work of the main session and clear its queue before you merge back.";
const OTHER_PENDING: &str = "The main session already has pending context from another side chat. Send a message there first.";
const SEND_NORMAL: &str = "Send a normal prompt to apply the pending context.";
const WAIT_IDLE: &str = "Wait until the main session is idle to send the pending context.";

/// The `pending_merge` field of the view of a parent.
pub(crate) async fn pending_merge_view(
    st: &AppState,
    parent_id: &str,
) -> ApiResult<Option<p::PendingMerge>> {
    let Some(merge) = st.db.pending_merge(parent_id).await? else {
        return Ok(None);
    };
    Ok(Some(p::PendingMerge {
        side_chat_id: mapping::id(&merge.side_chat_id)?,
        title: st.db.session_title(&merge.side_chat_id).await?,
        created_at: merge.created_at,
    }))
}

// ---- the text ----

/// The text of a message content (a string, or a list of blocks).
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn compact(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// The items of the side chat entries: one for each user message and each assistant message
/// (the text, then one line for each tool call). `entries` are the entries after the fork point.
fn items_of(entries: &[Value]) -> Vec<String> {
    let mut items = Vec::new();
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else {
            continue;
        };
        let content = message.get("content").unwrap_or(&Value::Null);
        match message.get("role").and_then(Value::as_str) {
            Some("user") => {
                let text = content_text(content);
                if !text.trim().is_empty() {
                    items.push(format!("User: {}", text.trim()));
                }
            }
            Some("assistant") => {
                let mut lines = Vec::new();
                let text = content_text(content);
                if !text.trim().is_empty() {
                    lines.push(format!("Assistant: {}", text.trim()));
                }
                for call in content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("toolCall"))
                {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args = call.get("arguments").unwrap_or(&Value::Null);
                    let args = compact(&args.to_string(), TOOL_LINE_MAX_CHARS);
                    lines.push(format!("Tool call: {name} {args}"));
                }
                if !lines.is_empty() {
                    items.push(lines.join("\n"));
                }
            }
            _ => {}
        }
    }
    items
}

/// Build the merge text from the items. It keeps the newest items under `cap` characters and
/// says so when older items go. Returns `None` when there are no items.
fn build_text(title: &str, items: &[String], cap: usize) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let head = format!("Context from side chat \"{title}\":\n\n");
    let cut_note = "Earlier items cut.\n\n";
    let sep = 2; // "\n\n" between items
    let mut used = head.chars().count();
    let mut taken: Vec<String> = Vec::new();
    let mut dropped = false;
    for (index, item) in items.iter().enumerate().rev() {
        let cost = item.chars().count() + sep;
        // An older item can still be dropped later, so keep room for the note.
        let reserve = if index > 0 {
            cut_note.chars().count()
        } else {
            0
        };
        if used + cost + reserve > cap {
            let nothing_yet = taken.is_empty();
            if nothing_yet {
                // The newest item alone is too long. Keep its end, where the result is.
                let room = cap.saturating_sub(used + reserve + sep + 3);
                let skip = item.chars().count().saturating_sub(room);
                let mut cut = String::from("...");
                cut.extend(item.chars().skip(skip));
                taken.push(cut);
            }
            // The items before this one are dropped. So is this one, unless it was cut above.
            dropped = !nothing_yet || index > 0;
            break;
        }
        used += cost;
        taken.push(item.clone());
    }
    taken.reverse();
    let mut text = head;
    if dropped {
        text.push_str(cut_note);
    }
    text.push_str(&taken.join("\n\n"));
    Some(text)
}

/// The entries of a side chat after the fork point. A fork point that is not in the list is an
/// error: the entries would then include the history that the side chat copied.
fn after_fork_point<'a>(
    entries: &'a [Value],
    fork_entry_id: Option<&str>,
) -> ApiResult<&'a [Value]> {
    let Some(fork) = fork_entry_id else {
        return Ok(entries);
    };
    match entries
        .iter()
        .position(|e| e.get("id").and_then(Value::as_str) == Some(fork))
    {
        Some(at) => Ok(&entries[at + 1..]),
        None => Err(ApiErr::conflict(
            "the fork point is not in the transcript of this side chat",
        )),
    }
}

// ---- the merge ----

fn is_idle(status: SessionStatus) -> bool {
    matches!(status, SessionStatus::Idle | SessionStatus::Stopped)
}

/// Check with pi that the parent does not run and has no queue. It fails closed: an answer
/// that does not say so is a refusal.
async fn parent_is_quiet(st: &AppState, parent: &db::Session) -> ApiResult<()> {
    if !is_idle(parent.status) {
        return Err(ApiErr::conflict(PARENT_BUSY));
    }
    // A stopped process has no queue (the runner clears it).
    if parent.status == SessionStatus::Stopped {
        return Ok(());
    }
    let ws: WorkspaceId = mapping::id(&parent.workspace_id)?;
    let sid: SessionId = mapping::id(&parent.id)?;
    let response = check_rpc(st.runner.rpc(ws, sid, json!({"type": "get_state"})).await?)?;
    let data = response.get("data").unwrap_or(&Value::Null);
    let streaming = data.get("isStreaming").and_then(Value::as_bool);
    let pending = data.get("pendingMessageCount").and_then(Value::as_u64);
    match (streaming, pending) {
        (Some(false), Some(0)) => Ok(()),
        (Some(_), Some(_)) => Err(ApiErr::conflict(PARENT_BUSY)),
        _ => Err(ApiErr::conflict(
            "the state of the main session is not known; try again",
        )),
    }
}

/// `POST /sessions/{side}/merge-back`. Returns the parent with its `pending_merge`.
pub async fn merge_back(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<p::Session>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    let (Some(parent_id), SessionTrigger::SideChat) = (row.parent_session_id.clone(), row.trigger)
    else {
        return Err(ApiErr::conflict("only a side chat can merge back"));
    };
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    // The parent lock, then the lock of the side chat. Both rows are read again under them.
    let (guards, side) = super::side_chats::lock_side_chat(&st, &row).await?;
    let _guards = guards;
    let parent = st
        .db
        .get_session(&parent_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    if parent.archived_at.is_some() {
        return Err(ApiErr::conflict("the main session is archived"));
    }
    if !is_idle(side.status) || side.last_run_ended_at.is_none() {
        return Err(ApiErr::conflict(SIDE_NOT_DONE));
    }
    if let Some(pending) = st.db.pending_merge(&parent.id).await?
        && pending.side_chat_id != side.id
    {
        return Err(ApiErr::conflict(OTHER_PENDING));
    }
    parent_is_quiet(&st, &parent).await?;

    // Read the entries of the side chat. The side chat is idle, so they are stable.
    let side = ensure_started(&st, &side).await?;
    let entries = read_entries(&st, &side).await?;
    let items = items_of(after_fork_point(&entries, side.fork_entry_id.as_deref())?);
    let title = side.title.as_deref().unwrap_or("Side chat");
    let text = build_text(title, &items, MERGE_MAX_CHARS)
        .ok_or_else(|| ApiErr::conflict("This side chat has nothing to merge back."))?;
    st.db
        .put_pending_merge(NewMerge {
            parent_session_id: parent.id.clone(),
            side_chat_id: side.id.clone(),
            text,
            created_by: user.user_id.clone(),
        })
        .await
        .map_err(|e| match e {
            db::DbError::Conflict(_) => ApiErr::conflict(OTHER_PENDING),
            other => other.into(),
        })?;
    publish_parent(&st, &parent.id).await
}

/// `DELETE /sessions/{parent}/pending-merge`.
pub async fn cancel(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<p::Session>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if row.is_child() {
        return Err(ApiErr::conflict("only a main session has a pending merge"));
    }
    let _guard = st.parent_lock(&row.id).lock_owned().await;
    if !st.db.cancel_pending_merge(&row.id).await? {
        return Err(ApiErr::not_found("pending merge"));
    }
    publish_parent(&st, &row.id).await
}

async fn publish_parent(st: &AppState, parent_id: &str) -> ApiResult<Json<p::Session>> {
    let parent = st
        .db
        .get_session(parent_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    st.publish_session_updated(&parent).await;
    Ok(Json(st.session_view(&parent).await?))
}

/// All entries of a session that runs.
async fn read_entries(st: &AppState, row: &db::Session) -> ApiResult<Vec<Value>> {
    let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
    let sid: SessionId = mapping::id(&row.id)?;
    let response = check_rpc(
        st.runner
            .rpc(ws, sid, json!({"type": "get_entries"}))
            .await?,
    )?;
    // An answer without the list is an error. An empty list would hide a delivered merge.
    response
        .get("data")
        .and_then(|d| d.get("entries"))
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| {
            ApiErr::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "runner_error",
                "pi did not return the entries of the session",
            )
        })
}

// ---- delivery ----

/// The merge id of a custom message entry or event message, when it is a merge back.
fn merge_id_of_message(message: &Value) -> Option<&str> {
    let custom = message.get("customType").and_then(Value::as_str)?;
    if custom != MERGE_BACK_CUSTOM_TYPE {
        return None;
    }
    message
        .get("details")
        .and_then(|d| d.get("merge_id"))
        .and_then(Value::as_str)
}

/// The merge id of a `message_end` event that holds a merge back message.
pub(crate) fn delivered_merge_id(event: &Value) -> Option<String> {
    if event.get("type").and_then(Value::as_str) != Some("message_end") {
        return None;
    }
    merge_id_of_message(event.get("message")?).map(str::to_owned)
}

/// True when the entries have the custom message of this merge.
fn transcript_has(entries: &[Value], merge_id: &str) -> bool {
    entries.iter().any(|entry| {
        entry.get("type").and_then(Value::as_str) == Some("custom_message")
            && merge_id_of_message(entry) == Some(merge_id)
    })
}

/// The event stream showed a merge back message of `session_id`. Mark the merge delivered.
pub(crate) async fn mark_delivered(st: &AppState, session_id: &str, merge_id: &str) {
    match st.db.mark_merge_delivered(merge_id, session_id).await {
        Ok(Some(_)) => {
            if let Ok(Some(parent)) = st.db.get_session(session_id).await {
                st.publish_session_updated(&parent).await;
            }
        }
        Ok(None) => {}
        Err(err) => tracing::error!(%err, merge = merge_id, "cannot mark a merge as delivered"),
    }
}

/// A client read the entries of a session. When the session has a pending merge and the entries
/// have its message, the merge is delivered (the event was lost, for example in a restart).
pub(crate) async fn reconcile(st: &AppState, row: &db::Session, entries: &[Value]) {
    if row.is_child() {
        return;
    }
    let Ok(Some(pending)) = st.db.pending_merge(&row.id).await else {
        return;
    };
    if transcript_has(entries, &pending.id) {
        mark_delivered(st, &row.id, &pending.id).await;
    }
}

/// Prepare a prompt of a top-level session. The caller holds the lock of the session. Returns the
/// context that goes with the prompt, or `None` when no merge is pending (or the transcript
/// shows that it is delivered already).
///
/// - A pending merge allows only a normal prompt on an idle session (409 otherwise).
/// - Before the send, the parent transcript is searched for the merge id. If the transcript
///   cannot be read, the call fails: a possible duplicate must not go out.
pub(crate) async fn prepare_delivery(
    st: &AppState,
    row: &db::Session,
    behavior: p::PromptBehavior,
) -> ApiResult<Option<MergeBackContext>> {
    if row.is_child() {
        return Ok(None);
    }
    let Some(pending) = st.db.pending_merge(&row.id).await? else {
        return Ok(None);
    };
    if behavior != p::PromptBehavior::Prompt {
        return Err(ApiErr::conflict(SEND_NORMAL));
    }
    if !is_idle(row.status) {
        return Err(ApiErr::conflict(WAIT_IDLE));
    }
    let started = ensure_started(st, row).await?;
    let entries = read_entries(st, &started).await?;
    if transcript_has(&entries, &pending.id) {
        mark_delivered(st, &row.id, &pending.id).await;
        return Ok(None);
    }
    Ok(Some(MergeBackContext {
        merge_id: pending.id,
        side_chat_id: mapping::id(&pending.side_chat_id)?,
        text: pending.text,
    }))
}

/// A session is archived. Its pending merges go away (as the parent or as the side chat), and
/// the clients of the parents get an update.
pub(crate) async fn cancel_on_archive(st: &AppState, row: &db::Session) {
    match st.db.cancel_pending_merges_of(&row.id).await {
        Ok(parents) => {
            for parent in parents {
                if let Ok(Some(parent)) = st.db.get_session(&parent).await {
                    st.publish_session_updated(&parent).await;
                }
            }
        }
        Err(err) => tracing::error!(%err, session = %row.id, "cannot cancel the pending merges"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, text: &str) -> Value {
        json!({"type": "message", "id": "x", "message": {"role": role, "content": [{"type": "text", "text": text}]}})
    }

    #[test]
    fn items_have_user_assistant_and_one_line_for_each_tool_call() {
        let entries = vec![
            msg("user", "hello"),
            json!({"type": "message", "message": {"role": "assistant", "content": [
                {"type": "text", "text": "I look."},
                {"type": "toolCall", "name": "bash", "arguments": {"command": "ls\n  -la"}}
            ]}}),
            json!({"type": "message", "message": {"role": "toolResult", "content": "files"}}),
            json!({"type": "custom_message", "customType": "perry-side-chat-context"}),
        ];
        let items = items_of(&entries);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], "User: hello");
        assert!(items[1].starts_with("Assistant: I look.\nTool call: bash "));
        assert!(items[1].contains("ls\\n  -la") || items[1].contains("-la"));
        assert_eq!(items[1].lines().count(), 2);
    }

    #[test]
    fn the_text_keeps_the_newest_items_under_the_cap() {
        let items: Vec<String> = (0..10)
            .map(|i| format!("User: {i}{}", "x".repeat(90)))
            .collect();
        let text = build_text("Side chat 1", &items, 400).unwrap();
        assert!(text.chars().count() <= 400, "{}", text.chars().count());
        assert!(text.starts_with("Context from side chat \"Side chat 1\":"));
        assert!(text.contains("Earlier items cut."));
        assert!(text.contains("User: 9"));
        assert!(!text.contains("User: 0"));
    }

    #[test]
    fn an_item_that_is_too_long_keeps_its_end_and_the_first_dropped_item_has_a_note() {
        let long = format!("Assistant: {}RESULT", "x".repeat(500));
        let text = build_text("T", &[long], 200).unwrap();
        assert!(text.chars().count() <= 200);
        assert!(text.ends_with("RESULT"), "{text}");
        assert!(text.contains("..."));
        // The newest item fits, the only older item does not: the note is there.
        let items = vec![
            "User: ".to_owned() + &"o".repeat(300),
            "Assistant: new".to_owned(),
        ];
        let text = build_text("T", &items, 120).unwrap();
        assert!(text.contains("Earlier items cut."), "{text}");
        assert!(text.contains("Assistant: new"));
        assert!(!text.contains("oooo"));
    }

    #[test]
    fn a_text_under_the_cap_has_every_item_and_no_note() {
        let items = vec!["User: a".to_owned(), "Assistant: b".to_owned()];
        let text = build_text("T", &items, 1000).unwrap();
        assert!(!text.contains("cut"));
        assert!(text.ends_with("User: a\n\nAssistant: b"));
        assert_eq!(build_text("T", &[], 1000), None);
    }

    #[test]
    fn the_cap_counts_characters_not_bytes() {
        let items = vec![format!("User: {}", "é".repeat(500))];
        let text = build_text("T", &items, 200).unwrap();
        assert!(text.chars().count() <= 200, "{text}");
        assert!(text.chars().count() > 190);
    }

    #[test]
    fn a_fork_point_that_is_not_in_the_entries_is_an_error() {
        let entries = vec![json!({"id": "a"}), json!({"id": "b"}), json!({"id": "c"})];
        assert_eq!(after_fork_point(&entries, Some("b")).unwrap().len(), 1);
        assert_eq!(after_fork_point(&entries, None).unwrap().len(), 3);
        assert!(after_fork_point(&entries, Some("zz")).is_err());
    }

    #[test]
    fn the_delivered_mark_needs_the_custom_type_and_a_merge_id() {
        let ok = json!({"type": "message_end", "message": {"role": "custom",
            "customType": "perry-merge-back", "details": {"merge_id": "m1"}}});
        assert_eq!(delivered_merge_id(&ok).as_deref(), Some("m1"));
        let other = json!({"type": "message_end", "message": {"customType": "x",
            "details": {"merge_id": "m1"}}});
        assert_eq!(delivered_merge_id(&other), None);
        let start = json!({"type": "message_start", "message": ok["message"]});
        assert_eq!(delivered_merge_id(&start), None);
        let entries = vec![
            json!({"type": "custom_message", "customType": "perry-merge-back",
            "details": {"merge_id": "m1"}}),
        ];
        assert!(transcript_has(&entries, "m1"));
        assert!(!transcript_has(&entries, "m2"));
    }
}
