//! Thread links and the readable set (WI-072, design-v5 section 7).
//!
//! # Links
//!
//! A prompt can carry `links: [session_id]`. The server checks each target (it exists, the user
//! can view it, it is in the same workspace or in a linked workspace that is not archived,
//! WI-147; an archived target is fine). Before it sends the
//! prompt, it stores the links with a new delivery id (table `session_links`) under the lock of
//! the session. The prompt command carries the delivery id and the thread infos (key
//! `perry_thread_links`). The runner keeps them until the prompt ends and the Perry extension
//! returns them as the custom message `perry-thread-links` with `details.delivery_id`.
//!
//! - The links are delivered when the message shows in the event stream (the mark by delivery id
//!   and session id), or when a client reads entries that have it (a lost event).
//! - A copy of the message in the transcript of a fork has a delivery id that the fork has no
//!   row for, so it marks nothing.
//! - When pi refuses the prompt, the links of the delivery go away. When the answer is lost, they
//!   stay (the prompt may have run); the message in the transcript marks them later.
//!
//! # The readable set
//!
//! The runner asks the server at each call of `read_thread` (`RunnerRequest::ReadableThreads`).
//! The server computes the set from the database at that time: the parent chain, the children,
//! the linked threads and the parents of linked side chats, all in the workspace of the session.
//! The linked targets in other workspaces are not in this list. The read of such a target goes
//! through `linked_read` (WI-146), which checks the workspace link, the archive states and the
//! `View` right at each read. Since WI-151 the set no longer limits a read or a search: any
//! session of the own workspace can be read by its id, and the server checks the `View` right
//! of the user of the last prompt (`linked_read`). The set is now the list of related threads
//! (list mode, and the live read of a related thread by the runner).

use std::collections::HashSet;

use axum::http::StatusCode;
use perry_protocol::runner::{THREAD_LINKS_CUSTOM_TYPE, ThreadInfo, ThreadLinksContext};
use perry_protocol::{self as p, SessionId};
use serde_json::Value;

use super::error::{ApiErr, ApiResult};
use super::mapping;
use super::state::AppState;
use crate::db::{self, Action, SessionTrigger};

/// The most links on one prompt.
pub const MAX_LINKS: usize = 20;

/// Check the links of a prompt. `workspace_id` is the workspace of the session. `own_id` is the
/// session itself (`None` for a session that does not exist yet). Returns the target rows, with
/// no duplicates, in the order of the request.
pub(crate) async fn check_links(
    st: &AppState,
    user: &crate::identity::AuthenticatedUser,
    workspace_id: &str,
    own_id: Option<&str>,
    source_private: bool,
    ids: &[SessionId],
    behavior: p::PromptBehavior,
) -> ApiResult<Vec<db::Session>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if behavior != p::PromptBehavior::Prompt {
        return Err(ApiErr::bad_request(
            "links work only with a normal prompt, not with steer or follow-up",
        ));
    }
    if ids.len() > MAX_LINKS {
        return Err(ApiErr::bad_request(format!(
            "a prompt can have at most {MAX_LINKS} links"
        )));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        let id = id.to_string();
        if !seen.insert(id.clone()) {
            continue;
        }
        if own_id == Some(id.as_str()) {
            return Err(ApiErr::bad_request("a thread cannot link itself"));
        }
        // The user must be able to view the target (the check also finds a missing thread).
        // A private target is "not found" for everybody but its owner (`session_access`).
        let (target, target_ws) = st.session_access(user, &id, Action::View, false).await?;
        // The owner of a private target can link it only from a private session. Other users
        // prompt a shared session, so they would get the content of the private thread.
        if target.private && !source_private {
            return Err(ApiErr::new(
                StatusCode::BAD_REQUEST,
                "private_link",
                "a shared session cannot link a private session",
            ));
        }
        if target.workspace_id != workspace_id {
            // A target in another workspace needs a link between the two workspaces, and
            // neither workspace may be archived (design-v9 section 10.1).
            check_workspace_link(st, workspace_id, &target_ws).await?;
        }
        out.push(target);
    }
    Ok(out)
}

fn not_linked(message: &str) -> ApiErr {
    ApiErr::new(StatusCode::BAD_REQUEST, "not_linked", message)
}

