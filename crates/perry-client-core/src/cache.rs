//! The local cache: the server registry, and the data of each server.
//!
//! The UI opens from the cache and then the connection actor updates it (design section 13.1).
//! [`SqliteCache`] is the native implementation. [`MemoryCache`] serves tests and the web build.

use crate::error::{Error, Result};
use crate::ids::ServerId;
use perry_protocol::{Project, Session, SessionId, SessionMarks, Workspace, WorkspaceId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

/// The number of entries that the cache keeps for each session.
pub const ENTRY_LIMIT: usize = 200;

/// One entry of the server registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub id: ServerId,
    pub name: String,
    /// Base URL without a trailing slash, for example `https://perry.example.org`.
    pub base_url: String,
}

/// The cached data of one server.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CachedServer {
    pub workspaces: Vec<Workspace>,
    pub projects: Vec<Project>,
    pub sessions: Vec<Session>,
    /// The marks of the signed-in user for the sessions.
    pub session_marks: Vec<SessionMarks>,
}

/// Storage for the registry and the cached data.
///
/// All methods are short and blocking. A `replace_*` method replaces all rows of its scope.
pub trait Cache: Send + Sync {
    fn list_servers(&self) -> Result<Vec<ServerConfig>>;
    fn add_server(&self, name: &str, base_url: &str) -> Result<ServerConfig>;
    /// Remove the server and all of its cached data.
    fn remove_server(&self, server: ServerId) -> Result<()>;
    /// Change the display name of a server. The cached data stays.
    fn rename_server(&self, server: ServerId, name: &str) -> Result<()>;
    fn load(&self, server: ServerId) -> Result<CachedServer>;
    /// Replace the workspaces. Also drop the projects and sessions of workspaces that are gone.
    fn replace_workspaces(&self, server: ServerId, items: &[Workspace]) -> Result<()>;
    fn upsert_workspace(&self, server: ServerId, item: &Workspace) -> Result<()>;
    fn replace_projects(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[Project],
    ) -> Result<()>;
    fn replace_sessions(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[Session],
    ) -> Result<()>;
    fn upsert_session(&self, server: ServerId, item: &Session) -> Result<()>;
    /// Replace the session marks of one workspace.
    fn replace_session_marks(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[SessionMarks],
    ) -> Result<()>;
    fn upsert_session_marks(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        item: &SessionMarks,
    ) -> Result<()>;
    /// Save the recent entries of a session. The cache keeps the last [`ENTRY_LIMIT`].
    fn save_entries(&self, server: ServerId, session: SessionId, entries: &[Value]) -> Result<()>;
    fn load_entries(&self, server: ServerId, session: SessionId) -> Result<Vec<Value>>;
}

fn tail(entries: &[Value]) -> &[Value] {
    &entries[entries.len().saturating_sub(ENTRY_LIMIT)..]
}

// ---- memory ----

#[derive(Debug, Default)]
struct MemoryServer {
    workspaces: Vec<Workspace>,
    projects: Vec<Project>,
    sessions: Vec<Session>,
    /// The marks with the workspace of each one.
    marks: Vec<(WorkspaceId, SessionMarks)>,
    entries: HashMap<SessionId, Vec<Value>>,
}

#[derive(Debug, Default)]
struct MemoryInner {
    last_id: u64,
    servers: BTreeMap<ServerId, (ServerConfig, MemoryServer)>,
}

/// A cache in memory. It is lost when the process ends.
#[derive(Debug, Default)]
pub struct MemoryCache {
    inner: Mutex<MemoryInner>,
}

impl MemoryCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The highest ID that this cache gave or restored.
    pub(crate) fn last_id(&self) -> u64 {
        self.inner.lock().unwrap().last_id
    }

    /// Raise the counter of the IDs. A new server never gets an ID at or below it.
    pub(crate) fn raise_last_id(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.last_id = inner.last_id.max(id);
    }

    /// Put a known server back with its old ID (a persistent cache does this at start). The
    /// next new ID is higher than all restored IDs.
    pub(crate) fn restore_server(&self, config: ServerConfig) {
        let mut inner = self.inner.lock().unwrap();
        inner.last_id = inner.last_id.max(config.id.0);
        inner
            .servers
            .insert(config.id, (config, MemoryServer::default()));
    }

    fn with<R>(&self, server: ServerId, f: impl FnOnce(&mut MemoryServer) -> R) -> Result<R> {
        let mut inner = self.inner.lock().unwrap();
        let (_, data) = inner
            .servers
            .get_mut(&server)
            .ok_or(Error::UnknownServer(server))?;
        Ok(f(data))
    }
}

