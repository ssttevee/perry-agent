//! Executors ("runners") in the store (design-v6 sections 6.3 and 7, WI-091).
//!
//! The store keeps two kinds of lists. The *admin list* (`GET /executors`) is for instance
//! admins and has all fields. A *workspace list* (`GET /workspaces/{ws}/executors`) is for
//! members and lacks the admin fields. A list is empty until the UI loads it. The
//! `executor_status` event updates the status in both kinds. A rename, a label change or an
//! access change sends no event, so the UI calls the `load_*` methods again after its own
//! change and when it opens a page or a menu. An event for an executor that no list knows
//! loads all loaded lists again.

use std::collections::HashMap;
use std::sync::Arc;

use perry_protocol::executor::{ExecutorInfo, ExecutorStatus};
use perry_protocol::rest::{CreateTerminalRequest, Enrollment, UpdateExecutorRequest};
use perry_protocol::{ExecutorId, Terminal, Timestamp, WorkspaceId};

use super::{Change, ClientStore, Inner};
use crate::error::Result;
use crate::ids::{ServerId, SessionKey};

/// A list scope: the admin list (`None`) or the list of a workspace.
type Scope = (ServerId, Option<WorkspaceId>);

#[derive(Default)]
pub(crate) struct ExecutorCache {
    lists: HashMap<Scope, Vec<ExecutorInfo>>,
    /// Counts the status events. A list that was asked for at count `n` must not undo a
    /// status that an event gave after `n`.
    clock: u64,
    /// The newest request ticket of each list. An older answer does not replace a newer one.
    tickets: HashMap<Scope, (u64, u64)>,
    last_status: HashMap<(ServerId, ExecutorId), (ExecutorStatus, Option<Timestamp>, u64)>,
}

impl ExecutorCache {
    /// Start a request for a list: the ticket and the event clock at the start.
    fn begin(&mut self, scope: Scope) -> (u64, u64) {
        let entry = self.tickets.entry(scope).or_default();
        entry.0 += 1;
        (entry.0, self.clock)
    }

    /// Apply the answer of a request. It is dropped when a newer request of the same list
    /// already got its answer (a membership or access change must not come back).
    fn apply_list(&mut self, scope: Scope, request: (u64, u64), mut items: Vec<ExecutorInfo>) {
        let (ticket, since) = request;
        let entry = self.tickets.entry(scope).or_default();
        if ticket < entry.1 {
            return;
        }
        entry.1 = ticket;
        for item in &mut items {
            if let Some((status, seen, at)) = self.last_status.get(&(scope.0, item.id))
                && *at > since
            {
                item.status = *status;
                if seen.is_some() {
                    item.last_seen_at = seen.clone();
                }
            }
        }
        self.lists.insert(scope, items);
    }
}

impl Inner {
    fn begin_executors(&self, scope: Scope) -> (u64, u64) {
        self.executors.lock().unwrap().begin(scope)
    }

    fn put_executors(&self, scope: Scope, request: (u64, u64), items: Vec<ExecutorInfo>) {
        self.executors
            .lock()
            .unwrap()
            .apply_list(scope, request, items);
        self.notify(Change::Executors(scope.0));
    }

    /// Apply an `executor_status` event. Returns `false` when no loaded list has the executor
    /// (the caller then loads the lists again).
    pub fn executor_status(
        &self,
        server: ServerId,
        id: ExecutorId,
        status: ExecutorStatus,
        last_seen_at: Option<Timestamp>,
    ) -> bool {
        let mut known = false;
        let mut any_list = false;
        {
            let mut cache = self.executors.lock().unwrap();
            cache.clock += 1;
            let at = cache.clock;
            cache
                .last_status
                .insert((server, id), (status, last_seen_at.clone(), at));
            for (scope, list) in cache.lists.iter_mut() {
                if scope.0 != server {
                    continue;
                }
                any_list = true;
                if let Some(item) = list.iter_mut().find(|e| e.id == id) {
                    known = true;
                    item.status = status;
                    if last_seen_at.is_some() {
                        item.last_seen_at = last_seen_at.clone();
                    }
                }
            }
        }
        self.notify(Change::Executors(server));
        known || !any_list
    }

    /// Load the loaded lists of a server again, in the background.
    pub fn spawn_reload_executors(self: &Arc<Self>, server: ServerId) {
        let inner = self.clone();
        crate::rt::spawn(async move {
            let scopes: Vec<Scope> = inner
                .executors
                .lock()
                .unwrap()
                .lists
                .keys()
                .filter(|s| s.0 == server)
                .copied()
                .collect();
            for (_, workspace) in scopes {
                let result = match workspace {
                    None => inner.load_admin_executors(server).await.map(drop),
                    Some(ws) => inner.load_workspace_executors(server, ws).await.map(drop),
                };
                if let Err(e) = result {
                    tracing::warn!("executor reload failed: {e}");
                }
            }
        });
    }

    async fn load_admin_executors(&self, server: ServerId) -> Result<Vec<ExecutorInfo>> {
        let api = self.require_api(server)?;
        let request = self.begin_executors((server, None));
        let items = api.executors().await?;
        self.put_executors((server, None), request, items.clone());
        Ok(items)
    }