/// A link to a thread in `target_ws`, which is not the workspace of the session
/// (`workspace_id`). The two workspaces must be joined by a workspace link and must not be
/// archived. The error is `400 not_linked`.
async fn check_workspace_link(
    st: &AppState,
    workspace_id: &str,
    target_ws: &db::Workspace,
) -> ApiResult<()> {
    let own = st
        .db
        .get_workspace(workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    if own.archived_at.is_some() || target_ws.archived_at.is_some() {
        return Err(not_linked(
            "a link must point to a thread of this workspace or of a linked workspace that is not archived",
        ));
    }
    if st
        .db
        .find_workspace_link(&own.id, &target_ws.id)
        .await?
        .is_none()
    {
        return Err(not_linked(
            "a link must point to a thread of this workspace or of a linked workspace",
        ));
    }
    Ok(())
}

/// The workspace fields of a thread for the model and the views: set only for a thread in a
/// workspace other than `workspace_id` (design-v9 section 10.2).
async fn workspace_of(
    st: &AppState,
    workspace_id: &str,
    row: &db::Session,
) -> ApiResult<(Option<p::WorkspaceId>, Option<String>)> {
    if row.workspace_id == workspace_id {
        return Ok((None, None));
    }
    let name = st
        .db
        .get_workspace(&row.workspace_id)
        .await?
        .map(|w| w.name);
    Ok((Some(mapping::id(&row.workspace_id)?), name))
}

/// The kind of a thread for the model and the views.
fn kind_of(row: &db::Session) -> &'static str {
    match row.trigger {
        _ if !row.is_child() => "main",
        SessionTrigger::SideChat => "side_chat",
        _ => "delegate",
    }
}

pub(crate) fn info(row: &db::Session, relation: &str) -> ThreadInfo {
    ThreadInfo {
        id: mapping::id(&row.id).expect("session ids are valid"),
        title: row.title.clone(),
        kind: kind_of(row).to_owned(),
        status: row.status.as_str().to_owned(),
        archived: row.archived_at.is_some(),
        relation: relation.to_owned(),
        session_file: row.pi_session_file.clone(),
        workspace_id: None,
        workspace_name: None,
    }
}

/// The links of one prompt that the server stored before the send.
pub(crate) struct LinkDelivery {
    /// What goes to the runner with the prompt.
    pub context: ThreadLinksContext,
    /// The rows that existed before for the same targets. A refused prompt puts them back.
    previous: Vec<db::SessionLinkRow>,
}

/// Store the links of a prompt under a new delivery id. Returns the delivery, or `None` for no
/// links. The caller holds the lock of the session.
pub(crate) async fn begin_delivery(
    st: &AppState,
    user_id: &str,
    session: &db::Session,
    targets: &[db::Session],
) -> ApiResult<Option<LinkDelivery>> {
    let session_id = session.id.as_str();
    if targets.is_empty() {
        return Ok(None);
    }
    let delivery_id = db::new_id();
    // Read the workspace names before the rows change, so a failed read leaves nothing behind.
    let mut links = Vec::with_capacity(targets.len());
    for t in targets {
        let (workspace_id, workspace_name) = workspace_of(st, &session.workspace_id, t).await?;
        links.push(ThreadInfo {
            session_file: None,
            relation: String::new(),
            workspace_id,
            workspace_name,
            ..info(t, "")
        });
    }
    let ids: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
    let previous = st
        .db
        .put_links(session_id, &ids, user_id, &delivery_id)
        .await?;
    Ok(Some(LinkDelivery {
        context: ThreadLinksContext { delivery_id, links },
        previous,
    }))
}

/// The prompt that carried a delivery did not reach pi (a refusal, or a start that failed). The
/// links of the delivery go away, and a link that existed before comes back as it was.
pub(crate) async fn abandon_delivery(st: &AppState, session_id: &str, delivery: &LinkDelivery) {
    let delivery_id = &delivery.context.delivery_id;
    match st
        .db
        .drop_links_of_delivery(session_id, delivery_id, &delivery.previous)
        .await
    {
        Ok(0) => {}
        Ok(_) => publish(st, session_id).await,
        Err(err) => tracing::error!(%err, session = session_id, "cannot drop refused links"),
    }
}

/// The prompt that pi accepted. Remember it on the rows of the delivery.
pub(crate) async fn record_prompt(st: &AppState, delivery_id: &str, prompt_id: &str) {
    if let Err(err) = st.db.set_links_prompt(delivery_id, prompt_id).await {
        tracing::warn!(%err, "cannot record the prompt of a link delivery");
    }
}

async fn publish(st: &AppState, session_id: &str) {
    if let Ok(Some(row)) = st.db.get_session(session_id).await {
        st.publish_session_updated(&row).await;
    }
}