impl Cache for MemoryCache {
    fn list_servers(&self) -> Result<Vec<ServerConfig>> {
        let inner = self.inner.lock().unwrap();
        Ok(inner.servers.values().map(|(c, _)| c.clone()).collect())
    }

    fn add_server(&self, name: &str, base_url: &str) -> Result<ServerConfig> {
        let mut inner = self.inner.lock().unwrap();
        inner.last_id += 1;
        let config = ServerConfig {
            id: ServerId(inner.last_id),
            name: name.to_owned(),
            base_url: base_url.trim_end_matches('/').to_owned(),
        };
        inner
            .servers
            .insert(config.id, (config.clone(), MemoryServer::default()));
        Ok(config)
    }

    fn remove_server(&self, server: ServerId) -> Result<()> {
        self.inner.lock().unwrap().servers.remove(&server);
        Ok(())
    }

    fn rename_server(&self, server: ServerId, name: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let (config, _) = inner
            .servers
            .get_mut(&server)
            .ok_or(Error::UnknownServer(server))?;
        config.name = name.to_owned();
        Ok(())
    }

    fn load(&self, server: ServerId) -> Result<CachedServer> {
        self.with(server, |d| CachedServer {
            workspaces: d.workspaces.clone(),
            projects: d.projects.clone(),
            sessions: d.sessions.clone(),
            session_marks: d.marks.iter().map(|(_, m)| m.clone()).collect(),
        })
    }

    fn replace_workspaces(&self, server: ServerId, items: &[Workspace]) -> Result<()> {
        self.with(server, |d| {
            d.workspaces = items.to_vec();
            d.projects
                .retain(|p| items.iter().any(|w| w.id == p.workspace_id));
            d.sessions
                .retain(|s| items.iter().any(|w| w.id == s.workspace_id));
            d.marks.retain(|(w, _)| items.iter().any(|x| x.id == *w));
        })
    }

    fn upsert_workspace(&self, server: ServerId, item: &Workspace) -> Result<()> {
        self.with(server, |d| {
            match d.workspaces.iter_mut().find(|w| w.id == item.id) {
                Some(w) => *w = item.clone(),
                None => d.workspaces.push(item.clone()),
            }
        })
    }

    fn replace_projects(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[Project],
    ) -> Result<()> {
        self.with(server, |d| {
            d.projects.retain(|p| p.workspace_id != workspace);
            d.projects.extend_from_slice(items);
        })
    }

    fn replace_sessions(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[Session],
    ) -> Result<()> {
        self.with(server, |d| {
            d.sessions.retain(|s| s.workspace_id != workspace);
            d.sessions.extend_from_slice(items);
        })
    }

    fn upsert_session(&self, server: ServerId, item: &Session) -> Result<()> {
        self.with(server, |d| {
            match d.sessions.iter_mut().find(|s| s.id == item.id) {
                Some(s) => *s = item.clone(),
                None => d.sessions.push(item.clone()),
            }
        })
    }

    fn replace_session_marks(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[SessionMarks],
    ) -> Result<()> {
        self.with(server, |d| {
            d.marks.retain(|(w, _)| *w != workspace);
            d.marks.extend(items.iter().map(|m| (workspace, m.clone())));
        })
    }

    fn upsert_session_marks(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        item: &SessionMarks,
    ) -> Result<()> {
        self.with(server, |d| {
            match d
                .marks
                .iter_mut()
                .find(|(_, m)| m.session_id == item.session_id)
            {
                Some(slot) => *slot = (workspace, item.clone()),
                None => d.marks.push((workspace, item.clone())),
            }
        })
    }

    fn save_entries(&self, server: ServerId, session: SessionId, entries: &[Value]) -> Result<()> {
        self.with(server, |d| {
            d.entries.insert(session, tail(entries).to_vec());
        })
    }

