//! Repository for `env_settings` and `env_revisions` (migration 0149, WI-149, design-v9
//! section 11.1).
//!
//! A level is the instance (`workspace_id` is `None`) or one workspace. Each level has its own
//! revision. A replace checks the revision, swaps the rows and raises the revision in one write
//! transaction, so two writers cannot both win. The revision stays when a list becomes empty.
//!
//! The module does not check names or limits. The handlers do (`perry_protocol::env_settings`).

use super::error::{DbError, Result};
use super::{Db, now};

/// One row of `env_settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvRow {
    pub name: String,
    /// `None` when `unset` is true.
    pub value: Option<String>,
    pub unset: bool,
}

/// The rows of one level, sorted by name, and its revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvList {
    pub rows: Vec<EnvRow>,
    pub revision: i64,
}

fn level_key(workspace_id: Option<&str>) -> &str {
    workspace_id.unwrap_or("instance")
}

impl Db {
    /// Read one level.
    pub async fn list_env(&self, workspace_id: Option<&str>) -> Result<EnvList> {
        let mut conn = self.pool.acquire().await?;
        read_level(&mut conn, workspace_id).await
    }

    /// Replace the list of one level when the revision is `expected`. Gives
    /// [`DbError::RevisionMismatch`] otherwise. Returns the new list.
    pub async fn replace_env(
        &self,
        workspace_id: Option<&str>,
        rows: &[EnvRow],
        expected: i64,
        updated_by: &str,
    ) -> Result<EnvList> {
        let mut tx = self.begin_write().await?;
        let current: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM env_revisions WHERE level = ?")
                .bind(level_key(workspace_id))
                .fetch_optional(&mut *tx)
                .await?;
        let current = current.unwrap_or(0);
        if current != expected {
            return Err(DbError::RevisionMismatch);
        }
        sqlx::query("DELETE FROM env_settings WHERE workspace_id IS ?")
            .bind(workspace_id)
            .execute(&mut *tx)
            .await?;
        let now = now();
        for row in rows {
            sqlx::query(
                "INSERT INTO env_settings
                     (workspace_id, name, value, unset, updated_by, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(workspace_id)
            .bind(&row.name)
            .bind(&row.value)
            .bind(i64::from(row.unset))
            .bind(updated_by)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO env_revisions (level, revision) VALUES (?, ?)
             ON CONFLICT (level) DO UPDATE SET revision = excluded.revision",
        )
        .bind(level_key(workspace_id))
        .bind(current + 1)
        .execute(&mut *tx)
        .await?;
        let list = read_level(&mut tx, workspace_id).await?;
        tx.commit().await?;
        Ok(list)
    }
}

/// Read the rows and the revision of one level with one statement, so that they match. The
/// derived table `r` has one row, so an empty level still gives its revision.
async fn read_level(
    conn: &mut sqlx::SqliteConnection,
    workspace_id: Option<&str>,
) -> Result<EnvList> {
    #[derive(sqlx::FromRow)]
    struct Joined {
        revision: i64,
        name: Option<String>,
        value: Option<String>,
        unset: Option<i64>,
    }
    let joined: Vec<Joined> = sqlx::query_as(
        "SELECT r.revision AS revision, s.name AS name, s.value AS value, s.unset AS unset
         FROM (SELECT COALESCE(
                   (SELECT revision FROM env_revisions WHERE level = ?), 0) AS revision) r
         LEFT JOIN env_settings s ON s.workspace_id IS ?
         ORDER BY s.name",
    )
    .bind(level_key(workspace_id))
    .bind(workspace_id)
    .fetch_all(&mut *conn)
    .await?;
    let revision = joined.first().map_or(0, |j| j.revision);
    Ok(EnvList {
        rows: joined
            .into_iter()
            .filter_map(|j| {
                Some(EnvRow {
                    name: j.name?,
                    value: j.value,
                    unset: j.unset.unwrap_or(0) != 0,
                })
            })
            .collect(),
        revision,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{db, user, workspace};
    use super::*;

    fn set(name: &str, value: &str) -> EnvRow {
        EnvRow {
            name: name.into(),
            value: Some(value.into()),
            unset: false,
        }
    }

    #[tokio::test]
    async fn the_instance_level_starts_with_the_default() {
        let db = db().await;
        let list = db.list_env(None).await.unwrap();
        assert_eq!(list.revision, 0);
        assert_eq!(
            list.rows,
            vec![set("XDG_CACHE_HOME", "${PERRY_CACHE_DIR}/xdg")]
        );
    }

    #[tokio::test]
    async fn replace_checks_the_revision_and_keeps_it_for_an_empty_list() {
        let db = db().await;
        let list = db
            .replace_env(None, &[set("B", "2"), set("A", "1")], 0, "u")
            .await
            .unwrap();
        assert_eq!(list.revision, 1);
        assert_eq!(list.rows, vec![set("A", "1"), set("B", "2")]);
        assert!(matches!(
            db.replace_env(None, &[], 0, "u").await,
            Err(DbError::RevisionMismatch)
        ));
        let empty = db.replace_env(None, &[], 1, "u").await.unwrap();
        assert_eq!((empty.rows.len(), empty.revision), (0, 2));
        // The revision does not go back after the list became empty.
        assert_eq!(db.list_env(None).await.unwrap().revision, 2);
        assert!(matches!(
            db.replace_env(None, &[], 0, "u").await,
            Err(DbError::RevisionMismatch)
        ));
    }

    #[tokio::test]
    async fn the_levels_have_their_own_revisions_and_names() {
        let db = db().await;
        let owner = user(&db, "o", false).await;
        let ws = workspace(&db, "w", &owner).await;
        db.replace_env(None, &[set("A", "inst")], 0, "u")
            .await
            .unwrap();
        let own = [
            set("A", "ws"),
            EnvRow {
                name: "B".into(),
                value: None,
                unset: true,
            },
        ];
        let list = db.replace_env(Some(&ws.id), &own, 0, "u").await.unwrap();
        assert_eq!(list.revision, 1);
        assert_eq!(list.rows, own.to_vec());
        assert_eq!(
            db.list_env(None).await.unwrap().rows,
            vec![set("A", "inst")]
        );
    }

    #[tokio::test]
    async fn two_writers_with_the_same_revision_cannot_both_win() {
        let db = db().await;
        let (one, two) = ([set("A", "1")], [set("A", "2")]);
        let (a, b) = tokio::join!(
            db.replace_env(None, &one, 0, "u"),
            db.replace_env(None, &two, 0, "u"),
        );
        assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1);
    }

    #[tokio::test]
    async fn a_duplicate_name_and_a_bad_unset_row_are_refused() {
        let db = db().await;
        let dup = db
            .replace_env(None, &[set("A", "1"), set("A", "2")], 0, "u")
            .await;
        assert!(matches!(dup, Err(DbError::Conflict(_))));
        // The failed write left the list as it was.
        assert_eq!(db.list_env(None).await.unwrap().revision, 0);
        let unset_at_instance = EnvRow {
            name: "A".into(),
            value: None,
            unset: true,
        };
        assert!(matches!(
            db.replace_env(None, &[unset_at_instance], 0, "u").await,
            Err(DbError::Conflict(_))
        ));
    }
}