/// The `links` field of the view of a session.
pub(crate) async fn links_view(
    st: &AppState,
    session: &db::Session,
) -> ApiResult<Vec<p::SessionLink>> {
    let mut out = Vec::new();
    for link in st.db.list_links(&session.id).await? {
        let Some(target) = st.db.get_session(&link.target_session_id).await? else {
            continue;
        };
        // A session that became shared keeps its old links. It must not show a private target.
        if !target.open_to_session(session) {
            continue;
        }
        let (workspace_id, workspace_name) =
            workspace_of(st, &session.workspace_id, &target).await?;
        out.push(p::SessionLink {
            id: mapping::id(&target.id)?,
            title: target.title.clone(),
            kind: mapping::trigger(target.trigger),
            archived: target.archived_at.is_some(),
            workspace_id,
            workspace_name,
        });
    }
    Ok(out)
}

// ---- delivery marks ----

fn delivery_id_of_message(message: &Value) -> Option<&str> {
    if message.get("customType").and_then(Value::as_str)? != THREAD_LINKS_CUSTOM_TYPE {
        return None;
    }
    message
        .get("details")
        .and_then(|d| d.get("delivery_id"))
        .and_then(Value::as_str)
}

/// The delivery id of a `message_end` event that holds a thread links message.
pub(crate) fn delivered_links_id(event: &Value) -> Option<String> {
    if event.get("type").and_then(Value::as_str) != Some("message_end") {
        return None;
    }
    delivery_id_of_message(event.get("message")?).map(str::to_owned)
}

/// The event stream of `session_id` showed the message of a delivery. Mark the links delivered.
pub(crate) async fn mark_delivered(st: &AppState, session_id: &str, delivery_id: &str) {
    match st.db.mark_links_delivered(session_id, delivery_id).await {
        Ok(true) => publish(st, session_id).await,
        Ok(false) => {}
        Err(err) => tracing::error!(%err, session = session_id, "cannot mark links as delivered"),
    }
}

/// A client read the entries of a session. Links whose message the entries have are delivered
/// (the event was lost, for example in a restart). Only the rows of this session count.
pub(crate) async fn reconcile(st: &AppState, row: &db::Session, entries: &[Value]) {
    let Ok(open) = st.db.undelivered_links(&row.id).await else {
        return;
    };
    if open.is_empty() {
        return;
    }
    let found: HashSet<&str> = entries
        .iter()
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("custom_message"))
        .filter_map(delivery_id_of_message)
        .collect();
    let mut done = HashSet::new();
    for link in open {
        if found.contains(link.delivery_id.as_str()) && done.insert(link.delivery_id.clone()) {
            mark_delivered(st, &row.id, &link.delivery_id).await;
        }
    }
}

// ---- the readable set ----

/// The threads that a session can read. The answer is never cached: each call reads the
/// database. A thread of another workspace is never in it.
pub(crate) async fn readable_threads(
    st: &AppState,
    session: &db::Session,
) -> ApiResult<Vec<ThreadInfo>> {
    let mut seen: HashSet<String> = HashSet::from([session.id.clone()]);
    let mut out: Vec<ThreadInfo> = Vec::new();
    let mut add = |out: &mut Vec<ThreadInfo>, row: &db::Session, relation: &str| {
        if row.workspace_id == session.workspace_id
            && row.open_to_session(session)
            && seen.insert(row.id.clone())
        {
            out.push(info(row, relation));
        }
    };
    // The parent chain. A chain is short; the limit stops a loop in bad data.
    let mut next = session.parent_session_id.clone();
    for depth in 0..8 {
        let Some(id) = next.take() else { break };
        let Some(parent) = st.db.get_session(&id).await? else {
            break;
        };
        add(
            &mut out,
            &parent,
            if depth == 0 { "parent" } else { "ancestor" },
        );
        next = parent.parent_session_id.clone();
    }
    for child in st.db.all_children(&session.id).await? {
        add(&mut out, &child, "child");
    }
    let mut linked = Vec::new();
    for link in st.db.list_links(&session.id).await? {
        if let Some(target) = st.db.get_session(&link.target_session_id).await? {
            add(&mut out, &target, "linked");
            linked.push(target);
        }
    }
    for target in linked {
        if let Some(parent_id) = &target.parent_session_id
            && target.trigger == SessionTrigger::SideChat
            && let Some(parent) = st.db.get_session(parent_id).await?
        {
            add(&mut out, &parent, "linked_parent");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_mark_needs_the_custom_type_and_a_delivery_id() {
        let ok = json!({"type": "message_end", "message": {"role": "custom",
            "customType": "perry-thread-links", "details": {"delivery_id": "d1"}}});
        assert_eq!(delivered_links_id(&ok).as_deref(), Some("d1"));
        let other = json!({"type": "message_end", "message": {"customType": "x",
            "details": {"delivery_id": "d1"}}});
        assert_eq!(delivered_links_id(&other), None);
        let start = json!({"type": "message_start", "message": ok["message"]});
        assert_eq!(delivered_links_id(&start), None);
    }
}