    fn load_entries(&self, server: ServerId, session: SessionId) -> Result<Vec<Value>> {
        // Like the SQLite cache: no entries for a server that is gone.
        Ok(self
            .with(server, |d| d.entries.get(&session).cloned())
            .ok()
            .flatten()
            .unwrap_or_default())
    }
}

// ---- sqlite ----

#[cfg(feature = "native")]
pub use sqlite::SqliteCache;

#[cfg(feature = "native")]
mod sqlite {
    use super::*;
    use rusqlite::{Connection, params};
    use std::path::Path;

    const SCHEMA: &str = "
        CREATE TABLE IF NOT EXISTS servers (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            base_url TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS docs (
            server_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            id TEXT NOT NULL,
            parent TEXT NOT NULL,
            json TEXT NOT NULL,
            PRIMARY KEY (server_id, kind, id)
        );
        CREATE TABLE IF NOT EXISTS entries (
            server_id INTEGER NOT NULL,
            session_id TEXT NOT NULL,
            json TEXT NOT NULL,
            PRIMARY KEY (server_id, session_id)
        );
    ";

    /// Local settings of the app (window, theme, panel). The UI keeps its own keys here.
    const LOCAL_SETTINGS_SCHEMA: &str = "
        CREATE TABLE IF NOT EXISTS local_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
    ";

    fn db_err(e: rusqlite::Error) -> Error {
        Error::Cache(e.to_string())
    }

    fn json_err(e: serde_json::Error) -> Error {
        Error::Cache(e.to_string())
    }

    /// A cache in a local SQLite file.
    pub struct SqliteCache {
        conn: Mutex<Connection>,
    }

    impl std::fmt::Debug for SqliteCache {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SqliteCache").finish_non_exhaustive()
        }
    }

    impl SqliteCache {
        /// Open or create the cache file.
        pub fn open(path: impl AsRef<Path>) -> Result<Self> {
            Self::from_connection(Connection::open(path).map_err(db_err)?)
        }

        /// A cache in memory. It is not shared with other connections.
        pub fn open_in_memory() -> Result<Self> {
            Self::from_connection(Connection::open_in_memory().map_err(db_err)?)
        }

        fn from_connection(conn: Connection) -> Result<Self> {
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
                .map_err(db_err)?;
            conn.execute_batch(SCHEMA).map_err(db_err)?;
            conn.execute_batch(LOCAL_SETTINGS_SCHEMA).map_err(db_err)?;
            Ok(Self {
                conn: Mutex::new(conn),
            })
        }

        fn replace<T: Serialize>(
            &self,
            server: ServerId,
            kind: &str,
            parent: Option<&str>,
            rows: Vec<(String, String, &T)>,
        ) -> Result<()> {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction().map_err(db_err)?;
            match parent {
                Some(p) => tx.execute(
                    "DELETE FROM docs WHERE server_id = ?1 AND kind = ?2 AND parent = ?3",
                    params![server.0, kind, p],
                ),
                None => tx.execute(
                    "DELETE FROM docs WHERE server_id = ?1 AND kind = ?2",
                    params![server.0, kind],
                ),
            }
            .map_err(db_err)?;
            for (id, parent, item) in rows {
                let json = serde_json::to_string(item).map_err(json_err)?;
                tx.execute(
                    "INSERT OR REPLACE INTO docs (server_id, kind, id, parent, json)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![server.0, kind, id, parent, json],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        }

        fn upsert<T: Serialize>(
            &self,
            server: ServerId,
            kind: &str,
            id: String,
            parent: String,
            item: &T,
        ) -> Result<()> {
            let json = serde_json::to_string(item).map_err(json_err)?;
            self.conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO docs (server_id, kind, id, parent, json)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![server.0, kind, id, parent, json],
                )
                .map_err(db_err)?;
            Ok(())
        }

        fn load_docs<T: serde::de::DeserializeOwned>(
            &self,
            server: ServerId,
            kind: &str,
        ) -> Result<Vec<T>> {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn
                .prepare("SELECT json FROM docs WHERE server_id = ?1 AND kind = ?2 ORDER BY rowid")
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![server.0, kind], |r| r.get::<_, String>(0))
                .map_err(db_err)?;
            let mut out = Vec::new();
            for row in rows {
                let json = row.map_err(db_err)?;
                // A row that does not decode comes from an older version. Skip it.
                if let Ok(item) = serde_json::from_str(&json) {
                    out.push(item);
                }
            }
            Ok(out)
        }

        fn check_server(&self, server: ServerId) -> Result<()> {
            let conn = self.conn.lock().unwrap();
            let found: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM servers WHERE id = ?1)",
                    params![server.0],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if found {
                Ok(())
            } else {
                Err(Error::UnknownServer(server))
            }
        }
    }

