//! `GET /sessions/{s}/prompts`: the prompts of a session with the name of each sender.
//!
//! The transcript of pi has no sender. The UI matches these items to the user messages of the
//! transcript by order and text.

use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use perry_protocol::SessionId;
use perry_protocol::rest::{AttachmentInfo, List, SessionPromptItem};

use super::error::ApiResult;
use super::extract::{Auth, Path};
use super::mapping;
use super::state::AppState;
use crate::db::Action;

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<List<SessionPromptItem>>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    let prompts = st.db.list_session_prompts(&row.id).await?;
    let mut files: HashMap<String, Vec<AttachmentInfo>> = HashMap::new();
    for (prompt_id, file) in st.db.list_session_prompt_attachments(&row.id).await? {
        files
            .entry(prompt_id)
            .or_default()
            .push(super::attachments::info(&file));
    }
    let mut names: HashMap<String, Option<String>> = HashMap::new();
    let mut items = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        if !names.contains_key(&prompt.user_id) {
            let name = st
                .db
                .get_user(&prompt.user_id)
                .await?
                .and_then(|u| u.display_name.filter(|n| !n.trim().is_empty()).or(u.email));
            names.insert(prompt.user_id.clone(), name);
        }
        items.push(SessionPromptItem {
            user_id: mapping::id(&prompt.user_id)?,
            display_name: names[&prompt.user_id].clone(),
            kind: mapping::prompt_kind(prompt.kind),
            sent_at: prompt.sent_at,
            text: prompt.text,
            attachments: files.remove(&prompt.id).unwrap_or_default(),
        });
    }
    Ok(Json(List { items }))
}
