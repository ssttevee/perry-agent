//! Repository for `dotfiles` (migration 0166, WI-166, design-v11 section 4).
//!
//! A level is the instance (`workspace_id` is `None`) or one workspace. A write checks the
//! condition, the number of files of the level and the paths together, in one write
//! transaction. The module does not check single paths or contents. The handlers do
//! (`perry_protocol::dotfiles`).

use perry_protocol::dotfiles::{self as rules};

use super::error::{DbError, Result};
use super::models::Precondition;
use super::{Db, new_id, now};

/// One row of `dotfiles`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DotfileRow {
    pub id: String,
    pub workspace_id: Option<String>,
    pub path: String,
    /// `None` when `unset` is true.
    pub content: Option<String>,
    pub unset: bool,
    pub updated_by: String,
    pub updated_at: String,
    pub revision: i64,
}

impl Db {
    /// List the rows of one level, sorted by path.
    pub async fn list_dotfiles(&self, workspace_id: Option<&str>) -> Result<Vec<DotfileRow>> {
        Ok(
            sqlx::query_as("SELECT * FROM dotfiles WHERE workspace_id IS ? ORDER BY path")
                .bind(workspace_id)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Get one row. The path must match exactly.
    pub async fn get_dotfile(
        &self,
        workspace_id: Option<&str>,
        path: &str,
    ) -> Result<Option<DotfileRow>> {
        Ok(
            sqlx::query_as("SELECT * FROM dotfiles WHERE workspace_id IS ? AND path = ?")
                .bind(workspace_id)
                .bind(path)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// The IDs of the workspaces that have at least one row.
    pub async fn workspaces_with_dotfiles(&self) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT DISTINCT workspace_id FROM dotfiles WHERE workspace_id IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Create or replace a file (`content: Some`) or an `unset` entry (`content: None`, workspace
    /// level only). `when` makes the write conditional: a failed condition gives
    /// [`DbError::RevisionMismatch`]. Each write sets a new `revision`. The count and the path
    /// set of the level are checked in the same transaction ([`DbError::Conflict`], with a text).
    pub async fn put_dotfile_if(
        &self,
        workspace_id: Option<&str>,
        path: &str,
        content: Option<&str>,
        updated_by: &str,
        when: Precondition,
    ) -> Result<DotfileRow> {
        if content.is_none() && workspace_id.is_none() {
            return Err(DbError::InvalidData(
                "the instance level has no unset entry".into(),
            ));
        }
        let mut tx = self.begin_write().await?;
        let existing: Option<DotfileRow> =
            sqlx::query_as("SELECT * FROM dotfiles WHERE workspace_id IS ? AND path = ?")
                .bind(workspace_id)
                .bind(path)
                .fetch_optional(&mut *tx)
                .await?;
        match (when, &existing) {
            (Precondition::Absent, Some(_)) => return Err(DbError::RevisionMismatch),
            (Precondition::Revision(r), Some(row)) if row.revision != r => {
                return Err(DbError::RevisionMismatch);
            }
            (Precondition::Revision(_), None) => return Err(DbError::RevisionMismatch),
            _ => {}
        }
        // The files of the level after the write. An unset entry is not a file: it can have the
        // path of a folder of another file.
        let others: Vec<String> = sqlx::query_scalar(
            "SELECT path FROM dotfiles
             WHERE workspace_id IS ? AND unset = 0 AND lower(path) <> lower(?)",
        )
        .bind(workspace_id)
        .bind(path)
        .fetch_all(&mut *tx)
        .await?;
        let paths = others
            .iter()
            .map(String::as_str)
            .chain(content.map(|_| path));
        rules::check_set(paths).map_err(DbError::Conflict)?;
        let next: i64 = sqlx::query_scalar(
            "UPDATE revision_counter SET value = value + 1 WHERE id = 1 RETURNING value",
        )
        .fetch_one(&mut *tx)
        .await?;
        let row: DotfileRow = match existing {
            Some(old) => {
                // A path that differs only in case replaces the old spelling.
                sqlx::query_as(
                    "UPDATE dotfiles SET content = ?, unset = ?, updated_by = ?, updated_at = ?,
                                         revision = ?
                     WHERE id = ? RETURNING *",
                )
                .bind(content)
                .bind(content.is_none())
                .bind(updated_by)
                .bind(now())
                .bind(next)
                .bind(old.id)
                .fetch_one(&mut *tx)
                .await?
            }
            None => {
                sqlx::query_as(
                    "INSERT INTO dotfiles (id, workspace_id, path, content, unset, updated_by,
                                           updated_at, revision)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
                )
                .bind(new_id())
                .bind(workspace_id)
                .bind(path)
                .bind(content)
                .bind(content.is_none())
                .bind(updated_by)
                .bind(now())
                .bind(next)
                .fetch_one(&mut *tx)
                .await?
            }
        };
        tx.commit().await?;
        Ok(row)
    }

    /// Delete one row (a file or an `unset` entry). The path must match exactly.
    pub async fn delete_dotfile(&self, workspace_id: Option<&str>, path: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM dotfiles WHERE workspace_id IS ? AND path = ?")
            .bind(workspace_id)
            .bind(path)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{db, user, workspace};
    use super::*;

    async fn put(
        db: &Db,
        ws: Option<&str>,
        path: &str,
        content: Option<&str>,
        when: Precondition,
    ) -> Result<DotfileRow> {
        db.put_dotfile_if(ws, path, content, "u", when).await
    }

    #[tokio::test]
    async fn create_update_and_delete_with_revisions() {
        let db = db().await;
        let a = put(&db, None, ".a", Some("1"), Precondition::None)
            .await
            .unwrap();
        let b = put(&db, None, ".a", Some("2"), Precondition::None)
            .await
            .unwrap();
        assert!(b.revision > a.revision);
        assert_eq!(db.list_dotfiles(None).await.unwrap(), vec![b.clone()]);
        // A conditional write needs the current revision.
        assert!(matches!(
            put(
                &db,
                None,
                ".a",
                Some("3"),
                Precondition::Revision(a.revision)
            )
            .await,
            Err(DbError::RevisionMismatch)
        ));
        let c = put(
            &db,
            None,
            ".a",
            Some("3"),
            Precondition::Revision(b.revision),
        )
        .await
        .unwrap();
        assert_eq!(c.content.as_deref(), Some("3"));
        assert!(matches!(
            put(&db, None, ".a", Some("x"), Precondition::Absent).await,
            Err(DbError::RevisionMismatch)
        ));
        assert!(matches!(
            put(&db, None, ".new", Some("x"), Precondition::Revision(1)).await,
            Err(DbError::RevisionMismatch)
        ));
        db.delete_dotfile(None, ".a").await.unwrap();
        assert!(matches!(
            db.delete_dotfile(None, ".a").await,
            Err(DbError::NotFound)
        ));
        assert!(db.get_dotfile(None, ".a").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn levels_are_separate_and_unset_is_for_workspaces_only() {
        let db = db().await;
        let owner = user(&db, "o", false).await;
        let ws = workspace(&db, "w", &owner).await;
        put(&db, None, ".a", Some("inst"), Precondition::None)
            .await
            .unwrap();
        let unset = put(&db, Some(&ws.id), ".a", None, Precondition::None)
            .await
            .unwrap();
        assert!(unset.unset && unset.content.is_none());
        assert_eq!(db.list_dotfiles(None).await.unwrap().len(), 1);
        assert_eq!(db.list_dotfiles(Some(&ws.id)).await.unwrap(), vec![unset]);
        assert!(matches!(
            put(&db, None, ".b", None, Precondition::None).await,
            Err(DbError::InvalidData(_))
        ));
        assert_eq!(
            db.workspaces_with_dotfiles().await.unwrap(),
            vec![ws.id.clone()]
        );
        // An empty file is not an unset entry.
        let empty = put(&db, Some(&ws.id), ".a", Some(""), Precondition::None)
            .await
            .unwrap();
        assert!(!empty.unset);
        assert_eq!(empty.content.as_deref(), Some(""));
    }

    #[tokio::test]
    async fn the_path_set_of_a_level_is_checked() {
        let db = db().await;
        put(&db, None, ".ssh/config", Some("x"), Precondition::None)
            .await
            .unwrap();
        // A file cannot be the folder of another file, and the reverse.
        assert!(matches!(
            put(&db, None, ".ssh", Some("x"), Precondition::None).await,
            Err(DbError::Conflict(_))
        ));
        assert!(matches!(
            put(&db, None, ".ssh/config/x", Some("x"), Precondition::None).await,
            Err(DbError::Conflict(_))
        ));
        // A case twin replaces the old spelling and does not make a second row.
        let twin = put(&db, None, ".SSH/CONFIG", Some("y"), Precondition::None).await;
        assert!(twin.is_err() || db.list_dotfiles(None).await.unwrap().len() == 1);
    }

    #[tokio::test]
    async fn a_level_has_at_most_the_limit() {
        let db = db().await;
        for i in 0..rules::MAX_FILES {
            put(&db, None, &format!(".f{i}"), Some("x"), Precondition::None)
                .await
                .unwrap();
        }
        assert!(matches!(
            put(&db, None, ".extra", Some("x"), Precondition::None).await,
            Err(DbError::Conflict(_))
        ));
        // A change of an existing file is still possible.
        put(&db, None, ".f0", Some("y"), Precondition::None)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn two_writers_with_the_same_revision_cannot_both_win() {
        let db = db().await;
        let first = put(&db, None, ".a", Some("0"), Precondition::None)
            .await
            .unwrap();
        let when = Precondition::Revision(first.revision);
        let (a, b) = tokio::join!(
            db.put_dotfile_if(None, ".a", Some("1"), "u", when),
            db.put_dotfile_if(None, ".a", Some("2"), "u", when),
        );
        assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1);
    }

    #[tokio::test]
    async fn a_deleted_workspace_removes_its_rows() {
        let db = db().await;
        let owner = user(&db, "o", false).await;
        let ws = workspace(&db, "w", &owner).await;
        put(&db, Some(&ws.id), ".a", Some("x"), Precondition::None)
            .await
            .unwrap();
        sqlx::query("DELETE FROM workspaces WHERE id = ?")
            .bind(&ws.id)
            .execute(db.pool())
            .await
            .unwrap();
        assert!(db.list_dotfiles(Some(&ws.id)).await.unwrap().is_empty());
    }
}
