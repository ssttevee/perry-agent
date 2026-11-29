//! The pi settings schema and values: calls and a cache (WI-057).
//!
//! - The schema depends on the runner image, not on the config. The store keeps it for each
//!   workspace until a caller asks again with [`ClientStore::refresh_pi_schema`].
//! - The values depend on the config files. A config file write or delete drops them
//!   (see [`ClientStore::invalidate_pi_settings`]).
//! - Each call has a ticket. A call that an invalidation passed, or that a newer call
//!   replaced, does not fill the cache. So a slow old answer never replaces a new one.
//!
//! How to write: use [`ClientStore::put_config_file`] with `settings.json`, the full file with
//! `If-Match`. See `perry-server` `api/pi_settings.rs` for the format.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;

use perry_protocol::WorkspaceId;
use perry_protocol::rest::{
    PiGlobalSettingsResponse, PiSettingsResponse, PiSettingsSchemaResponse,
};

use crate::error::Result;
use crate::ids::ServerId;
use crate::store::ClientStore;

/// A cache with a generation counter and a call ticket for each key.
pub(crate) struct TicketCache<K, V> {
    generation: u64,
    items: HashMap<K, V>,
    tickets: HashMap<K, u64>,
    next_ticket: u64,
}

impl<K, V> Default for TicketCache<K, V> {
    fn default() -> Self {
        Self {
            generation: 0,
            items: HashMap::new(),
            tickets: HashMap::new(),
            next_ticket: 0,
        }
    }
}

impl<K: Hash + Eq + Clone, V: Clone> TicketCache<K, V> {
    fn get(&self, key: &K) -> Option<V> {
        self.items.get(key).cloned()
    }

    /// Start a call. Returns the generation and the ticket to give to [`Self::finish`].
    fn begin(&mut self, key: &K) -> (u64, u64) {
        self.next_ticket += 1;
        self.tickets.insert(key.clone(), self.next_ticket);
        (self.generation, self.next_ticket)
    }

    /// End a call. The answer fills the cache only if no invalidation and no newer call came.
    fn finish(&mut self, key: &K, ticket: (u64, u64), value: &V) {
        if self.generation == ticket.0 && self.tickets.get(key) == Some(&ticket.1) {
            self.items.insert(key.clone(), value.clone());
        }
    }

    fn invalidate(&mut self, keep: impl Fn(&K) -> bool) {
        self.generation += 1;
        self.items.retain(|k, _| keep(k));
    }
}

/// The caches of this module. The store has one.
#[derive(Default)]
pub(crate) struct PiSettingsCache {
    schemas: TicketCache<(ServerId, WorkspaceId), PiSettingsSchemaResponse>,
    values: TicketCache<(ServerId, WorkspaceId), PiSettingsResponse>,
    global: TicketCache<ServerId, PiGlobalSettingsResponse>,
}

fn lock(m: &Mutex<PiSettingsCache>) -> std::sync::MutexGuard<'_, PiSettingsCache> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ClientStore {
    /// The cached pi settings schema of a workspace. `None` when no call has filled it.
    pub fn cached_pi_schema(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Option<PiSettingsSchemaResponse> {
        lock(&self.inner.pi_settings)
            .schemas
            .get(&(server, workspace))
    }

    /// The pi settings schema and the Perry notes of a workspace: the cached answer, or a call
    /// to the server. An error is not cached. An old runner gives HTTP 501.
    pub async fn pi_schema(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<PiSettingsSchemaResponse> {
        if let Some(cached) = self.cached_pi_schema(server, workspace) {
            return Ok(cached);
        }
        self.refresh_pi_schema(server, workspace).await
    }

    /// Ask the server for the schema again and replace the cache.
    pub async fn refresh_pi_schema(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<PiSettingsSchemaResponse> {
        let api = self.inner.require_api(server)?;
        let key = (server, workspace);
        let ticket = lock(&self.inner.pi_settings).schemas.begin(&key);
        let response = api.pi_settings_schema(workspace).await?;
        lock(&self.inner.pi_settings)
            .schemas
            .finish(&key, ticket, &response);
        Ok(response)
    }

    /// The cached values of a workspace (global, workspace and merged, for each key).
    pub fn cached_pi_settings(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Option<PiSettingsResponse> {
        lock(&self.inner.pi_settings)
            .values
            .get(&(server, workspace))
    }

    /// The pi settings values of a workspace: the cached answer, or a call to the server. The
    /// call needs the right to edit the workspace config files.
    pub async fn pi_settings(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<PiSettingsResponse> {
        if let Some(cached) = self.cached_pi_settings(server, workspace) {
            return Ok(cached);
        }
        self.refresh_pi_settings(server, workspace).await
    }

    /// Ask the server for the values again and replace the cache.
    pub async fn refresh_pi_settings(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<PiSettingsResponse> {
        let api = self.inner.require_api(server)?;
        let key = (server, workspace);
        let ticket = lock(&self.inner.pi_settings).values.begin(&key);
        let response = api.pi_settings(workspace).await?;
        lock(&self.inner.pi_settings)
            .values
            .finish(&key, ticket, &response);
        Ok(response)
    }

    /// The cached global pi settings of a server.
    pub fn cached_global_pi_settings(&self, server: ServerId) -> Option<PiGlobalSettingsResponse> {
        lock(&self.inner.pi_settings).global.get(&server)
    }

    /// The global pi settings layer (instance admins): the cached answer, or a call.
    pub async fn global_pi_settings(&self, server: ServerId) -> Result<PiGlobalSettingsResponse> {
        if let Some(cached) = self.cached_global_pi_settings(server) {
            return Ok(cached);
        }
        self.refresh_global_pi_settings(server).await
    }

    /// Ask the server for the global layer again and replace the cache.
    pub async fn refresh_global_pi_settings(
        &self,
        server: ServerId,
    ) -> Result<PiGlobalSettingsResponse> {
        let api = self.inner.require_api(server)?;
        let ticket = lock(&self.inner.pi_settings).global.begin(&server);
        let response = api.global_pi_settings().await?;
        lock(&self.inner.pi_settings)
            .global
            .finish(&server, ticket, &response);
        Ok(response)
    }

    /// Drop the cached values of a server. The store calls it after a config file write or
    /// delete. The cached schema stays: it depends on the runner image only.
    pub fn invalidate_pi_settings(&self, server: ServerId) {
        let mut cache = lock(&self.inner.pi_settings);
        cache.values.invalidate(|(s, _)| *s != server);
        cache.global.invalidate(|s| *s != server);
    }
}
