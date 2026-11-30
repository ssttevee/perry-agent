//! Repository for `session_panel_tabs`: the shared tab list of the right panel of a session.
//!
//! The list is JSON text here. The API layer reads and writes it as `perry_protocol::PanelTab`.

use super::Db;
use super::error::Result;

/// A stored tab list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPanelTabs {
    /// A JSON array. `[]` when the session has no row.
    pub tabs: String,
    /// 0 when the session has no row.
    pub rev: i64,
}

/// The result of a conditional write of a tab list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelTabsWrite {
    /// The write took place. This is the new revision.
    Saved(i64),
    /// Another revision was stored. This is the stored list.
    Conflict(StoredPanelTabs),
}

impl Db {
    /// The tab list of a session. A session with no row has `[]` and revision 0.
    pub async fn get_panel_tabs(&self, session_id: &str) -> Result<StoredPanelTabs> {
        let row: Option<(String, i64)> =
            sqlx::query_as("SELECT tabs, rev FROM session_panel_tabs WHERE session_id = ?")
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map_or_else(
            || StoredPanelTabs {
                tabs: "[]".to_owned(),
                rev: 0,
            },
            |(tabs, rev)| StoredPanelTabs { tabs, rev },
        ))
    }

    /// Store `tabs` if the stored revision is `rev`. One statement makes the check and the
    /// write, so two writers with the same `rev` cannot both win.
    pub async fn put_panel_tabs(
        &self,
        session_id: &str,
        tabs: &str,
        rev: i64,
    ) -> Result<PanelTabsWrite> {
        let done = if rev == 0 {
            sqlx::query(
                "INSERT INTO session_panel_tabs (session_id, tabs, rev) VALUES (?, ?, 1)
                 ON CONFLICT (session_id) DO NOTHING",
            )
            .bind(session_id)
            .bind(tabs)
            .execute(&self.pool)
            .await?
            .rows_affected()
        } else {
            sqlx::query(
                "UPDATE session_panel_tabs SET tabs = ?, rev = rev + 1
                 WHERE session_id = ? AND rev = ?",
            )
            .bind(tabs)
            .bind(session_id)
            .bind(rev)
            .execute(&self.pool)
            .await?
            .rows_affected()
        };
        if done == 1 {
            return Ok(PanelTabsWrite::Saved(rev + 1));
        }
        Ok(PanelTabsWrite::Conflict(
            self.get_panel_tabs(session_id).await?,
        ))
    }
}
