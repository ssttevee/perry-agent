//! A small key-value store, and the web client storage on top of it.
//!
//! The web client keeps the server list and the tokens in `localStorage`. The code that decides
//! what to store does not depend on the browser, so native tests can run it. The browser
//! gives only the [`KeyValue`] part.

use crate::cache::{Cache, CachedServer, MemoryCache, ServerConfig};
use crate::credentials::CredentialStore;
use crate::error::{Error, Result};
use crate::ids::ServerId;
use perry_protocol::{Project, Session, SessionId, SessionMarks, Workspace, WorkspaceId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A place for short text values. Every call can fail, for example when the browser blocks the
/// storage or the quota is full.
pub trait KeyValue: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn remove(&self, key: &str) -> Result<()>;
}

/// A [`KeyValue`] in memory, for tests.
#[derive(Debug, Default)]
pub struct MemoryKeyValue {
    values: Mutex<HashMap<String, String>>,
}

impl MemoryKeyValue {
    pub fn new() -> Self {
        Self::default()
    }
}

impl KeyValue for MemoryKeyValue {
    fn get(&self, key: &str) -> Option<String> {
        self.values.lock().unwrap().get(key).cloned()
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.values
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<()> {
        self.values.lock().unwrap().remove(key);
        Ok(())
    }
}

/// The key of the server list.
pub const SERVERS_KEY: &str = "perry.servers";
/// The key of the highest server ID that was ever used. It is a separate key, so a damaged
/// server list does not make the IDs start again: a token of an old server must never belong
/// to a new server.
pub const LAST_ID_KEY: &str = "perry.last-id";
/// The prefix of the token keys. The key of a token is this prefix and the server ID.
pub const TOKEN_KEY_PREFIX: &str = "perry.token.";

#[derive(Serialize, Deserialize)]
struct StoredServers {
    version: u32,
    servers: Vec<ServerConfig>,
}

/// A cache that keeps the server list in a [`KeyValue`] store. The data of the servers (the
/// workspaces, the sessions and so on) stays in memory: the page loads it again from the
/// servers.
pub struct PersistentCache {
    inner: MemoryCache,
    kv: Arc<dyn KeyValue>,
}

impl PersistentCache {
    /// Open the cache. A list that cannot be read is ignored (the user adds the servers
    /// again).
    pub fn open(kv: Arc<dyn KeyValue>) -> Self {
        let inner = MemoryCache::new();
        if let Some(last) = kv.get(LAST_ID_KEY).and_then(|t| t.parse::<u64>().ok()) {
            inner.raise_last_id(last);
        }
        if let Some(text) = kv.get(SERVERS_KEY) {
            match serde_json::from_str::<StoredServers>(&text) {
                Ok(stored) if stored.version == 1 => {
                    for config in stored.servers {
                        inner.restore_server(config);
                    }
                }
                _ => tracing::warn!("the stored server list is not valid: ignored"),
            }
        }
        Self { inner, kv }
    }

    fn save(&self) -> Result<()> {
        let stored = StoredServers {
            version: 1,
            servers: self.inner.list_servers()?,
        };
        let text = serde_json::to_string(&stored).map_err(|e| Error::Cache(e.to_string()))?;
        // The counter first: a list that is saved always has a counter that covers it.
        self.kv
            .set(LAST_ID_KEY, &self.inner.last_id().to_string())?;
        self.kv.set(SERVERS_KEY, &text)
    }
}

impl Cache for PersistentCache {
    fn list_servers(&self) -> Result<Vec<ServerConfig>> {
        self.inner.list_servers()
    }

    fn add_server(&self, name: &str, base_url: &str) -> Result<ServerConfig> {
        let config = self.inner.add_server(name, base_url)?;
        if let Err(e) = self.save() {
            // Do not keep a server that the next start would lose without a word.
            let _ = self.inner.remove_server(config.id);
            return Err(e);
        }
        Ok(config)
    }

    fn remove_server(&self, server: ServerId) -> Result<()> {
        self.inner.remove_server(server)?;
        self.save()
    }

    fn rename_server(&self, server: ServerId, name: &str) -> Result<()> {
        self.inner.rename_server(server, name)?;
        self.save()
    }

    fn load(&self, server: ServerId) -> Result<CachedServer> {
        self.inner.load(server)
    }

    fn replace_workspaces(&self, server: ServerId, items: &[Workspace]) -> Result<()> {
        self.inner.replace_workspaces(server, items)
    }

    fn upsert_workspace(&self, server: ServerId, item: &Workspace) -> Result<()> {
        self.inner.upsert_workspace(server, item)
    }

    fn replace_projects(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[Project],
    ) -> Result<()> {
        self.inner.replace_projects(server, workspace, items)
    }

