//! Repository for `attachments` and `prompt_attachments` (WI-071).

use super::models::{Attachment, NewAttachment, SessionPrompt};
use super::{Db, PromptKind, Result, now};

impl Db {
    /// Store the metadata of an uploaded file.
    pub async fn create_attachment(&self, new: NewAttachment) -> Result<Attachment> {
        Ok(sqlx::query_as(
            "INSERT INTO attachments (id, workspace_id, name, size, mime, path, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new.id)
        .bind(new.workspace_id)
        .bind(new.name)
        .bind(new.size)
        .bind(new.mime)
        .bind(new.path)
        .bind(new.created_by)
        .bind(now())
        .fetch_one(&self.pool)
        .await?)
    }

    /// Get the files with these ids that belong to the workspace, in the order of `ids`.
    /// An id that does not exist, or belongs to another workspace, is not in the answer.
    pub async fn get_attachments(
        &self,
        workspace_id: &str,
        ids: &[String],
    ) -> Result<Vec<Attachment>> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let row: Option<Attachment> =
                sqlx::query_as("SELECT * FROM attachments WHERE id = ? AND workspace_id = ?")
                    .bind(id)
                    .bind(workspace_id)
                    .fetch_optional(&self.pool)
                    .await?;
            out.extend(row);
        }
        Ok(out)
    }

    /// The files of the prompts of a session, with the id of the prompt, in order.
    pub async fn list_session_prompt_attachments(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, Attachment)>> {
        use sqlx::Row;
        let rows = sqlx::query(
            "SELECT pa.prompt_id AS prompt_id, a.* FROM prompt_attachments pa
             JOIN attachments a ON a.id = pa.attachment_id
             JOIN session_prompts p ON p.id = pa.prompt_id
             WHERE p.session_id = ? ORDER BY pa.prompt_id, pa.position",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                let a = <Attachment as sqlx::FromRow<sqlx::sqlite::SqliteRow>>::from_row(r)?;
                Ok((r.try_get("prompt_id")?, a))
            })
            .collect::<std::result::Result<_, sqlx::Error>>()
            .map_err(Into::into)
    }

    /// [`Db::add_session_prompt`] with the files of the prompt, in order.
    pub async fn add_session_prompt_with_attachments(
        &self,
        session_id: &str,
        user_id: &str,
        kind: PromptKind,
        text: &str,
        attachment_ids: &[String],
    ) -> Result<SessionPrompt> {
        let prompt = self
            .add_session_prompt(session_id, user_id, kind, text)
            .await?;
        for (position, id) in attachment_ids.iter().enumerate() {
            sqlx::query(
                "INSERT OR IGNORE INTO prompt_attachments (prompt_id, attachment_id, position)
                 VALUES (?, ?, ?)",
            )
            .bind(&prompt.id)
            .bind(id)
            .bind(position as i64)
            .execute(&self.pool)
            .await?;
        }
        Ok(prompt)
    }
}
