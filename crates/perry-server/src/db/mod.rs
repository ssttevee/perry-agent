//! SQLite storage for the Perry server (design section 5).
//!
//! Open a [`Db`] with [`Db::open`] (file) or [`Db::open_memory`] (tests), then call
//! [`Db::migrate`]. All repository functions are methods on [`Db`], grouped by table:
//!
//! - users and tokens: `users.rs`
//! - workspaces and members: `workspaces.rs`
//! - projects and worktrees: `projects.rs`
//! - sessions and prompts: `sessions.rs`
//! - session marks (settle and seen): `marks.rs`
//! - schedules and runs: `schedules.rs`
//! - config files and secrets: `config.rs`
//! - access checks: `access.rs` (`member_role`, `can`)
//!
//! Rules for callers:
//!
//! - Repositories keep the data valid. They do not check permissions. Call [`Db::can`] first.
//! - Workspaces, projects and sessions are archived, not deleted, in normal use.
//! - Functions that return `Option` give `None` for a missing row. Update and delete
//!   functions return [`DbError::NotFound`] for a missing row.
//! - A unique, foreign key or check failure gives [`DbError::Conflict`].
//! - The module does not depend on `perry-protocol`. WI-010 maps these types to the protocol.

mod access;
mod agent_actions;
mod attachments;
mod config;
mod crypto;
mod dotfiles;
mod enums;
mod env_settings;
mod error;
mod executors;
mod links;
mod marks;
mod models;
mod panel_tabs;
mod projects;
mod schedules;
mod sessions;
mod ssh_keys;
mod updates;
mod users;
mod workspace_links;
mod workspaces;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

pub use access::{Action, role_allows};
pub use agent_actions::{AgentActionRow, NewAgentAction};
pub use crypto::SecretsKey;
pub use dotfiles::DotfileRow;
pub use enums::*;
pub use env_settings::{EnvList, EnvRow};
pub use error::{DbError, Result};
pub use executors::{Executor, ExecutorCheckout, UpdateExecutor};
pub use links::SessionLinkRow;
pub use models::*;
pub use panel_tabs::{PanelTabsWrite, StoredPanelTabs};
pub use ssh_keys::{NewSshKey, SshKeyRow};
pub use updates::{NewUpdate, Update, UpdateState};
pub use workspace_links::{
    LinkedSessionRow, MAX_MESSAGES_PER_LINK, MAX_MESSAGES_PER_SESSION, MessageReservation,
    WorkspaceLinkRow,
};

/// How long a statement waits for the write lock of the database file.
///
/// Write transactions are short: each one is a few statements, and none spans a runner call
/// or file I/O. A wait is normally a few milliseconds. The value is long because a failed
/// write is worse than a late write: a 500 error in the middle of an import leaves work to
/// undo. A wait of 30 seconds means a bug, and the `slow statement` log shows it.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Handle to the database. Cloning is cheap. All clones share one pool.
#[derive(Clone)]
pub struct Db {
    pub(crate) pool: SqlitePool,
    pub(crate) key: SecretsKey,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db").finish_non_exhaustive()
    }
}

impl Db {
    /// Open (and create if needed) the database file. Uses WAL mode and foreign keys.
    /// Run [`Db::migrate`] after this call.
    pub async fn open(path: impl AsRef<Path>, key: SecretsKey) -> Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT);
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await?;
        Ok(Self { pool, key })
    }

    /// Open a private in-memory database. It uses one connection, so it is for tests.
    pub async fn open_memory(key: SecretsKey) -> Result<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            // Keep the connection open. A new connection would be a new, empty database.
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        Ok(Self { pool, key })
    }

    /// Apply the embedded migrations. It is safe to call this many times.
    pub async fn migrate(&self) -> Result<()> {
        sqlx::migrate!("./migrations").run(&self.pool).await?;
        Ok(())
    }

    /// Start a write transaction with `BEGIN IMMEDIATE`. Use it for each transaction that
    /// can write, also when it reads first. A `DEFERRED` transaction that reads and then
    /// writes gets `SQLITE_BUSY` at once when another connection wrote in between: the busy
    /// timeout does not apply to that upgrade. `BEGIN IMMEDIATE` takes the write lock first,
    /// so the writer waits for the busy timeout instead.
    pub(crate) async fn begin_write(&self) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>> {
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    /// The SQL pool, for tests and for transactions in other modules.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Close the pool.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

/// Make a new UUID v7 string.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// The current time in the fixed storage format.
pub fn now() -> String {
    format_time(chrono::Utc::now())
}

/// Format a time in the fixed storage format (UTC, millisecond precision, `Z`).
pub fn format_time(time: chrono::DateTime<chrono::Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests;