    fn replace_sessions(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[Session],
    ) -> Result<()> {
        self.inner.replace_sessions(server, workspace, items)
    }

    fn upsert_session(&self, server: ServerId, item: &Session) -> Result<()> {
        self.inner.upsert_session(server, item)
    }

    fn replace_session_marks(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: &[SessionMarks],
    ) -> Result<()> {
        self.inner.replace_session_marks(server, workspace, items)
    }

    fn upsert_session_marks(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        item: &SessionMarks,
    ) -> Result<()> {
        self.inner.upsert_session_marks(server, workspace, item)
    }

    fn save_entries(&self, server: ServerId, session: SessionId, entries: &[Value]) -> Result<()> {
        self.inner.save_entries(server, session, entries)
    }

    fn load_entries(&self, server: ServerId, session: SessionId) -> Result<Vec<Value>> {
        self.inner.load_entries(server, session)
    }
}

/// Bearer tokens in a [`KeyValue`] store, one key for each server.
pub struct KeyValueCredentials {
    kv: Arc<dyn KeyValue>,
}

impl KeyValueCredentials {
    pub fn new(kv: Arc<dyn KeyValue>) -> Self {
        Self { kv }
    }

    fn key(server: ServerId) -> String {
        format!("{TOKEN_KEY_PREFIX}{server}")
    }
}

impl CredentialStore for KeyValueCredentials {
    fn get(&self, server: ServerId) -> Result<Option<String>> {
        Ok(self.kv.get(&Self::key(server)))
    }

    fn set(&self, server: ServerId, token: &str) -> Result<()> {
        self.kv
            .set(&Self::key(server), token)
            .map_err(|e| Error::Credentials(e.to_string()))
    }

    fn delete(&self, server: ServerId) -> Result<()> {
        self.kv
            .remove(&Self::key(server))
            .map_err(|e| Error::Credentials(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_list_survives_a_restart_with_the_same_ids() {
        let kv = Arc::new(MemoryKeyValue::new());
        let first = PersistentCache::open(kv.clone());
        let a = first.add_server("A", "https://a.test/").unwrap();
        let b = first.add_server("B", "https://b.test").unwrap();
        first.rename_server(b.id, "Bee").unwrap();
        first.remove_server(a.id).unwrap();
        let second = PersistentCache::open(kv);
        let list = second.list_servers().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, b.id);
        assert_eq!(list[0].name, "Bee");
        // A new server does not reuse an old ID.
        let c = second.add_server("C", "https://c.test").unwrap();
        assert!(c.id > b.id);
    }

    #[test]
    fn a_broken_list_does_not_bring_old_ids_back() {
        let kv = Arc::new(MemoryKeyValue::new());
        let first = PersistentCache::open(kv.clone());
        let old = first.add_server("A", "https://a.test").unwrap();
        kv.set(SERVERS_KEY, "damaged").unwrap();
        let second = PersistentCache::open(kv);
        assert!(second.list_servers().unwrap().is_empty());
        let new = second.add_server("B", "https://b.test").unwrap();
        // The old token key belongs to the old ID. The new server must not share it.
        assert!(new.id > old.id);
    }

    #[test]
    fn a_broken_list_is_ignored() {
        let kv = Arc::new(MemoryKeyValue::new());
        kv.set(SERVERS_KEY, "not json").unwrap();
        assert!(PersistentCache::open(kv).list_servers().unwrap().is_empty());
    }

    struct FullStorage;
    impl KeyValue for FullStorage {
        fn get(&self, _: &str) -> Option<String> {
            None
        }
        fn set(&self, _: &str, _: &str) -> Result<()> {
            Err(Error::Cache("quota".to_owned()))
        }
        fn remove(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_server_is_not_added_when_the_list_cannot_be_saved() {
        let cache = PersistentCache::open(Arc::new(FullStorage));
        assert!(cache.add_server("A", "https://a.test").is_err());
        assert!(cache.list_servers().unwrap().is_empty());
    }

    #[test]
    fn tokens_are_kept_for_each_server() {
        let kv = Arc::new(MemoryKeyValue::new());
        let creds = KeyValueCredentials::new(kv.clone());
        creds.set(ServerId(1), "pry_a").unwrap();
        creds.set(ServerId(2), "pry_b").unwrap();
        assert_eq!(creds.get(ServerId(1)).unwrap().as_deref(), Some("pry_a"));
        creds.delete(ServerId(1)).unwrap();
        assert_eq!(creds.get(ServerId(1)).unwrap(), None);
        assert_eq!(
            KeyValueCredentials::new(kv)
                .get(ServerId(2))
                .unwrap()
                .as_deref(),
            Some("pry_b")
        );
    }
}
