//! File attachments (WI-071, design-v5 section 8).
//!
//! `POST /workspaces/{ws}/attachments?name=&mime=` takes the raw bytes of a file. The server
//! sends the bytes to the runner in chunks. The runner stores them in
//! `<ws_root>/.perry/attachments/<id>/<name>`, outside all worktrees, where pi can read them.
//! A prompt or a create request then names the ids (`attachments`), and the server adds a
//! block to the text that pi gets ([`block`]).

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use base64::Engine;
use perry_protocol::WorkspaceId;
use perry_protocol::rest::{ATTACHED_FILES_HEADING, AttachmentInfo, UploadAttachmentQuery};
use perry_protocol::runner::AttachmentOp;

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Path, Query};
use super::state::AppState;
use crate::db::{self, Action, NewAttachment};

/// The most files in one prompt.
pub const MAX_PER_PROMPT: usize = 10;

/// The bytes that one runner message carries (4 MiB, about 5.6 MB as base64).
const CHUNK: usize = 4 * 1024 * 1024;

/// The longest file name in bytes (the runner checks the same limit).
const MAX_NAME: usize = 200;

/// Clean a file name from a client: keep the last part of a path, remove control characters.
fn clean_name(raw: &str) -> ApiResult<String> {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = last.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim().to_owned();
    if name.is_empty() || name == "." || name == ".." {
        return Err(ApiErr::bad_request("name is not a valid file name"));
    }
    // A leading dot would hide the file, and the runner keeps `.upload` for itself.
    let name = name.trim_start_matches('.').to_owned();
    if name.is_empty() {
        return Err(ApiErr::bad_request("name is not a valid file name"));
    }
    if name.len() > MAX_NAME {
        return Err(ApiErr::bad_request("name is too long (200 bytes at most)"));
    }
    Ok(name)
}

/// Check a media type: `type/subtype` with token characters. Parameters (`; charset=...`) are
/// removed.
fn clean_mime(raw: Option<&str>) -> ApiResult<String> {
    let Some(raw) = raw.map(str::trim).filter(|m| !m.is_empty()) else {
        return Ok("application/octet-stream".to_owned());
    };
    let essence = raw.split(';').next().unwrap_or_default().trim();
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    match essence.split_once('/') {
        Some((a, b)) if essence.len() <= 127 && token(a) && token(b) => {
            Ok(essence.to_ascii_lowercase())
        }
        _ => Err(ApiErr::bad_request("mime is not a valid media type")),
    }
}

/// `POST /workspaces/{ws}/attachments`
pub async fn upload(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Query(q): Query<UploadAttachmentQuery>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<AttachmentInfo>)> {
    let ws_id = ws.to_string();
    st.authorize_write(&user, &ws_id, Action::UseSessions)
        .await?;
    let name = clean_name(&q.name)?;
    let mime = clean_mime(q.mime.as_deref())?;
    if body.len() as u64 > st.max_attachment_bytes {
        return Err(ApiErr::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            format!("the file is larger than {} bytes", st.max_attachment_bytes),
        ));
    }
    let id = db::new_id();
    let remove = || async {
        if let Err(e) = st
            .runner
            .attachment(
                ws,
                AttachmentOp::Remove {
                    attachment_id: id.clone(),
                },
            )
            .await
        {
            tracing::warn!(%e, "cannot remove an upload that failed");
        }
    };
    let engine = base64::engine::general_purpose::STANDARD;
    let mut offset = 0usize;
    loop {
        let end = (offset + CHUNK).min(body.len());
        let result = st
            .runner
            .attachment(
                ws,
                AttachmentOp::Put {
                    attachment_id: id.clone(),
                    name: name.clone(),
                    offset: offset as u64,
                    data: engine.encode(&body[offset..end]),
                    last: end == body.len(),
                },
            )
            .await;
        if let Err(err) = result {
            remove().await;
            return Err(err.into());
        }
        if end == body.len() {
            break;
        }
        offset = end;
    }
    let path = format!("{}/.perry/attachments/{id}/{name}", st.ws_root);
    let row = st
        .db
        .create_attachment(NewAttachment {
            id: id.clone(),
            workspace_id: ws_id,
            name,
            size: body.len() as i64,
            mime,
            path,
            created_by: user.user_id.clone(),
        })
        .await;
    match row {
        Ok(row) => Ok((StatusCode::CREATED, Json(info(&row)))),
        Err(err) => {
            remove().await;
            Err(err.into())
        }
    }
}

/// The API form of a stored file.
pub fn info(row: &db::Attachment) -> AttachmentInfo {
    AttachmentInfo {
        id: row.id.clone(),
        name: row.name.clone(),
        size: row.size.max(0) as u64,
        mime: row.mime.clone(),
        path: row.path.clone(),
    }
}

/// Find the files of a request. Each id must be a file of the workspace; else the answer is
/// `404` (the same answer for an unknown id and for an id of another workspace). A repeated id
/// counts once.
pub async fn resolve(
    st: &AppState,
    workspace_id: &str,
    ids: &[String],
) -> ApiResult<Vec<db::Attachment>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if ids.len() > MAX_PER_PROMPT {
        return Err(ApiErr::bad_request(format!(
            "a prompt takes at most {MAX_PER_PROMPT} attachments"
        )));
    }
    let mut unique: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let rows = st.db.get_attachments(workspace_id, &unique).await?;
    if rows.len() != unique.len() {
        return Err(ApiErr::not_found("attachment"));
    }
    Ok(rows)
}

/// The text that pi gets: the text of the user, then the list of the files.
pub fn text_with_files(text: &str, files: &[db::Attachment]) -> String {
    if files.is_empty() {
        return text.to_owned();
    }
    let mut out = String::new();
    if !text.trim().is_empty() {
        out.push_str(text.trim_end());
        out.push_str("\n\n");
    }
    out.push_str(ATTACHED_FILES_HEADING);
    for f in files {
        out.push_str(&format!(
            "\n- {} (name: {}, {} bytes, {})",
            f.path, f.name, f.size, f.mime
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cut_to_one_safe_part() {
        assert_eq!(clean_name("a.txt").unwrap(), "a.txt");
        assert_eq!(clean_name("../../etc/passwd").unwrap(), "passwd");
        assert_eq!(clean_name("C:\\dir\\my file.md").unwrap(), "my file.md");
        assert_eq!(clean_name("a\nb\0.txt").unwrap(), "ab.txt");
        assert_eq!(clean_name(".hidden").unwrap(), "hidden");
        for bad in ["", "..", "/", "  ", "...", &"x".repeat(201)] {
            assert!(clean_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn media_types_are_checked() {
        assert_eq!(clean_mime(None).unwrap(), "application/octet-stream");
        assert_eq!(clean_mime(Some("")).unwrap(), "application/octet-stream");
        assert_eq!(
            clean_mime(Some("Text/Plain; charset=utf-8")).unwrap(),
            "text/plain"
        );
        for bad in ["text", "a/b/c", "te xt/plain", "text/\nplain", "/x", "x/"] {
            assert!(clean_mime(Some(bad)).is_err(), "{bad:?}");
        }
    }
}