    impl SqliteCache {
        /// Read a local setting (a text value). `None` if the key is not set.
        pub fn get_local_setting(&self, key: &str) -> Result<Option<String>> {
            use rusqlite::OptionalExtension as _;
            self.conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT value FROM local_settings WHERE key = ?1",
                    params![key],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(db_err)
        }

        /// Remove a local setting. The call is fine when the key is not set.
        pub fn remove_local_setting(&self, key: &str) -> Result<()> {
            self.conn
                .lock()
                .unwrap()
                .execute("DELETE FROM local_settings WHERE key = ?1", params![key])
                .map_err(db_err)?;
            Ok(())
        }

        /// Write a local setting. It replaces the old value.
        pub fn set_local_setting(&self, key: &str, value: &str) -> Result<()> {
            self.conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO local_settings (key, value) VALUES (?1, ?2)",
                    params![key, value],
                )
                .map_err(db_err)?;
            Ok(())
        }
    }

    impl Cache for SqliteCache {
        fn list_servers(&self) -> Result<Vec<ServerConfig>> {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn
                .prepare("SELECT id, name, base_url FROM servers ORDER BY id")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(ServerConfig {
                        id: ServerId(r.get::<_, u64>(0)?),
                        name: r.get(1)?,
                        base_url: r.get(2)?,
                    })
                })
                .map_err(db_err)?;
            rows.collect::<Result<_, _>>().map_err(db_err)
        }

        fn add_server(&self, name: &str, base_url: &str) -> Result<ServerConfig> {
            let base_url = base_url.trim_end_matches('/').to_owned();
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO servers (name, base_url) VALUES (?1, ?2)",
                params![name, base_url],
            )
            .map_err(db_err)?;
            Ok(ServerConfig {
                id: ServerId(conn.last_insert_rowid() as u64),
                name: name.to_owned(),
                base_url,
            })
        }

        fn remove_server(&self, server: ServerId) -> Result<()> {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction().map_err(db_err)?;
            for sql in [
                "DELETE FROM docs WHERE server_id = ?1",
                "DELETE FROM entries WHERE server_id = ?1",
                "DELETE FROM servers WHERE id = ?1",
            ] {
                tx.execute(sql, params![server.0]).map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        }

        fn rename_server(&self, server: ServerId, name: &str) -> Result<()> {
            let conn = self.conn.lock().unwrap();
            let changed = conn
                .execute(
                    "UPDATE servers SET name = ?1 WHERE id = ?2",
                    params![name, server.0],
                )
                .map_err(db_err)?;
            if changed == 0 {
                return Err(Error::UnknownServer(server));
            }
            Ok(())
        }

        fn load(&self, server: ServerId) -> Result<CachedServer> {
            self.check_server(server)?;
            Ok(CachedServer {
                workspaces: self.load_docs(server, "workspace")?,
                projects: self.load_docs(server, "project")?,
                sessions: self.load_docs(server, "session")?,
                session_marks: self.load_docs(server, "session_marks")?,
            })
        }

        fn replace_workspaces(&self, server: ServerId, items: &[Workspace]) -> Result<()> {
            let rows = items
                .iter()
                .map(|w| (w.id.to_string(), String::new(), w))
                .collect();
            self.replace(server, "workspace", None, rows)?;
            // Drop the children of workspaces that are gone.
            let keep: Vec<String> = items.iter().map(|w| w.id.to_string()).collect();
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn
                .prepare("SELECT DISTINCT parent FROM docs WHERE server_id = ?1 AND kind IN ('project', 'session', 'session_marks')")
                .map_err(db_err)?;
            let parents: Vec<String> = stmt
                .query_map(params![server.0], |r| r.get(0))
                .map_err(db_err)?
                .collect::<Result<_, _>>()
                .map_err(db_err)?;
            for parent in parents.into_iter().filter(|p| !keep.contains(p)) {
                conn.execute(
                    "DELETE FROM docs WHERE server_id = ?1 AND parent = ?2",
                    params![server.0, parent],
                )
                .map_err(db_err)?;
            }
            Ok(())
        }

        fn upsert_workspace(&self, server: ServerId, item: &Workspace) -> Result<()> {
            self.upsert(
                server,
                "workspace",
                item.id.to_string(),
                String::new(),
                item,
            )
        }

        fn replace_projects(
            &self,
            server: ServerId,
            workspace: WorkspaceId,
            items: &[Project],
        ) -> Result<()> {
            let parent = workspace.to_string();
            let rows = items
                .iter()
                .map(|p| (p.id.to_string(), parent.clone(), p))
                .collect();
            self.replace(server, "project", Some(&parent), rows)
        }

        fn replace_sessions(
            &self,
            server: ServerId,
            workspace: WorkspaceId,
            items: &[Session],
        ) -> Result<()> {
            let parent = workspace.to_string();
            let rows = items
                .iter()
                .map(|s| (s.id.to_string(), parent.clone(), s))
                .collect();
            self.replace(server, "session", Some(&parent), rows)
        }

        fn upsert_session(&self, server: ServerId, item: &Session) -> Result<()> {
            self.upsert(
                server,
                "session",
                item.id.to_string(),
                item.workspace_id.to_string(),
                item,
            )
        }

        fn replace_session_marks(
            &self,
            server: ServerId,
            workspace: WorkspaceId,
            items: &[SessionMarks],
        ) -> Result<()> {
            let parent = workspace.to_string();
            let rows = items
                .iter()
                .map(|m| (m.session_id.to_string(), parent.clone(), m))
                .collect();
            self.replace(server, "session_marks", Some(&parent), rows)
        }

        fn upsert_session_marks(
            &self,
            server: ServerId,
            workspace: WorkspaceId,
            item: &SessionMarks,
        ) -> Result<()> {
            self.upsert(
                server,
                "session_marks",
                item.session_id.to_string(),
                workspace.to_string(),
                item,
            )
        }

        fn save_entries(
            &self,
            server: ServerId,
            session: SessionId,
            entries: &[Value],
        ) -> Result<()> {
            let json = serde_json::to_string(tail(entries)).map_err(json_err)?;
            self.conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO entries (server_id, session_id, json) VALUES (?1, ?2, ?3)",
                    params![server.0, session.to_string(), json],
                )
                .map_err(db_err)?;
            Ok(())
        }

        fn load_entries(&self, server: ServerId, session: SessionId) -> Result<Vec<Value>> {
            let conn = self.conn.lock().unwrap();
            let json: Option<String> = conn
                .query_row(
                    "SELECT json FROM entries WHERE server_id = ?1 AND session_id = ?2",
                    params![server.0, session.to_string()],
                    |r| r.get(0),
                )
                .map(Some)
                .or_else(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    e => Err(e),
                })
                .map_err(db_err)?;
            Ok(json
                .and_then(|j| serde_json::from_str(&j).ok())
                .unwrap_or_default())
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u64) -> String {
        format!("018f6b2e-7c3a-7b1e-8a4d-{n:012x}")
    }

    fn workspace(n: u64) -> Workspace {
        serde_json::from_value(
            json!({"id": id(n), "slug": "s", "name": "n", "owner_id": id(9),
            "runner_state": "running", "runner_image": null, "created_at": "2026-01-01T00:00:00Z",
            "archived_at": null}),
        )
        .unwrap()
    }

    fn project(n: u64, ws: u64) -> Project {
        serde_json::from_value(
            json!({"id": id(n), "workspace_id": id(ws), "slug": "p", "name": "p",
            "git_url": null, "default_branch": "main", "path": "/x",
            "created_at": "2026-01-01T00:00:00Z", "archived_at": null}),
        )
        .unwrap()
    }

    fn check(cache: &dyn Cache) {
        let a = cache.add_server("a", "http://a/").unwrap();
        let b = cache.add_server("b", "http://b").unwrap();
        assert_eq!(a.base_url, "http://a");
        cache
            .replace_workspaces(a.id, &[workspace(1), workspace(2)])
            .unwrap();
        cache
            .replace_projects(a.id, workspace(1).id, &[project(10, 1)])
            .unwrap();
        cache
            .replace_projects(a.id, workspace(2).id, &[project(11, 2)])
            .unwrap();
        cache.replace_workspaces(b.id, &[workspace(1)]).unwrap();
        // Marks: replace, upsert, and drop with the workspace.
        let marks = |session: u64, rev: u64| SessionMarks {
            session_id: perry_protocol::SessionId::from_uuid(id(session).parse().unwrap()).unwrap(),
            settled_rev: Some(rev),
            settled_at: None,
            unsettled_at: None,
            seen_rev: None,
            version: 0,
        };
        cache
            .replace_session_marks(a.id, workspace(1).id, &[marks(20, 1)])
            .unwrap();
        cache
            .replace_session_marks(a.id, workspace(2).id, &[marks(21, 1)])
            .unwrap();
        cache
            .upsert_session_marks(a.id, workspace(1).id, &marks(20, 2))
            .unwrap();
        cache
            .upsert_session_marks(a.id, workspace(1).id, &marks(22, 3))
            .unwrap();
        let loaded = cache.load(a.id).unwrap();
        assert_eq!(loaded.session_marks.len(), 3);
        assert!(loaded.session_marks.contains(&marks(20, 2)));
        cache
            .replace_session_marks(a.id, workspace(1).id, &[marks(22, 4)])
            .unwrap();
        assert_eq!(cache.load(a.id).unwrap().session_marks.len(), 2);
        // A workspace that is gone takes its projects with it.
        cache.replace_workspaces(a.id, &[workspace(1)]).unwrap();
        let loaded = cache.load(a.id).unwrap();
        assert_eq!(loaded.workspaces.len(), 1);
        assert_eq!(loaded.projects.len(), 1);
        assert_eq!(loaded.session_marks, vec![marks(22, 4)]);
        assert_eq!(cache.load(b.id).unwrap().workspaces.len(), 1);
        let entries: Vec<Value> = (0..ENTRY_LIMIT + 5).map(|i| json!(i)).collect();
        let session = perry_protocol::SessionId::from_uuid(id(5).parse().unwrap()).unwrap();
        cache.save_entries(a.id, session, &entries).unwrap();
        let back = cache.load_entries(a.id, session).unwrap();
        assert_eq!(back.len(), ENTRY_LIMIT);
        assert_eq!(back[0], json!(5));
        cache.rename_server(b.id, "Renamed").unwrap();
        assert_eq!(cache.list_servers().unwrap()[1].name, "Renamed");
        assert!(cache.rename_server(ServerId(99), "x").is_err());
        cache.remove_server(a.id).unwrap();
        assert!(cache.load(a.id).is_err());
        assert!(cache.load_entries(a.id, session).unwrap().is_empty());
        assert_eq!(cache.list_servers().unwrap().len(), 1);
    }

    #[test]
    fn memory_cache_works() {
        check(&MemoryCache::new());
    }

    #[test]
    fn sqlite_cache_works() {
        check(&SqliteCache::open_in_memory().unwrap());
    }

    #[test]
    fn local_settings_are_kept_in_a_file_and_replaced() {
        let dir = std::env::temp_dir().join(format!("perry-settings-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.db");
        {
            let cache = SqliteCache::open(&path).unwrap();
            assert_eq!(cache.get_local_setting("a").unwrap(), None);
            cache.set_local_setting("a", "1").unwrap();
            cache.set_local_setting("a", "2").unwrap();
            cache.set_local_setting("b", "x").unwrap();
            cache.set_local_setting("c", "y").unwrap();
            cache.remove_local_setting("c").unwrap();
            cache.remove_local_setting("never").unwrap();
        }
        let cache = SqliteCache::open(&path).unwrap();
        assert_eq!(cache.get_local_setting("a").unwrap().as_deref(), Some("2"));
        assert_eq!(cache.get_local_setting("b").unwrap().as_deref(), Some("x"));
        assert_eq!(cache.get_local_setting("c").unwrap(), None);
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_cache_keeps_data_in_a_file() {
        let dir = std::env::temp_dir().join(format!("perry-cache-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.db");
        let server = {
            let cache = SqliteCache::open(&path).unwrap();
            cache.add_server("a", "http://a").unwrap()
        };
        let cache = SqliteCache::open(&path).unwrap();
        assert_eq!(cache.list_servers().unwrap(), vec![server]);
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