    async fn load_workspace_executors(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<Vec<ExecutorInfo>> {
        let api = self.require_api(server)?;
        let request = self.begin_executors((server, Some(workspace)));
        let items = api.workspace_executors(workspace).await?;
        self.put_executors((server, Some(workspace)), request, items.clone());
        Ok(items)
    }

    /// Forget the lists of a server (it was removed).
    pub fn drop_executors(&self, server: ServerId) {
        let mut cache = self.executors.lock().unwrap();
        cache.lists.retain(|s, _| s.0 != server);
        cache.tickets.retain(|s, _| s.0 != server);
        cache.last_status.retain(|k, _| k.0 != server);
    }
}

impl ClientStore {
    /// The admin list as the store holds it. Empty before `load_executors`.
    pub fn executors(&self, server: ServerId) -> Vec<ExecutorInfo> {
        self.cached_executors((server, None))
    }

    /// The executors that a workspace can use, as the store holds them. Empty before
    /// `load_workspace_executors`.
    pub fn workspace_executors(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Vec<ExecutorInfo> {
        self.cached_executors((server, Some(workspace)))
    }

    fn cached_executors(&self, scope: Scope) -> Vec<ExecutorInfo> {
        self.inner
            .executors
            .lock()
            .unwrap()
            .lists
            .get(&scope)
            .cloned()
            .unwrap_or_default()
    }

    /// Load the admin list (instance admins). The store sends [`Change::Executors`].
    pub async fn load_executors(&self, server: ServerId) -> Result<Vec<ExecutorInfo>> {
        self.inner.load_admin_executors(server).await
    }

    /// Load the executors of a workspace (members).
    pub async fn load_workspace_executors(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<Vec<ExecutorInfo>> {
        self.inner.load_workspace_executors(server, workspace).await
    }

    /// Make an enrollment token (instance admins). The runner appears in the list when it
    /// connects, with the name given here.
    pub async fn create_enrollment(&self, server: ServerId, name: &str) -> Result<Enrollment> {
        self.inner
            .require_api(server)?
            .create_enrollment(name)
            .await
    }

    /// Change an executor, then load the admin list again.
    pub async fn update_executor(
        &self,
        server: ServerId,
        executor: ExecutorId,
        request: UpdateExecutorRequest,
    ) -> Result<()> {
        self.inner
            .require_api(server)?
            .update_executor(executor, &request)
            .await?;
        self.inner.load_admin_executors(server).await?;
        Ok(())
    }

    /// Revoke an executor, then load the admin list again.
    pub async fn revoke_executor(&self, server: ServerId, executor: ExecutorId) -> Result<()> {
        self.inner
            .require_api(server)?
            .revoke_executor(executor)
            .await?;
        self.inner.load_admin_executors(server).await?;
        Ok(())
    }

    /// Delete a revoked executor for ever, then load the admin list again.
    pub async fn delete_executor(&self, server: ServerId, executor: ExecutorId) -> Result<()> {
        self.inner
            .require_api(server)?
            .delete_executor(executor)
            .await?;
        self.inner.load_admin_executors(server).await?;
        Ok(())
    }

    /// Make a terminal on an executor. The server answers 409 `executor_offline` when the
    /// executor is offline. Needs the `Edit` right.
    pub async fn create_executor_terminal(
        &self,
        session: SessionKey,
        cols: u16,
        rows: u16,
        executor: ExecutorId,
    ) -> Result<Terminal> {
        super::terminals::check_size(cols, rows)?;
        self.inner
            .require_api(session.server)?
            .create_terminal(
                session.id,
                &CreateTerminalRequest {
                    cols,
                    rows,
                    executor: Some(executor),
                },
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(n: u8, status: ExecutorStatus) -> ExecutorInfo {
        serde_json::from_value(serde_json::json!({
            "id": format!("018f6b2e-7c3c-7000-8000-0000000000e{n}"),
            "name": format!("r{n}"), "labels": {},
            "status": status, "created_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    fn server() -> ServerId {
        ServerId(1)
    }

    #[test]
    fn a_list_that_was_asked_for_before_an_event_keeps_the_event_status() {
        let mut cache = ExecutorCache::default();
        let id = info(1, ExecutorStatus::Offline).id;
        cache.clock += 1;
        cache
            .last_status
            .insert((server(), id), (ExecutorStatus::Online, None, cache.clock));
        // Asked for at clock 0: the event is newer than the list.
        cache.apply_list(
            (server(), None),
            (1, 0),
            vec![info(1, ExecutorStatus::Offline)],
        );
        assert_eq!(
            cache.lists[&(server(), None)][0].status,
            ExecutorStatus::Online
        );
        // Asked for at clock 1: the list is newer than the event.
        cache.apply_list(
            (server(), None),
            (2, 1),
            vec![info(1, ExecutorStatus::Offline)],
        );
        assert_eq!(
            cache.lists[&(server(), None)][0].status,
            ExecutorStatus::Offline
        );
    }

    #[test]
    fn an_older_answer_does_not_replace_a_newer_one() {
        let mut cache = ExecutorCache::default();
        let scope = (server(), None);
        let old = cache.begin(scope);
        let new = cache.begin(scope);
        cache.apply_list(scope, new, vec![info(1, ExecutorStatus::Online)]);
        // The older request answers last, with a list that still has a second runner.
        cache.apply_list(
            scope,
            old,
            vec![
                info(1, ExecutorStatus::Online),
                info(2, ExecutorStatus::Online),
            ],
        );
        assert_eq!(cache.lists[&scope].len(), 1);
    }
}
