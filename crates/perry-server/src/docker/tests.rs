//! Unit tests with a fake Docker and a fake health check. No Docker, no network.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::*;
use crate::db::{Db, NewWorkspace, OidcLogin, SecretScope, SecretsKey, UpdateWorkspace};
use crate::docker::{CleanupOutcome, ResourceKind, cleanup_orphans};

#[derive(Default)]
struct FakeState {
    networks: Vec<String>,
    volumes: BTreeMap<String, VolumeInfo>,
    containers: BTreeMap<String, (ContainerInfo, ContainerSpec)>,
    calls: Vec<String>,
    next_id: u32,
    /// Local images: reference -> ID. A reference that is not here has the ID `id:<reference>`,
    /// unless it is in `missing_images`.
    images: BTreeMap<String, String>,
    missing_images: Vec<String>,
    /// Volumes that a container uses. `remove_volume` refuses them.
    volumes_in_use: Vec<String>,
    /// The helper containers that ran, in order.
    helpers: Vec<HelperSpec>,
    /// The exit codes of the next helper runs, first first. An empty list means exit 0.
    helper_exits: Vec<i64>,
    /// Make `run_helper` fail as if Docker could not run it.
    helper_error: bool,
}

#[derive(Default)]
struct FakeDocker {
    state: Mutex<FakeState>,
    /// Make `list_containers` fail, as if the daemon were down.
    down: AtomicBool,
    fail_start: AtomicBool,
    fail_stop: AtomicBool,
    fail_pull: AtomicBool,
}

impl FakeDocker {
    fn count(&self, call: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.starts_with(call))
            .count()
    }
    fn container(&self, name: &str) -> Option<(ContainerInfo, ContainerSpec)> {
        self.state.lock().unwrap().containers.get(name).cloned()
    }
    fn set_running(&self, name: &str, running: bool) {
        self.state
            .lock()
            .unwrap()
            .containers
            .get_mut(name)
            .unwrap()
            .0
            .running = running;
    }
    /// Point an image reference to a new image ID (a new build of the tag).
    fn set_image(&self, reference: &str, id: &str) {
        self.state
            .lock()
            .unwrap()
            .images
            .insert(reference.to_owned(), id.to_owned());
    }
    fn remove_image(&self, reference: &str) {
        self.state
            .lock()
            .unwrap()
            .missing_images
            .push(reference.to_owned());
    }
    fn names(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .containers
            .keys()
            .cloned()
            .collect()
    }
    fn log(&self, call: String) {
        self.state.lock().unwrap().calls.push(call);
    }
}

fn matches(have: &Labels, want: &Labels) -> bool {
    want.iter().all(|(k, v)| have.get(k) == Some(v))
}

#[async_trait]
impl DockerApi for FakeDocker {
    async fn ensure_network(&self, name: &str) -> Result<(), DockerError> {
        self.log(format!("ensure_network {name}"));
        let mut s = self.state.lock().unwrap();
        if !s.networks.iter().any(|n| n == name) {
            s.networks.push(name.to_owned());
        }
        Ok(())
    }
    async fn connect_to_network(
        &self,
        container: &str,
        network: &str,
    ) -> Result<bool, DockerError> {
        self.log(format!("connect_to_network {container} {network}"));
        Ok(true)
    }
    async fn create_volume(&self, spec: &VolumeSpec) -> Result<(), DockerError> {
        self.log(format!("create_volume {}", spec.name));
        self.state.lock().unwrap().volumes.insert(
            spec.name.clone(),
            VolumeInfo {
                name: spec.name.clone(),
                labels: spec.labels.clone(),
            },
        );
        Ok(())
    }
    async fn inspect_volume(&self, name: &str) -> Result<Option<VolumeInfo>, DockerError> {
        Ok(self.state.lock().unwrap().volumes.get(name).cloned())
    }
    async fn list_volumes(&self, labels: &Labels) -> Result<Vec<VolumeInfo>, DockerError> {
        let s = self.state.lock().unwrap();
        Ok(s.volumes
            .values()
            .filter(|v| matches(&v.labels, labels))
            .cloned()
            .collect())
    }
    async fn remove_volume(&self, name: &str) -> Result<(), DockerError> {
        self.log(format!("remove_volume {name}"));
        if self
            .state
            .lock()
            .unwrap()
            .volumes_in_use
            .iter()
            .any(|v| v == name)
        {
            return Err(DockerError::Conflict("volume is in use".into()));
        }
        match self.state.lock().unwrap().volumes.remove(name) {
            Some(_) => Ok(()),
            None => Err(DockerError::NotFound),
        }
    }
    async fn inspect_image(&self, reference: &str) -> Result<Option<String>, DockerError> {
        let s = self.state.lock().unwrap();
        if s.missing_images.iter().any(|m| m == reference) {
            return Ok(None);
        }
        Ok(Some(
            s.images
                .get(reference)
                .cloned()
                .unwrap_or_else(|| format!("id:{reference}")),
        ))
    }
    async fn pull_image(&self, reference: &str) -> Result<(), DockerError> {
        self.log(format!("pull_image {reference}"));
        if self.fail_pull.load(Ordering::SeqCst) {
            return Err(DockerError::Other("unauthorized".into()));
        }
        self.state
            .lock()
            .unwrap()
            .missing_images
            .retain(|m| m != reference);
        Ok(())
    }
    async fn create_container(&self, spec: &ContainerSpec) -> Result<String, DockerError> {
        self.log(format!("create_container {}", spec.name));
        // Give other tasks a chance to run. This exposes races.
        tokio::time::sleep(Duration::from_millis(5)).await;
        let mut s = self.state.lock().unwrap();
        if s.containers.contains_key(&spec.name) {
            return Err(DockerError::Conflict("name in use".into()));
        }
        s.next_id += 1;
        let id = format!("cid{}", s.next_id);
        let info = ContainerInfo {
            id: id.clone(),
            name: spec.name.clone(),
            image: spec.image.clone(),
            image_id: s
                .images
                .get(&spec.image)
                .cloned()
                .unwrap_or_else(|| format!("id:{}", spec.image)),
            labels: spec.labels.clone(),
            env: spec.env.clone(),
            running: false,
            ws_mount: spec
                .binds
                .iter()
                .find_map(|b| b.strip_suffix(":/ws"))
                .map(|src| {
                    if src.starts_with('/') {
                        WsMount::Folder(src.to_owned())
                    } else {
                        WsMount::Volume(src.to_owned())
                    }
                }),
        };
        s.containers.insert(spec.name.clone(), (info, spec.clone()));
        Ok(id)
    }
    async fn inspect_container(
        &self,
        name_or_id: &str,
    ) -> Result<Option<ContainerInfo>, DockerError> {
        let s = self.state.lock().unwrap();
        Ok(s.containers
            .values()
            .find(|(c, _)| c.name == name_or_id || c.id == name_or_id)
            .map(|(c, _)| c.clone()))
    }
    async fn list_containers(&self, labels: &Labels) -> Result<Vec<ContainerInfo>, DockerError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(DockerError::Unavailable("down".into()));
        }
        let s = self.state.lock().unwrap();
        // A list call does not return the env.
        Ok(s.containers
            .values()
            .filter(|(c, _)| matches(&c.labels, labels))
            .map(|(c, _)| ContainerInfo {
                env: Vec::new(),
                ws_mount: None,
                ..c.clone()
            })
            .collect())
    }
    async fn start_container(&self, id: &str) -> Result<(), DockerError> {
        self.log(format!("start_container {id}"));
        if self.fail_start.load(Ordering::SeqCst) {
            return Err(DockerError::Other("cannot start".into()));
        }
        let mut s = self.state.lock().unwrap();
        for (c, _) in s.containers.values_mut() {
            if c.id == id {
                c.running = true;
                return Ok(());
            }
        }
        Err(DockerError::NotFound)
    }
    async fn stop_container(&self, id: &str, timeout_secs: u64) -> Result<(), DockerError> {
        self.log(format!("stop_container {id} {timeout_secs}"));
        if self.fail_stop.load(Ordering::SeqCst) {
            return Err(DockerError::Unavailable("lost".into()));
        }
        let mut s = self.state.lock().unwrap();
        for (c, _) in s.containers.values_mut() {
            if c.id == id {
                c.running = false;
                return Ok(());
            }
        }
        Err(DockerError::NotFound)
    }
    async fn run_helper(&self, spec: &HelperSpec) -> Result<HelperResult, DockerError> {
        self.log(format!("run_helper {}", spec.name));
        let mut s = self.state.lock().unwrap();
        s.helpers.push(spec.clone());
        if s.helper_error {
            return Err(DockerError::Other("cannot run the helper".into()));
        }
        let exit_code = if s.helper_exits.is_empty() {
            0
        } else {
            s.helper_exits.remove(0)
        };
        Ok(HelperResult {
            exit_code,
            output: format!("helper output {exit_code}"),
        })
    }
    async fn remove_container(&self, id: &str) -> Result<(), DockerError> {
        self.log(format!("remove_container {id}"));
        let mut s = self.state.lock().unwrap();
        let name = s
            .containers
            .iter()
            .find(|(_, (c, _))| c.id == id)
            .map(|(n, _)| n.clone());
        match name {
            Some(n) => {
                s.containers.remove(&n);
                Ok(())
            }
            None => Err(DockerError::NotFound),
        }
    }
}

/// A health check that fails the first `fail_times` calls.
#[derive(Default)]
struct FakeHealth {
    fail_times: AtomicUsize,
    calls: AtomicUsize,
    always_fail: AtomicBool,
}

#[async_trait]
impl RunnerHealth for FakeHealth {
    async fn check(&self, _host: &str, _port: u16) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.always_fail.load(Ordering::SeqCst) {
            return Err("refused".into());
        }
        let left = self.fail_times.load(Ordering::SeqCst);
        if left > 0 {
            self.fail_times.store(left - 1, Ordering::SeqCst);
            return Err("not ready".into());
        }
        Ok(())
    }
}

struct Env {
    db: Db,
    docker: Arc<FakeDocker>,
    health: Arc<FakeHealth>,
    rt: Arc<WorkspaceRuntime>,
    user: String,
}

fn config() -> DockerConfig {
    DockerConfig {
        health_timeout_secs: 1,
        health_interval_ms: 100,
        ..Default::default()
    }
}

async fn env_with(config: DockerConfig) -> Env {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let user = db
        .upsert_user_from_oidc(OidcLogin {
            issuer: "i".into(),
            sub: "s".into(),
            email: None,
            display_name: None,
            is_admin: false,
        })
        .await
        .unwrap();
    let docker = Arc::new(FakeDocker::default());
    let health = Arc::new(FakeHealth::default());
    let rt = Arc::new(
        WorkspaceRuntime::new(db.clone(), docker.clone(), health.clone(), config).unwrap(),
    );
    Env {
        db,
        docker,
        health,
        rt,
        user: user.id,
    }
}

async fn env() -> Env {
    env_with(config()).await
}

impl Env {
    async fn workspace(&self, slug: &str) -> String {
        self.db
            .create_workspace(NewWorkspace {
                slug: slug.into(),
                name: slug.into(),
                owner_id: self.user.clone(),
                runner_image: None,
            })
            .await
            .unwrap()
            .id
    }
    async fn state(&self, id: &str) -> (String, Option<String>) {
        let w = self.db.get_workspace(id).await.unwrap().unwrap();
        (w.runner_state, w.runner_container_id)
    }
    async fn set_state(&self, id: &str, state: &str) {
        self.db
            .update_workspace(
                id,
                UpdateWorkspace {
                    runner_state: Some(state.into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    /// A second runtime on the same db and docker, as after a server restart.
    fn restarted(&self) -> WorkspaceRuntime {
        WorkspaceRuntime::new(
            self.db.clone(),
            self.docker.clone(),
            self.health.clone(),
            config(),
        )
        .unwrap()
    }
}

#[tokio::test]
async fn ensure_running_creates_the_container_with_the_expected_spec() {
    let e = env().await;
    let id = e.workspace("a").await;
    let ep = e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(ep.url, format!("ws://perry-ws-{id}:7070"));
    assert_eq!(ep.token.len(), 64);

    let (info, spec) = e.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert!(info.running);
    assert!(spec.privileged);
    assert_eq!(spec.image, "perry-workspace:dev");
    assert_eq!(spec.network, "perry-net");
    assert_eq!(spec.network_alias, format!("perry-ws-{id}"));
    assert_eq!(spec.stop_timeout_secs, 45);
    assert_eq!(
        spec.binds,
        vec![
            format!("perry-ws-{id}-data:/ws"),
            format!("perry-ws-{id}-docker:/var/lib/docker")
        ]
    );
    assert!(
        spec.env
            .contains(&format!("PERRY_RUNNER_TOKEN={}", ep.token))
    );
    assert_eq!(spec.labels["perry.managed"], "true");
    assert_eq!(spec.labels["perry.workspace"], id);
    assert_eq!(spec.labels["perry.kind"], "runner");
    {
        let s = e.docker.state.lock().unwrap();
        assert_eq!(s.networks, vec!["perry-net"]);
        assert_eq!(s.volumes.len(), 2);
        assert_eq!(
            s.volumes[&format!("perry-ws-{id}-data")].labels["perry.kind"],
            "data"
        );
        assert_eq!(
            s.volumes[&format!("perry-ws-{id}-docker")].labels["perry.kind"],
            "docker"
        );
    }

    let ws = e.db.get_workspace(&id).await.unwrap().unwrap();
    assert_eq!(ws.runner_state, "running");
    assert_eq!(ws.runner_container_id.as_deref(), Some(info.id.as_str()));
    assert_eq!(ws.runner_image.as_deref(), Some("perry-workspace:dev"));
}

#[tokio::test]
async fn token_is_stored_encrypted_and_survives_a_restart() {
    let e = env().await;
    let id = e.workspace("a").await;
    let ep = e.rt.ensure_running(&id).await.unwrap();
    let stored =
        e.db.get_secret_value(SecretScope::Workspace, Some(&id), "perry.runner_token")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(stored, ep.token.as_bytes());

    let rt2 = e.restarted();
    assert_eq!(rt2.runner_endpoint(&id).await.unwrap(), ep);
    assert_eq!(rt2.ensure_running(&id).await.unwrap(), ep);
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn each_workspace_gets_its_own_token() {
    let e = env().await;
    let a = e.workspace("a").await;
    let b = e.workspace("b").await;
    let ta = e.rt.ensure_running(&a).await.unwrap().token;
    let tb = e.rt.ensure_running(&b).await.unwrap().token;
    assert_ne!(ta, tb);
}

#[tokio::test]
async fn debug_output_hides_the_token() {
    let e = env().await;
    let id = e.workspace("a").await;
    let ep = e.rt.ensure_running(&id).await.unwrap();
    assert!(!format!("{ep:?}").contains(&ep.token));
    let (_, spec) = e.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert!(!format!("{spec:?}").contains(&ep.token));
}

#[tokio::test]
async fn ensure_running_twice_is_idempotent() {
    let e = env().await;
    let id = e.workspace("a").await;
    let a = e.rt.ensure_running(&id).await.unwrap();
    let b = e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(e.docker.count("create_container"), 1);
    assert_eq!(e.docker.count("start_container"), 1);
}

#[tokio::test]
async fn concurrent_ensure_running_creates_one_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    let (a, b, c) = tokio::join!(
        e.rt.ensure_running(&id),
        e.rt.ensure_running(&id),
        e.rt.ensure_running(&id)
    );
    let (a, b, c) = (a.unwrap(), b.unwrap(), c.unwrap());
    assert_eq!(a, b);
    assert_eq!(b, c);
    assert_eq!(e.docker.count("create_container"), 1);
    assert_eq!(e.docker.count("start_container"), 1);
}

#[tokio::test]
async fn ensure_running_waits_for_the_health_check() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.health.fail_times.store(3, Ordering::SeqCst);
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.health.calls.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn health_timeout_sets_state_error() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.health.always_fail.store(true, Ordering::SeqCst);
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Unhealthy(_)), "{err}");
    assert_eq!(e.state(&id).await.0, "error");
    // The container stays. A later call can succeed without a second create.
    e.health.always_fail.store(false, Ordering::SeqCst);
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.state(&id).await.0, "running");
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn start_failure_sets_state_error() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.docker.fail_start.store(true, Ordering::SeqCst);
    assert!(e.rt.ensure_running(&id).await.is_err());
    assert_eq!(e.state(&id).await.0, "error");
}

#[tokio::test]
async fn ensure_running_restarts_a_stopped_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    assert!(
        !e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
    e.rt.ensure_running(&id).await.unwrap();
    assert!(
        e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn ensure_running_recreates_a_missing_container_and_keeps_the_token() {
    let e = env().await;
    let id = e.workspace("a").await;
    let ep = e.rt.ensure_running(&id).await.unwrap();
    e.docker.state.lock().unwrap().containers.clear();
    let ep2 = e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(ep, ep2);
    assert_eq!(e.docker.count("create_container"), 2);
}

#[tokio::test]
async fn existing_container_without_stored_token_is_an_error() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.db.delete_secret(SecretScope::Workspace, Some(&id), "perry.runner_token")
        .await
        .unwrap();
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::TokenMissing), "{err}");
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn token_that_differs_from_the_container_is_an_error() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.db.put_secret(
        SecretScope::Workspace,
        Some(&id),
        "perry.runner_token",
        b"other",
    )
    .await
    .unwrap();
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::TokenMismatch), "{err}");
}

#[tokio::test]
async fn container_with_foreign_labels_is_not_adopted_or_removed() {
    let e = env().await;
    let id = e.workspace("a").await;
    let name = format!("perry-ws-{id}");
    e.docker
        .create_container(&ContainerSpec {
            name: name.clone(),
            image: "x".into(),
            env: vec![],
            labels: Labels::new(),
            network: "n".into(),
            network_alias: name.clone(),
            binds: vec![],
            privileged: false,
            stop_timeout_secs: 1,
            restart_unless_stopped: false,
            command: Vec::new(),
            auto_remove: false,
            limits: Default::default(),
        })
        .await
        .unwrap();
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Conflict(_)), "{err}");
    assert!(e.rt.remove(&id).await.is_err());
    assert!(e.docker.container(&name).is_some());
}

#[tokio::test]
async fn unknown_and_archived_workspaces_do_not_start() {
    let e = env().await;
    assert!(matches!(
        e.rt.ensure_running("nope").await.unwrap_err(),
        RuntimeError::WorkspaceNotFound
    ));
    let id = e.workspace("a").await;
    e.db.archive_workspace(&id).await.unwrap();
    assert!(matches!(
        e.rt.ensure_running(&id).await.unwrap_err(),
        RuntimeError::Archived
    ));
    assert_eq!(e.docker.count("create_container"), 0);
}

#[tokio::test]
async fn stop_keeps_volumes_and_uses_the_configured_timeout() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    assert_eq!(e.docker.count("stop_container cid1 45"), 1);
    assert_eq!(e.docker.state.lock().unwrap().volumes.len(), 2);
    let (state, cid) = e.state(&id).await;
    assert_eq!(state, "stopped");
    assert_eq!(cid.as_deref(), Some("cid1"));
    // A second stop is fine and does not call Docker stop again.
    e.rt.stop(&id).await.unwrap();
    assert_eq!(e.docker.count("stop_container"), 1);
}

#[tokio::test]
async fn stop_without_container_is_fine() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.stop(&id).await.unwrap();
    assert_eq!(e.state(&id).await, ("none".to_owned(), None));
}

#[tokio::test]
async fn remove_deletes_container_volumes_and_token() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.remove(&id).await.unwrap();
    {
        let s = e.docker.state.lock().unwrap();
        assert!(s.containers.is_empty());
        assert!(s.volumes.is_empty());
    }
    assert!(
        e.db.get_secret_value(SecretScope::Workspace, Some(&id), "perry.runner_token")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(e.state(&id).await, ("none".to_owned(), None));
    // Idempotent. Also works after the row is gone.
    e.rt.remove(&id).await.unwrap();
    e.db.delete_workspace(&id).await.unwrap();
    e.rt.remove(&id).await.unwrap();
}

#[tokio::test]
async fn remove_works_when_the_row_is_already_deleted() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.db.delete_workspace(&id).await.unwrap();
    e.rt.remove(&id).await.unwrap();
    let s = e.docker.state.lock().unwrap();
    assert!(s.containers.is_empty() && s.volumes.is_empty());
}

#[tokio::test]
async fn stop_and_ensure_running_are_serialized() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let (a, b) = tokio::join!(e.rt.stop(&id), e.rt.ensure_running(&id));
    a.unwrap();
    b.unwrap();
    // Each call ran to its end. The last one (ensure_running) leaves it running.
    assert_eq!(e.state(&id).await.0, "running");
    assert!(
        e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
}

#[tokio::test]
async fn reconcile_starts_workspaces_that_should_run() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // The container died while the server was down.
    e.docker.set_running(&format!("perry-ws-{id}"), false);
    let rt2 = e.restarted();
    let report = rt2.reconcile().await.unwrap();
    assert_eq!(report.running, vec![id.clone()]);
    assert!(
        e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn reconcile_keeps_a_running_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.running, vec![id]);
    assert_eq!(e.docker.count("start_container"), 1);
    assert_eq!(e.docker.count("stop_container"), 0);
}

#[tokio::test]
async fn reconcile_recreates_a_missing_container_for_state_running() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.state.lock().unwrap().containers.clear();
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.running, vec![id.clone()]);
    assert_eq!(e.docker.count("create_container"), 2);
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn reconcile_does_not_start_stopped_or_new_workspaces() {
    let e = env().await;
    let stopped = e.workspace("a").await;
    let fresh = e.workspace("b").await;
    e.rt.ensure_running(&stopped).await.unwrap();
    e.rt.stop(&stopped).await.unwrap();
    let report = e.restarted().reconcile().await.unwrap();
    assert!(report.running.is_empty());
    assert_eq!(report.stopped, vec![stopped.clone()]);
    assert!(
        !e.docker
            .container(&format!("perry-ws-{stopped}"))
            .unwrap()
            .0
            .running
    );
    assert!(e.docker.container(&format!("perry-ws-{fresh}")).is_none());
    assert_eq!(e.state(&fresh).await.0, "none");
}

#[tokio::test]
async fn reconcile_stops_a_container_that_runs_in_state_stopped() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // The server stopped before it wrote the end of a stop.
    e.set_state(&id, "stopping").await;
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.stopped, vec![id.clone()]);
    assert!(
        !e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
    assert_eq!(e.state(&id).await.0, "stopped");
}

#[tokio::test]
async fn reconcile_stops_archived_workspaces_and_keeps_volumes() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.db.archive_workspace(&id).await.unwrap();
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.stopped, vec![id.clone()]);
    assert!(
        !e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
    assert_eq!(e.docker.state.lock().unwrap().volumes.len(), 2);
}

#[tokio::test]
async fn reconcile_retries_workspaces_in_state_error() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.docker.fail_start.store(true, Ordering::SeqCst);
    assert!(e.rt.ensure_running(&id).await.is_err());
    e.docker.fail_start.store(false, Ordering::SeqCst);
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.running, vec![id.clone()]);
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn reconcile_reports_failures_and_goes_on() {
    let e = env().await;
    let bad = e.workspace("a").await;
    let good = e.workspace("b").await;
    e.rt.ensure_running(&bad).await.unwrap();
    e.rt.ensure_running(&good).await.unwrap();
    e.db.delete_secret(SecretScope::Workspace, Some(&bad), "perry.runner_token")
        .await
        .unwrap();
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.running, vec![good]);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, bad);
    assert_eq!(e.state(&bad).await.0, "error");
}

#[tokio::test]
async fn reconcile_reports_orphans_and_does_not_remove_them() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // A workspace whose row is gone but whose resources stay.
    let gone = e.workspace("b").await;
    e.rt.ensure_running(&gone).await.unwrap();
    e.db.delete_workspace(&gone).await.unwrap();
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.orphan_containers, vec![format!("perry-ws-{gone}")]);
    let mut vols = report.orphan_volumes.clone();
    vols.sort();
    assert_eq!(
        vols,
        vec![
            format!("perry-ws-{gone}-data"),
            format!("perry-ws-{gone}-docker")
        ]
    );
    assert!(e.docker.container(&format!("perry-ws-{gone}")).is_some());
}

#[tokio::test]
async fn reconcile_with_docker_down_changes_no_state() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.down.store(true, Ordering::SeqCst);
    let err = e.restarted().reconcile().await.unwrap_err();
    assert!(matches!(
        err,
        RuntimeError::Docker(DockerError::Unavailable(_))
    ));
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn reconcile_creates_the_network() {
    let e = env().await;
    e.rt.reconcile().await.unwrap();
    assert_eq!(e.docker.state.lock().unwrap().networks, vec!["perry-net"]);
}

const LIMIT: Duration = Duration::from_millis(300);

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

#[tokio::test]
async fn idle_stop_is_off_by_default() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    pause(50).await;
    assert!(e.rt.stop_idle().await.unwrap().is_empty());
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn idle_stop_stops_after_the_timeout() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    assert!(e.rt.stop_idle_after(LIMIT).await.unwrap().is_empty());
    pause(350).await;
    assert_eq!(e.rt.stop_idle_after(LIMIT).await.unwrap(), vec![id.clone()]);
    assert_eq!(e.state(&id).await.0, "stopped");
}

#[tokio::test]
async fn activity_resets_the_idle_timer() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    pause(200).await;
    e.rt.record_activity(&id);
    pause(200).await;
    assert!(e.rt.stop_idle_after(LIMIT).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_activity_guard_blocks_idle_stop() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let guard = e.rt.activity_guard(&id);
    pause(350).await;
    assert!(e.rt.stop_idle_after(LIMIT).await.unwrap().is_empty());
    drop(guard);
    // The idle time starts at the drop.
    assert!(e.rt.stop_idle_after(LIMIT).await.unwrap().is_empty());
    pause(350).await;
    assert_eq!(e.rt.stop_idle_after(LIMIT).await.unwrap(), vec![id]);
}

#[tokio::test]
async fn idle_clock_starts_at_the_first_check_after_a_restart() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // A new runtime has no activity record. It must not stop the workspace at once.
    let rt2 = e.restarted();
    pause(350).await;
    assert!(rt2.stop_idle_after(LIMIT).await.unwrap().is_empty());
    pause(350).await;
    assert_eq!(rt2.stop_idle_after(LIMIT).await.unwrap(), vec![id]);
}

#[tokio::test]
async fn idle_stop_only_looks_at_running_workspaces() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    pause(350).await;
    assert!(e.rt.stop_idle_after(LIMIT).await.unwrap().is_empty());
    assert_eq!(e.docker.count("stop_container"), 1);
}

#[tokio::test]
async fn a_zero_guard_cap_is_rejected_and_the_default_is_six_hours() {
    let e = env().await;
    let r = WorkspaceRuntime::new(
        e.db.clone(),
        e.docker.clone(),
        e.health.clone(),
        DockerConfig {
            session_guard_max_quiet_secs: 0,
            ..config()
        },
    );
    assert!(matches!(r, Err(RuntimeError::InvalidConfig(_))));
    assert_eq!(DockerConfig::default().session_guard_max_quiet_secs, 21600);
    let c: DockerConfig = toml::from_str("session_guard_max_quiet_secs = 60").unwrap();
    assert_eq!(c.session_guard_max_quiet_secs, 60);
}

#[tokio::test]
async fn a_short_stop_timeout_is_rejected() {
    let e = env().await;
    let r = WorkspaceRuntime::new(
        e.db.clone(),
        e.docker.clone(),
        e.health.clone(),
        DockerConfig {
            stop_timeout_secs: 10,
            ..config()
        },
    );
    assert!(matches!(r, Err(RuntimeError::InvalidConfig(_))));
}

#[test]
fn runner_state_text_round_trips() {
    for s in [
        RunnerState::None,
        RunnerState::Starting,
        RunnerState::Running,
        RunnerState::Stopping,
        RunnerState::Stopped,
        RunnerState::Removing,
        RunnerState::Error,
    ] {
        assert_eq!(RunnerState::parse(s.as_str()), Some(s));
    }
    assert_eq!(RunnerState::parse("bogus"), None);
}

#[test]
fn names_follow_the_design() {
    assert_eq!(container_name("x"), "perry-ws-x");
    assert_eq!(data_volume_name("x"), "perry-ws-x-data");
    assert_eq!(docker_volume_name("x"), "perry-ws-x-docker");
}

fn foreign_volume(name: &str) -> VolumeSpec {
    VolumeSpec {
        name: name.to_owned(),
        labels: Labels::from([("app".to_owned(), "other".to_owned())]),
    }
}

#[tokio::test]
async fn a_foreign_volume_is_not_mounted() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.docker
        .create_volume(&foreign_volume(&format!("perry-ws-{id}-data")))
        .await
        .unwrap();
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Conflict(_)), "{err}");
    assert_eq!(e.docker.count("create_container"), 0);
}

#[tokio::test]
async fn a_foreign_volume_is_not_removed() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.docker
        .create_volume(&foreign_volume(&format!("perry-ws-{id}-docker")))
        .await
        .unwrap();
    let err = e.rt.remove(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Conflict(_)), "{err}");
    assert_eq!(e.docker.count("remove_volume"), 0);
}

#[tokio::test]
async fn a_failed_stop_keeps_state_stopping_and_reconcile_stops_again() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.fail_stop.store(true, Ordering::SeqCst);
    assert!(e.rt.stop(&id).await.is_err());
    assert_eq!(e.state(&id).await.0, "stopping");
    e.docker.fail_stop.store(false, Ordering::SeqCst);
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.stopped, vec![id.clone()]);
    assert_eq!(e.state(&id).await.0, "stopped");
    assert!(
        !e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
}

#[tokio::test]
async fn reconcile_finishes_an_interrupted_removal() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.set_state(&id, "removing").await;
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.removed, vec![id.clone()]);
    {
        let s = e.docker.state.lock().unwrap();
        assert!(s.containers.is_empty() && s.volumes.is_empty());
    }
    assert_eq!(e.state(&id).await, ("none".to_owned(), None));
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_reconciles() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let (report, handle) = e.rt.startup().await.unwrap();
    assert_eq!(report.running, vec![id]);
    assert!(handle.is_none());
}

#[tokio::test]
async fn running_workspaces_lists_only_running_containers() {
    let e = env().await;
    let a = e.workspace("a").await;
    let b = e.workspace("b").await;
    e.rt.ensure_running(&a).await.unwrap();
    e.rt.ensure_running(&b).await.unwrap();
    e.rt.stop(&b).await.unwrap();
    assert_eq!(e.rt.running_workspaces().await, vec![a]);
}

// ---- image change and recreate ----

#[tokio::test]
async fn a_stopped_container_with_an_old_image_is_created_again() {
    let e = env().await;
    let id = e.workspace("a").await;
    let ep = e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    let name = format!("perry-ws-{id}");
    let old_cid = e.docker.container(&name).unwrap().0.id;

    // The tag points to a new build.
    e.docker.set_image("perry-workspace:dev", "id:new");
    let ep2 = e.rt.ensure_running(&id).await.unwrap();

    let (info, _) = e.docker.container(&name).unwrap();
    assert_ne!(info.id, old_cid, "a new container");
    assert_eq!(info.image_id, "id:new");
    assert!(info.running);
    // The token stays, and the volumes are not touched.
    assert_eq!(ep.token, ep2.token);
    assert_eq!(e.docker.count("remove_container"), 1);
    assert_eq!(e.docker.count("remove_volume"), 0);
    assert_eq!(e.docker.count("create_volume"), 2);
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn an_unchanged_image_keeps_the_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("create_container"), 1);
    assert_eq!(e.docker.count("remove_container"), 0);
}

#[tokio::test]
async fn a_running_container_with_an_old_image_is_not_replaced() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.set_image("perry-workspace:dev", "id:new");
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn the_image_check_says_true_false_or_unknown() {
    let e = env().await;
    let id = e.workspace("a").await;
    // No container: unknown.
    assert_eq!(e.rt.runner_image_outdated(&id).await, None);
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.rt.runner_image_outdated(&id).await, Some(false));
    // A new build of the tag.
    e.docker.set_image("perry-workspace:dev", "id:new");
    assert_eq!(e.rt.runner_image_outdated(&id).await, Some(true));
    // The image is gone: unknown, never "current".
    e.docker.remove_image("perry-workspace:dev");
    assert_eq!(e.rt.runner_image_outdated(&id).await, None);
}

#[tokio::test]
async fn a_missing_image_keeps_the_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    e.docker.remove_image("perry-workspace:dev");
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn a_changed_image_config_is_detected_by_id_not_by_tag() {
    // The tag in the config is the same, only the ID differs. A second runtime with another
    // tag whose image ID is the same does not replace the container.
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    e.docker
        .set_image("perry-workspace:other", "id:perry-workspace:dev");
    let rt = WorkspaceRuntime::new(
        e.db.clone(),
        e.docker.clone(),
        e.health.clone(),
        DockerConfig {
            workspace_image: "perry-workspace:other".into(),
            ..config()
        },
    )
    .unwrap();
    rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("remove_container"), 0);
}

#[tokio::test]
async fn a_failed_start_after_the_replacement_keeps_the_volumes() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    e.docker.set_image("perry-workspace:dev", "id:new");
    e.docker.fail_start.store(true, Ordering::SeqCst);
    assert!(e.rt.ensure_running(&id).await.is_err());
    assert_eq!(e.state(&id).await.0, "error");
    assert_eq!(e.docker.count("remove_volume"), 0);
    // The next start works.
    e.docker.fail_start.store(false, Ordering::SeqCst);
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn recreate_replaces_a_running_container_and_keeps_the_volumes() {
    let e = env().await;
    let id = e.workspace("a").await;
    let ep = e.rt.ensure_running(&id).await.unwrap();
    let name = format!("perry-ws-{id}");
    let old_cid = e.docker.container(&name).unwrap().0.id;
    e.docker.set_image("perry-workspace:dev", "id:new");

    let ep2 = e.rt.recreate(&id).await.unwrap().expect("runs again");
    let (info, _) = e.docker.container(&name).unwrap();
    assert_ne!(info.id, old_cid);
    assert_eq!(info.image_id, "id:new");
    assert!(info.running);
    assert_eq!(ep.token, ep2.token);
    assert_eq!(e.docker.count("stop_container"), 1);
    assert_eq!(e.docker.count("remove_volume"), 0);
    assert_eq!(e.state(&id).await.0, "running");
    let ws = e.db.get_workspace(&id).await.unwrap().unwrap();
    assert_eq!(ws.runner_container_id.as_deref(), Some(info.id.as_str()));
}

#[tokio::test]
async fn recreate_keeps_a_stopped_runner_stopped() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    assert!(e.rt.recreate(&id).await.unwrap().is_none());
    assert!(e.docker.names().is_empty());
    assert_eq!(e.state(&id).await.0, "stopped");
    assert_eq!(e.docker.count("remove_volume"), 0);
    // The next start creates the container with the same volumes and token.
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.names().len(), 1);
}

#[tokio::test]
async fn recreate_without_a_container_or_for_an_archived_workspace() {
    let e = env().await;
    let id = e.workspace("a").await;
    assert!(e.rt.recreate(&id).await.unwrap().is_none());
    assert_eq!(e.docker.count("create_container"), 0);
    assert!(matches!(
        e.rt.recreate("missing").await.unwrap_err(),
        RuntimeError::WorkspaceNotFound
    ));
    e.db.archive_workspace(&id).await.unwrap();
    assert!(matches!(
        e.rt.recreate(&id).await.unwrap_err(),
        RuntimeError::Archived
    ));
}

#[tokio::test]
async fn recreate_failures_keep_the_data() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // The stop fails: the container stays, nothing is removed.
    e.docker.fail_stop.store(true, Ordering::SeqCst);
    assert!(e.rt.recreate(&id).await.is_err());
    assert_eq!(e.docker.count("remove_container"), 0);
    e.docker.fail_stop.store(false, Ordering::SeqCst);
    // The start fails: the state is `error`, the volumes stay.
    e.docker.fail_start.store(true, Ordering::SeqCst);
    assert!(e.rt.recreate(&id).await.is_err());
    assert_eq!(e.state(&id).await.0, "error");
    assert_eq!(e.docker.count("remove_volume"), 0);
}

#[tokio::test]
async fn recreate_does_not_touch_a_foreign_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    let name = format!("perry-ws-{id}");
    {
        let mut s = e.docker.state.lock().unwrap();
        let info = ContainerInfo {
            id: "foreign".into(),
            name: name.clone(),
            image: "x".into(),
            image_id: "id:x".into(),
            labels: Labels::new(),
            env: vec![],
            running: true,
            ws_mount: None,
        };
        let spec = ContainerSpec {
            name: name.clone(),
            image: "x".into(),
            env: vec![],
            labels: Labels::new(),
            network: "n".into(),
            network_alias: name.clone(),
            binds: vec![],
            privileged: false,
            stop_timeout_secs: 1,
            restart_unless_stopped: false,
            command: Vec::new(),
            auto_remove: false,
            limits: Default::default(),
        };
        s.containers.insert(name.clone(), (info, spec));
    }
    assert!(matches!(
        e.rt.recreate(&id).await.unwrap_err(),
        RuntimeError::Conflict(_)
    ));
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("stop_container"), 0);
}

// ---- orphan clean-up ----

/// A workspace ID that has no row.
const GHOST: &str = "01900000-0000-7000-8000-0000000000aa";
const GHOST2: &str = "01900000-0000-7000-8000-0000000000bb";

fn labels_of(ws: &str, kind: &str) -> Labels {
    Labels::from([
        ("perry.managed".to_owned(), "true".to_owned()),
        ("perry.workspace".to_owned(), ws.to_owned()),
        ("perry.kind".to_owned(), kind.to_owned()),
    ])
}

impl FakeDocker {
    async fn add_container(&self, name: &str, labels: Labels, running: bool) {
        let spec = ContainerSpec {
            name: name.to_owned(),
            image: "perry-workspace:dev".into(),
            env: vec![],
            labels,
            network: "perry-net".into(),
            network_alias: name.to_owned(),
            binds: vec![],
            privileged: true,
            stop_timeout_secs: 45,
            restart_unless_stopped: false,
            command: Vec::new(),
            auto_remove: false,
            limits: Default::default(),
        };
        let id = self.create_container(&spec).await.unwrap();
        if running {
            self.start_container(&id).await.unwrap();
        }
    }
    async fn add_volume(&self, name: &str, labels: Labels) {
        self.create_volume(&VolumeSpec {
            name: name.to_owned(),
            labels,
        })
        .await
        .unwrap();
    }
    fn mark_in_use(&self, name: &str) {
        self.state
            .lock()
            .unwrap()
            .volumes_in_use
            .push(name.to_owned());
    }
    fn volume_names(&self) -> Vec<String> {
        self.state.lock().unwrap().volumes.keys().cloned().collect()
    }
}

/// Orphan resources of the workspace `ws`: a running container and the two volumes.
async fn add_orphans(e: &Env, ws: &str) {
    e.docker
        .add_container(&format!("perry-ws-{ws}"), labels_of(ws, "runner"), true)
        .await;
    e.docker
        .add_volume(&format!("perry-ws-{ws}-data"), labels_of(ws, "data"))
        .await;
    e.docker
        .add_volume(&format!("perry-ws-{ws}-docker"), labels_of(ws, "docker"))
        .await;
}

#[tokio::test]
async fn a_dry_run_reports_the_orphans_and_changes_nothing() {
    let e = env().await;
    add_orphans(&e, GHOST).await;
    let report = cleanup_orphans(&e.db, e.docker.as_ref(), false, false)
        .await
        .unwrap();
    assert_eq!(report.items.len(), 3);
    assert!(
        report
            .items
            .iter()
            .all(|i| i.outcome == CleanupOutcome::Found)
    );
    // Containers come first.
    assert_eq!(report.items[0].kind, ResourceKind::Container);
    assert_eq!(e.docker.count("stop_container"), 0);
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("remove_volume"), 0);
    assert_eq!(e.docker.names().len(), 1);
    assert_eq!(e.docker.volume_names().len(), 2);
}

#[tokio::test]
async fn apply_removes_the_orphans_and_keeps_live_workspaces() {
    let e = env().await;
    let live = e.workspace("live").await;
    e.rt.ensure_running(&live).await.unwrap();
    add_orphans(&e, GHOST).await;
    add_orphans(&e, GHOST2).await;

    let report = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap();
    assert_eq!(report.items.len(), 6);
    assert!(
        report
            .items
            .iter()
            .all(|i| i.outcome == CleanupOutcome::Removed)
    );
    assert!(!report.has_failures());
    // The orphan containers were running. They were stopped first.
    assert_eq!(e.docker.count("stop_container"), 2);
    // Only the live workspace is left.
    assert_eq!(e.docker.names(), vec![format!("perry-ws-{live}")]);
    assert_eq!(
        e.docker.volume_names(),
        vec![
            format!("perry-ws-{live}-data"),
            format!("perry-ws-{live}-docker")
        ]
    );
    assert!(
        e.docker
            .container(&format!("perry-ws-{live}"))
            .unwrap()
            .0
            .running
    );
    // An archived workspace has a row. Its resources are not orphans.
    e.db.archive_workspace(&live).await.unwrap();
    let again = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap();
    assert!(again.items.is_empty());
}

#[tokio::test]
async fn resources_with_foreign_or_bad_labels_are_skipped() {
    let e = env().await;
    // Managed, but no workspace label.
    let mut no_ws = labels_of(GHOST, "data");
    no_ws.remove("perry.workspace");
    e.docker.add_volume("no-ws", no_ws).await;
    // The workspace label is not an ID.
    e.docker
        .add_volume("bad-id", labels_of("not-an-id", "data"))
        .await;
    // The kind does not fit.
    e.docker
        .add_container(
            &format!("perry-ws-{GHOST}"),
            labels_of(GHOST, "data"),
            false,
        )
        .await;
    // The name is not the name of Perry for this workspace.
    e.docker
        .add_volume("my-own-volume", labels_of(GHOST, "data"))
        .await;
    e.docker
        .add_volume(&format!("perry-ws-{GHOST}-data"), labels_of(GHOST2, "data"))
        .await;
    // A resource without the managed label is not listed at all.
    let mut foreign = labels_of(GHOST, "data");
    foreign.remove("perry.managed");
    e.docker.add_volume("foreign", foreign).await;

    let report = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap();
    assert_eq!(report.items.len(), 5);
    assert!(
        report
            .items
            .iter()
            .all(|i| matches!(i.outcome, CleanupOutcome::Skipped(_))),
        "{report:?}"
    );
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("remove_volume"), 0);
    assert_eq!(e.docker.volume_names().len(), 5);
}

#[tokio::test]
async fn a_volume_in_use_is_not_removed_and_others_go_on() {
    let e = env().await;
    e.workspace("live").await; // a database with a workspace
    add_orphans(&e, GHOST).await;
    add_orphans(&e, GHOST2).await;
    e.docker.mark_in_use(&format!("perry-ws-{GHOST}-data"));
    let report = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap();
    assert!(report.has_failures());
    let failed = report.with(|o| matches!(o, CleanupOutcome::Failed(_)));
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].name, format!("perry-ws-{GHOST}-data"));
    assert_eq!(report.with(|o| *o == CleanupOutcome::Removed).len(), 5);
    assert_eq!(
        e.docker.volume_names(),
        vec![format!("perry-ws-{GHOST}-data")]
    );
}

#[tokio::test]
async fn a_failed_container_stop_does_not_stop_the_run() {
    let e = env().await;
    e.workspace("live").await; // a database with a workspace
    add_orphans(&e, GHOST).await;
    e.docker.fail_stop.store(true, Ordering::SeqCst);
    let report = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap();
    let failed = report.with(|o| matches!(o, CleanupOutcome::Failed(_)));
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].kind, ResourceKind::Container);
    // The container stays. The volumes are still handled (the fake does not know "in use").
    assert_eq!(e.docker.names().len(), 1);
    assert_eq!(e.docker.count("remove_container"), 0);
}

#[tokio::test]
async fn a_list_error_stops_before_any_removal() {
    let e = env().await;
    add_orphans(&e, GHOST).await;
    e.docker.down.store(true, Ordering::SeqCst);
    let err = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Docker(_)), "{err}");
    assert_eq!(e.docker.count("stop_container"), 0);
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("remove_volume"), 0);
}

#[tokio::test]
async fn the_row_is_checked_again_before_a_removal() {
    let e = env().await;
    // A workspace row exists now for the ID of these resources.
    let live = e.workspace("live").await;
    add_orphans(&e, &live).await;
    for (kind, name) in [
        (ResourceKind::Container, format!("perry-ws-{live}")),
        (ResourceKind::Volume, format!("perry-ws-{live}-data")),
    ] {
        let outcome =
            crate::docker::cleanup::remove_one(&e.db, e.docker.as_ref(), kind, &name, &live)
                .await
                .unwrap();
        assert!(matches!(outcome, CleanupOutcome::Skipped(_)), "{name}");
    }
    assert_eq!(e.docker.count("stop_container"), 0);
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("remove_volume"), 0);
    // The full run sees the row too.
    let report = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap();
    assert!(report.items.is_empty());
}

#[tokio::test]
async fn the_labels_are_checked_again_before_a_removal() {
    let e = env().await;
    add_orphans(&e, GHOST).await;
    // The container now belongs to another workspace (labels changed after the list).
    let name = format!("perry-ws-{GHOST}");
    e.docker
        .state
        .lock()
        .unwrap()
        .containers
        .get_mut(&name)
        .unwrap()
        .0
        .labels = labels_of(GHOST2, "runner");
    let outcome = crate::docker::cleanup::remove_one(
        &e.db,
        e.docker.as_ref(),
        ResourceKind::Container,
        &name,
        GHOST,
    )
    .await
    .unwrap();
    assert!(matches!(outcome, CleanupOutcome::Skipped(_)), "{outcome:?}");
    assert_eq!(e.docker.count("remove_container"), 0);
}

#[tokio::test]
async fn an_empty_database_does_not_clean_up_unless_allowed() {
    let e = env().await;
    add_orphans(&e, GHOST).await;
    let err = cleanup_orphans(&e.db, e.docker.as_ref(), true, false)
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Conflict(_)), "{err}");
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.docker.count("remove_volume"), 0);
    // A dry run still lists them.
    let report = cleanup_orphans(&e.db, e.docker.as_ref(), false, false)
        .await
        .unwrap();
    assert_eq!(report.items.len(), 3);
    // The flag allows the removal.
    let report = cleanup_orphans(&e.db, e.docker.as_ref(), true, true)
        .await
        .unwrap();
    assert_eq!(report.with(|o| *o == CleanupOutcome::Removed).len(), 3);
}

#[tokio::test]
async fn a_failed_recreate_stop_keeps_the_intent_to_run() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.fail_stop.store(true, Ordering::SeqCst);
    assert!(e.rt.recreate(&id).await.is_err());
    // `error` means "should run", so a reconcile starts the runner again.
    assert_eq!(e.state(&id).await.0, "error");
    e.docker.fail_stop.store(false, Ordering::SeqCst);
    let report = e.rt.reconcile().await.unwrap();
    assert_eq!(report.running, vec![id.clone()]);
}

#[test]
fn the_default_workspace_image_follows_the_build() {
    use crate::docker::default_workspace_image;
    assert_eq!(
        default_workspace_image("0.0.1", false),
        "ghcr.io/ssttevee/perry-workspace:0.0.1"
    );
    assert_eq!(
        default_workspace_image("0.0.1", true),
        "perry-workspace:dev"
    );
    assert_eq!(
        default_workspace_image("0.1.0-dev", false),
        "perry-workspace:dev"
    );
    // An explicit value wins over the default.
    let c: DockerConfig = toml::from_str("workspace_image = \"x/y:1\"").unwrap();
    assert_eq!(c.workspace_image, "x/y:1");
    let c: DockerConfig = toml::from_str("").unwrap();
    assert_eq!(
        c.workspace_image,
        default_workspace_image(env!("CARGO_PKG_VERSION"), cfg!(debug_assertions))
    );
}

#[test]
fn the_old_image_key_is_an_alias_that_the_server_can_detect() {
    use crate::docker::uses_legacy_image_key;
    // The live stack keeps its old name and its local image.
    let old = "[docker]\nrunner_image = \"perry-runner:dev\"\n";
    let c: DockerConfig = toml::from_str("runner_image = \"perry-runner:dev\"").unwrap();
    assert_eq!(c.workspace_image, "perry-runner:dev");
    assert!(uses_legacy_image_key(old));
    assert!(!uses_legacy_image_key(
        "[docker]\nworkspace_image = \"a:1\"\n"
    ));
    assert!(!uses_legacy_image_key("base_url = \"x\"\n"));
    // Both keys in one file is an error.
    let both = "workspace_image = \"a:1\"\nrunner_image = \"b:1\"";
    assert!(toml::from_str::<DockerConfig>(both).is_err());
}

#[tokio::test]
async fn a_missing_runner_image_is_pulled_before_the_container_is_made() {
    let e = env().await;
    e.docker
        .state
        .lock()
        .unwrap()
        .missing_images
        .push("perry-workspace:dev".into());
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("pull_image perry-workspace:dev"), 1);
    assert!(e.docker.container(&format!("perry-ws-{id}")).is_some());
}

#[tokio::test]
async fn a_present_runner_image_is_not_pulled() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("pull_image"), 0);
}

#[tokio::test]
async fn a_failed_pull_gives_a_clear_error_and_the_error_state_then_a_retry_works() {
    let e = env().await;
    e.docker
        .state
        .lock()
        .unwrap()
        .missing_images
        .push("perry-workspace:dev".into());
    e.docker.fail_pull.store(true, Ordering::SeqCst);
    let id = e.workspace("a").await;
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("perry-workspace:dev") && text.contains("unauthorized"),
        "{text}"
    );
    assert!(e.docker.container(&format!("perry-ws-{id}")).is_none());
    assert_eq!(
        e.db.get_workspace(&id).await.unwrap().unwrap().runner_state,
        "error"
    );
    // The next start pulls again.
    e.docker.fail_pull.store(false, Ordering::SeqCst);
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("pull_image"), 2);
}

#[tokio::test]
async fn startup_survives_a_failed_pull() {
    let e = env().await;
    e.docker
        .state
        .lock()
        .unwrap()
        .missing_images
        .push("perry-workspace:dev".into());
    e.docker.fail_pull.store(true, Ordering::SeqCst);
    let (_report, handle) = e.rt.startup().await.unwrap();
    if let Some(h) = handle {
        h.abort();
    }
    assert_eq!(e.docker.count("pull_image"), 1);
}

#[tokio::test]
async fn a_workspace_container_gets_the_restart_policy_unless_stopped() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let state = e.docker.state.lock().unwrap();
    let (_, spec) = state.containers.get(&format!("perry-ws-{id}")).unwrap();
    assert!(spec.restart_unless_stopped);
}

#[tokio::test]
async fn reconcile_starts_a_container_that_stopped_on_its_own() {
    // A crash with no restart policy at work, or a stop that the server did not ask for: the
    // state in the database still says `running`, so the reconcile starts the container.
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    for (info, _) in e.docker.state.lock().unwrap().containers.values_mut() {
        info.running = false;
    }
    let report = e.restarted().reconcile().await.unwrap();
    assert_eq!(report.running, vec![id.clone()]);
    assert_eq!(e.docker.count("start_container"), 2);
    assert_eq!(e.state(&id).await.0, "running");
}

// ---- WI-111: resource limits and the image of a workspace ----

#[tokio::test]
async fn no_limit_by_default() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let (_, spec) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(spec.limits, crate::docker::ResourceLimits::default());
}

#[tokio::test]
async fn the_instance_limits_reach_the_container_spec() {
    let e = env_with(DockerConfig {
        cpus: Some(3.5),
        memory: Some("12g".into()),
        ..config()
    })
    .await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let (_, spec) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(spec.limits.nano_cpus, Some(3_500_000_000));
    assert_eq!(spec.limits.memory_bytes, Some(12 << 30));
}

#[tokio::test]
async fn a_workspace_override_wins_and_clearing_it_goes_back_to_the_instance_value() {
    let e = env_with(DockerConfig {
        cpus: Some(4.0),
        memory: Some("8g".into()),
        ..config()
    })
    .await;
    let id = e.workspace("a").await;
    e.db.update_workspace(
        &id,
        UpdateWorkspace {
            cpus_override: Some(Some(2.0)),
            memory_override: Some(Some("2g".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    e.rt.ensure_running(&id).await.unwrap();
    let (_, spec) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(spec.limits.nano_cpus, Some(2_000_000_000));
    assert_eq!(spec.limits.memory_bytes, Some(2 << 30));

    // A change takes effect at the next create. Clear the overrides and recreate.
    e.db.update_workspace(
        &id,
        UpdateWorkspace {
            cpus_override: Some(None),
            memory_override: Some(None),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (_, unchanged) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(unchanged.limits.nano_cpus, Some(2_000_000_000));
    e.rt.recreate(&id).await.unwrap();
    let (_, spec) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(spec.limits.nano_cpus, Some(4_000_000_000));
    assert_eq!(spec.limits.memory_bytes, Some(8 << 30));
}

#[test]
fn a_bad_limit_in_the_config_is_refused() {
    for cfg in [
        DockerConfig {
            cpus: Some(0.0),
            ..config()
        },
        DockerConfig {
            memory: Some("lots".into()),
            ..config()
        },
    ] {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let db = rt.block_on(async {
            Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
                .await
                .unwrap()
        });
        let err = WorkspaceRuntime::new(
            db,
            Arc::new(FakeDocker::default()),
            Arc::new(FakeHealth::default()),
            cfg,
        )
        .err()
        .expect("must fail");
        assert!(matches!(err, RuntimeError::InvalidConfig(_)), "{err}");
    }
}

#[tokio::test]
async fn the_image_override_picks_the_image_and_is_kept() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.db.update_workspace(
        &id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace-dev:dev".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    e.rt.ensure_running(&id).await.unwrap();
    let (info, _) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(info.image, "perry-workspace-dev:dev");
    let w = e.db.get_workspace(&id).await.unwrap().unwrap();
    assert_eq!(w.image_override.as_deref(), Some("perry-workspace-dev:dev"));
    assert_eq!(w.runner_image.as_deref(), Some("perry-workspace-dev:dev"));
}

#[tokio::test]
async fn a_new_image_override_is_pulled_and_replaces_a_stopped_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    e.docker.remove_image("registry/dev:1");
    e.db.update_workspace(
        &id,
        UpdateWorkspace {
            image_override: Some(Some("registry/dev:1".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(e.docker.count("pull_image registry/dev:1"), 1);
    let (info, _) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(info.image, "registry/dev:1");
}

#[tokio::test]
async fn a_failed_pull_of_an_image_override_is_an_error() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    e.docker.remove_image("registry/dev:1");
    e.docker
        .fail_pull
        .store(true, std::sync::atomic::Ordering::SeqCst);
    e.db.update_workspace(
        &id,
        UpdateWorkspace {
            image_override: Some(Some("registry/dev:1".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        e.rt.ensure_running(&id).await.unwrap_err(),
        RuntimeError::ImagePull { .. }
    ));
}

// ---- a workspace image change must not take the workspace down (WI-169) ----

async fn set_override(e: &Env, id: &str, image: &str) {
    e.db.update_workspace(
        id,
        UpdateWorkspace {
            image_override: Some(Some(image.into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_failed_pull_on_recreate_keeps_the_old_container_running() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let name = container_name(&id);
    let old = e.docker.container(&name).unwrap().0;
    e.docker.remove_image("registry/missing:1");
    e.docker.fail_pull.store(true, Ordering::SeqCst);
    set_override(&e, &id, "registry/missing:1").await;

    let err = e.rt.recreate(&id).await.unwrap_err();
    assert!(
        matches!(&err, RuntimeError::ImagePull { image, .. } if image == "registry/missing:1"),
        "{err}"
    );
    let (now, _) = e.docker.container(&name).unwrap();
    assert_eq!(now.id, old.id);
    assert!(now.running);
    assert_eq!(e.docker.count("stop_container"), 0);
    assert_eq!(e.docker.count("remove_container"), 0);
    assert_eq!(e.state(&id).await.0, "running");

    // A second failure (for example the periodic image check) changes nothing too.
    assert!(e.rt.recreate(&id).await.is_err());
    assert_eq!(e.docker.container(&name).unwrap().0.id, old.id);
    assert_eq!(e.state(&id).await.0, "running");

    // When the image can be had, the recreate works.
    e.docker.fail_pull.store(false, Ordering::SeqCst);
    e.rt.recreate(&id).await.unwrap().expect("runs again");
    let (now, _) = e.docker.container(&name).unwrap();
    assert_eq!(now.image, "registry/missing:1");
    assert!(now.running);
}

#[tokio::test]
async fn a_failed_pull_on_recreate_keeps_a_stopped_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.stop(&id).await.unwrap();
    e.docker.remove_image("registry/missing:1");
    e.docker.fail_pull.store(true, Ordering::SeqCst);
    set_override(&e, &id, "registry/missing:1").await;
    assert!(e.rt.recreate(&id).await.is_err());
    assert!(e.docker.container(&container_name(&id)).is_some());
    assert_eq!(e.state(&id).await.0, "stopped");
}

#[tokio::test]
async fn recreate_without_a_container_starts_a_runner_that_should_run() {
    let e = env().await;
    let id = e.workspace("a").await;
    // The live failure of 2026-12-04: the container is gone and the state is `error`.
    e.set_state(&id, "error").await;
    let ep = e.rt.recreate(&id).await.unwrap().expect("started");
    assert!(!ep.token.is_empty());
    let (info, _) = e.docker.container(&container_name(&id)).unwrap();
    assert!(info.running);
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn recreate_without_a_container_and_a_missing_image_keeps_the_state() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.set_state(&id, "error").await;
    e.docker.remove_image("registry/missing:1");
    e.docker.fail_pull.store(true, Ordering::SeqCst);
    set_override(&e, &id, "registry/missing:1").await;
    assert!(matches!(
        e.rt.recreate(&id).await.unwrap_err(),
        RuntimeError::ImagePull { .. }
    ));
    assert!(e.docker.names().is_empty());
    assert_eq!(e.state(&id).await.0, "error");
}

#[tokio::test]
async fn recreate_starts_a_dead_container_of_a_runner_that_should_run() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let name = container_name(&id);
    // The container died, but the state says that the runner should run.
    e.docker.set_running(&name, false);
    e.set_state(&id, "error").await;
    e.rt.recreate(&id).await.unwrap().expect("started");
    assert!(e.docker.container(&name).unwrap().0.running);
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn recreate_does_not_start_a_runner_whose_stop_was_asked_for() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // A stop that did not finish: the container still runs, the state is `stopping`.
    e.set_state(&id, "stopping").await;
    assert!(e.rt.recreate(&id).await.unwrap().is_none());
    assert!(e.docker.names().is_empty());
    assert_eq!(e.state(&id).await.0, "stopped");
}

#[tokio::test]
async fn recreate_without_a_container_of_a_stopped_runner_needs_no_image() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.set_state(&id, "stopped").await;
    e.docker.remove_image("registry/missing:1");
    e.docker.fail_pull.store(true, Ordering::SeqCst);
    set_override(&e, &id, "registry/missing:1").await;
    assert!(e.rt.recreate(&id).await.unwrap().is_none());
    assert_eq!(e.docker.count("pull_image"), 0);
    assert_eq!(e.state(&id).await.0, "stopped");
}

#[tokio::test]
async fn recreate_is_refused_while_a_removal_is_not_finished() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.set_state(&id, "removing").await;
    assert!(matches!(
        e.rt.recreate(&id).await.unwrap_err(),
        RuntimeError::Conflict(_)
    ));
    assert_eq!(e.docker.count("remove_container"), 0);
}

#[tokio::test]
async fn check_image_pulls_only_when_asked() {
    let e = env().await;
    e.docker.remove_image("registry/new:1");
    // Without a pull, a missing image is an error, and Docker gets no pull.
    assert!(matches!(
        e.rt.check_image("registry/new:1", false).await.unwrap_err(),
        RuntimeError::ImagePull { .. }
    ));
    assert_eq!(e.docker.count("pull_image"), 0);
    // A failed pull gives the Docker error.
    e.docker.fail_pull.store(true, Ordering::SeqCst);
    let text =
        e.rt.check_image("registry/new:1", true)
            .await
            .unwrap_err()
            .to_string();
    assert!(text.contains("unauthorized"), "{text}");
    e.docker.fail_pull.store(false, Ordering::SeqCst);
    e.rt.check_image("registry/new:1", true).await.unwrap();
    e.rt.check_image("registry/new:1", false).await.unwrap();
}

// ---- recover: a dead container while the server runs (WI-118) ----

#[tokio::test]
async fn recover_starts_an_exited_container_of_a_running_workspace() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // `docker kill`: Docker does not start the container again.
    e.docker.set_running(&format!("perry-ws-{id}"), false);
    assert!(e.rt.recover(&id).await.unwrap());
    assert!(
        e.docker
            .container(&format!("perry-ws-{id}"))
            .unwrap()
            .0
            .running
    );
    assert_eq!(e.state(&id).await.0, "running");
    assert_eq!(e.docker.count("create_container"), 1);
}

#[tokio::test]
async fn recover_creates_a_missing_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.state.lock().unwrap().containers.clear();
    assert!(e.rt.recover(&id).await.unwrap());
    assert_eq!(e.docker.count("create_container"), 2);
}

#[tokio::test]
async fn recover_keeps_a_running_container() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    assert!(!e.rt.recover(&id).await.unwrap());
    assert_eq!(e.docker.count("start_container"), 1);
}

#[tokio::test]
async fn recover_does_not_fight_a_stop_an_archive_or_a_new_workspace() {
    let e = env().await;
    let stopped = e.workspace("a").await;
    let archived = e.workspace("b").await;
    let fresh = e.workspace("c").await;
    e.rt.ensure_running(&stopped).await.unwrap();
    e.rt.stop(&stopped).await.unwrap();
    e.rt.ensure_running(&archived).await.unwrap();
    e.docker.set_running(&format!("perry-ws-{archived}"), false);
    e.db.archive_workspace(&archived).await.unwrap();
    for id in [&stopped, &archived, &fresh] {
        assert!(!e.rt.recover(id).await.unwrap(), "{id}");
    }
    assert!(
        !e.docker
            .container(&format!("perry-ws-{stopped}"))
            .unwrap()
            .0
            .running
    );
    assert!(
        !e.docker
            .container(&format!("perry-ws-{archived}"))
            .unwrap()
            .0
            .running
    );
    assert!(e.docker.container(&format!("perry-ws-{fresh}")).is_none());
}

#[tokio::test]
async fn recover_does_not_start_while_a_stop_is_in_progress() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.set_running(&format!("perry-ws-{id}"), false);
    // A stop or a recreate that did not finish leaves the state `stopping`.
    e.set_state(&id, "stopping").await;
    assert!(!e.rt.recover(&id).await.unwrap());
}

#[tokio::test]
async fn recover_reports_a_failed_start_and_a_later_try_works() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.docker.set_running(&format!("perry-ws-{id}"), false);
    e.docker.fail_start.store(true, Ordering::SeqCst);
    assert!(e.rt.recover(&id).await.is_err());
    // The state `error` still means "should run".
    assert_eq!(e.state(&id).await.0, "error");
    e.docker.fail_start.store(false, Ordering::SeqCst);
    assert!(e.rt.recover(&id).await.unwrap());
    assert_eq!(e.state(&id).await.0, "running");
}

#[tokio::test]
async fn the_dev_registry_reaches_the_container_env_and_the_stack_network() {
    let e = env_with(DockerConfig {
        dev_registry: Some("perry-registry:5000".into()),
        network: "stack-net".into(),
        ..config()
    })
    .await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let (_, spec) = e.docker.container(&container_name(&id)).unwrap();
    assert!(
        spec.env
            .contains(&"PERRY_DEV_REGISTRY=perry-registry:5000".to_owned()),
        "{:?}",
        spec.env
    );
    // The container joins the network of the stack, where `perry-registry` resolves.
    assert_eq!(spec.network, "stack-net");
}

#[tokio::test]
async fn without_a_dev_registry_the_container_env_has_no_registry() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let (_, spec) = e.docker.container(&container_name(&id)).unwrap();
    assert!(
        !spec
            .env
            .iter()
            .any(|v| v.starts_with("PERRY_DEV_REGISTRY=")),
        "{:?}",
        spec.env
    );
}

#[test]
fn the_registry_env_of_the_server_replaces_the_config_and_an_empty_value_does_not() {
    let mut c = DockerConfig::default();
    c.apply_env_dev_registry(Some("  "));
    assert_eq!(c.dev_registry, None);
    c.apply_env_dev_registry(None);
    assert_eq!(c.dev_registry, None);
    c.apply_env_dev_registry(Some("perry-registry:5000"));
    assert_eq!(c.dev_registry.as_deref(), Some("perry-registry:5000"));
    c.apply_env_dev_registry(Some(""));
    assert_eq!(c.dev_registry.as_deref(), Some("perry-registry:5000"));
}

#[tokio::test]
async fn a_new_default_image_reaches_a_workspace_without_an_override_at_its_next_create() {
    // WI-114: an update changes the instance default image at run time.
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    assert_eq!(
        e.rt.default_image(),
        DockerConfig::default().workspace_image
    );
    e.rt.set_default_image("registry/perry-workspace:new");
    assert_eq!(e.rt.default_image(), "registry/perry-workspace:new");
    e.rt.recreate(&id).await.unwrap();
    let (info, _) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(info.image, "registry/perry-workspace:new");
    // A workspace override still wins.
    e.db.update_workspace(
        &id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace-dev:dev".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    e.rt.recreate(&id).await.unwrap();
    let (info, _) = e.docker.container(&container_name(&id)).unwrap();
    assert_eq!(info.image, "perry-workspace-dev:dev");
}

// ---- WI-163: workspace data on a host folder ----

const DATA_DIR: &str = "/srv/perry/workspaces";

fn folder_config() -> DockerConfig {
    DockerConfig {
        workspace_data_dir: format!("{DATA_DIR}/"),
        ..config()
    }
}

impl FakeDocker {
    fn helpers(&self) -> Vec<HelperSpec> {
        self.state.lock().unwrap().helpers.clone()
    }
    fn set_helper_exits(&self, exits: &[i64]) {
        self.state.lock().unwrap().helper_exits = exits.to_vec();
    }
}

fn script_of(h: &HelperSpec) -> &str {
    h.command.last().unwrap()
}

#[tokio::test]
async fn no_setting_keeps_the_volume_and_runs_no_helper_for_a_new_workspace() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    assert!(e.docker.helpers().is_empty());
    let (_, spec) = e.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert_eq!(spec.binds[0], format!("perry-ws-{id}-data:/ws"));
    assert_eq!(
        e.rt.ws_mount(&id),
        Some(WsMount::Volume(format!("perry-ws-{id}-data")))
    );
}

#[tokio::test]
async fn no_setting_checks_an_old_volume_for_a_move_marker() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // A new container for an old volume: the helper reads the marker (read only).
    e.docker.state.lock().unwrap().containers.clear();
    e.rt.ensure_running(&id).await.unwrap();
    let helpers = e.docker.helpers();
    assert_eq!(helpers.len(), 1);
    assert_eq!(
        helpers[0].binds,
        vec![format!("perry-ws-{id}-data:/src:ro")]
    );
    // The volume says that the data moved: the container is not created.
    e.docker.state.lock().unwrap().containers.clear();
    e.docker.set_helper_exits(&[31]);
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::DataFolder(_)), "{err}");
    assert!(e.docker.container(&format!("perry-ws-{id}")).is_none());
}

#[tokio::test]
async fn a_new_workspace_gets_a_folder_with_the_setting() {
    let e = env_with(folder_config()).await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    let (_, spec) = e.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert_eq!(spec.binds[0], format!("{DATA_DIR}/{id}:/ws"));
    assert_eq!(
        spec.binds[1],
        format!("perry-ws-{id}-docker:/var/lib/docker")
    );
    // No data volume, only the inner Docker volume.
    let volumes: Vec<String> = e
        .docker
        .state
        .lock()
        .unwrap()
        .volumes
        .keys()
        .cloned()
        .collect();
    assert_eq!(volumes, vec![format!("perry-ws-{id}-docker")]);
    let helpers = e.docker.helpers();
    assert_eq!(helpers.len(), 1);
    let h = &helpers[0];
    assert_eq!(h.binds, vec![format!("{DATA_DIR}:/base")]);
    assert!(h.env.contains(&format!("PERRY_WS_ID={id}")));
    assert!(h.env.contains(&"PERRY_HAS_SRC=0".to_owned()));
    assert_eq!(h.image, "perry-workspace:dev");
    assert_eq!(h.command[..2], ["/bin/sh", "-c"]);
    assert!(script_of(h).contains("PERRY_HAS_SRC"));
    assert_eq!(
        e.rt.ws_mount(&id),
        Some(WsMount::Folder(format!("{DATA_DIR}/{id}")))
    );
}

#[tokio::test]
async fn an_existing_workspace_moves_at_its_next_creation() {
    let plain = env().await;
    let id = plain.workspace("a").await;
    plain.rt.ensure_running(&id).await.unwrap();
    // The same docker and db, a server restart with the setting on.
    let rt = WorkspaceRuntime::new(
        plain.db.clone(),
        plain.docker.clone(),
        plain.health.clone(),
        folder_config(),
    )
    .unwrap();
    // The container stays as it is: a start does not move anything.
    rt.ensure_running(&id).await.unwrap();
    assert!(plain.docker.helpers().is_empty());
    // The re-creation moves the data.
    rt.recreate(&id).await.unwrap();
    plain.docker.set_running(&format!("perry-ws-{id}"), true);
    let (_, spec) = plain.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert_eq!(spec.binds[0], format!("{DATA_DIR}/{id}:/ws"));
    let helpers = plain.docker.helpers();
    assert_eq!(helpers.len(), 1);
    assert_eq!(
        helpers[0].binds,
        vec![
            format!("{DATA_DIR}:/base"),
            format!("perry-ws-{id}-data:/src")
        ]
    );
    assert!(helpers[0].env.contains(&"PERRY_HAS_SRC=1".to_owned()));
    // The old volume stays.
    assert!(
        plain
            .docker
            .state
            .lock()
            .unwrap()
            .volumes
            .contains_key(&format!("perry-ws-{id}-data"))
    );
    assert_eq!(plain.docker.count("remove_volume"), 0);
}

#[tokio::test]
async fn a_failed_copy_keeps_the_volume_and_the_workspace_runs() {
    let plain = env().await;
    let id = plain.workspace("a").await;
    plain.rt.ensure_running(&id).await.unwrap();
    let rt = WorkspaceRuntime::new(
        plain.db.clone(),
        plain.docker.clone(),
        plain.health.clone(),
        folder_config(),
    )
    .unwrap();
    plain.docker.set_helper_exits(&[20]);
    rt.recreate(&id).await.unwrap();
    let (_, spec) = plain.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert_eq!(spec.binds[0], format!("perry-ws-{id}-data:/ws"));
    assert_eq!(
        rt.ws_mount(&id),
        Some(WsMount::Volume(format!("perry-ws-{id}-data")))
    );
    assert_eq!(plain.state(&id).await.0, "running");
    // The next creation tries again, and now the move works.
    rt.recreate(&id).await.unwrap();
    let (_, spec) = plain.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert_eq!(spec.binds[0], format!("{DATA_DIR}/{id}:/ws"));
    assert_eq!(plain.docker.helpers().len(), 2);
}

#[tokio::test]
async fn an_unknown_helper_failure_does_not_fall_back_to_the_volume() {
    let plain = env().await;
    let id = plain.workspace("a").await;
    plain.rt.ensure_running(&id).await.unwrap();
    let rt = WorkspaceRuntime::new(
        plain.db.clone(),
        plain.docker.clone(),
        plain.health.clone(),
        folder_config(),
    )
    .unwrap();
    // A folder that Perry did not make (30), a move elsewhere (31) and a helper that cannot
    // run: the volume could be old, so the container is not created.
    for exit in [30, 31, 1] {
        plain.docker.state.lock().unwrap().containers.clear();
        plain.docker.set_helper_exits(&[exit]);
        let err = rt.ensure_running(&id).await.unwrap_err();
        assert!(matches!(err, RuntimeError::DataFolder(_)), "{err}");
        assert!(plain.docker.container(&format!("perry-ws-{id}")).is_none());
        assert_eq!(plain.state(&id).await.0, "error");
    }
    plain.docker.state.lock().unwrap().containers.clear();
    plain.docker.state.lock().unwrap().helper_error = true;
    assert!(rt.ensure_running(&id).await.is_err());
}

#[tokio::test]
async fn a_failed_copy_of_a_new_workspace_is_an_error() {
    let e = env_with(folder_config()).await;
    let id = e.workspace("a").await;
    e.docker.set_helper_exits(&[20]);
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::DataFolder(_)), "{err}");
    assert!(e.docker.container(&format!("perry-ws-{id}")).is_none());
    // No data volume appears.
    assert!(
        !e.docker
            .state
            .lock()
            .unwrap()
            .volumes
            .contains_key(&format!("perry-ws-{id}-data"))
    );
}

#[tokio::test]
async fn a_foreign_data_volume_is_not_used_for_a_move() {
    let e = env_with(folder_config()).await;
    let id = e.workspace("a").await;
    e.docker.state.lock().unwrap().volumes.insert(
        format!("perry-ws-{id}-data"),
        VolumeInfo {
            name: format!("perry-ws-{id}-data"),
            labels: Labels::new(),
        },
    );
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Conflict(_)), "{err}");
    assert!(e.docker.helpers().is_empty());
}

#[tokio::test]
async fn a_bad_data_dir_is_a_config_error() {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    for bad in ["relative", "/srv/../x", "/a:b"] {
        let r = WorkspaceRuntime::new(
            db.clone(),
            Arc::new(FakeDocker::default()),
            Arc::new(FakeHealth::default()),
            DockerConfig {
                workspace_data_dir: bad.into(),
                ..config()
            },
        );
        assert!(matches!(r, Err(RuntimeError::InvalidConfig(_))), "{bad}");
    }
}

#[tokio::test]
async fn the_start_check_runs_the_probe_and_a_failure_does_not_stop_the_start() {
    let e = env_with(folder_config()).await;
    e.docker.set_helper_exits(&[1]);
    let (report, _) = e.rt.startup().await.unwrap();
    assert!(report.failed.is_empty());
    let helpers = e.docker.helpers();
    assert_eq!(helpers.len(), 1);
    assert_eq!(helpers[0].binds, vec![format!("{DATA_DIR}:/base")]);
    assert!(script_of(&helpers[0]).contains("chmod 750"));
    // No setting: no probe.
    let e2 = env().await;
    e2.rt.startup().await.unwrap();
    assert!(e2.docker.helpers().is_empty());
}

#[tokio::test]
async fn removal_keeps_the_data_folder_and_forgets_the_place() {
    let e = env_with(folder_config()).await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    e.rt.remove(&id).await.unwrap();
    assert_eq!(e.rt.ws_mount(&id), None);
    // The runtime runs no helper to delete the folder.
    assert_eq!(e.docker.helpers().len(), 1);
}

#[test]
fn the_helper_scripts_have_valid_shell_syntax() {
    use std::process::Command;
    for (name, script) in [
        ("prepare", super::data_dir::PREPARE_SCRIPT),
        ("probe", super::data_dir::PROBE_SCRIPT),
        ("check", super::data_dir::CHECK_MOVED_SCRIPT),
    ] {
        let Ok(out) = Command::new("sh").arg("-n").arg("-c").arg(script).output() else {
            return; // no shell on this machine (Windows)
        };
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[tokio::test]
async fn a_failing_marker_check_does_not_block_a_start_with_no_setting() {
    let e = env().await;
    let id = e.workspace("a").await;
    e.rt.ensure_running(&id).await.unwrap();
    // An old volume, and a helper that cannot run (for example an image with no shell).
    e.docker.state.lock().unwrap().containers.clear();
    e.docker.state.lock().unwrap().helper_error = true;
    e.rt.ensure_running(&id).await.unwrap();
    let (_, spec) = e.docker.container(&format!("perry-ws-{id}")).unwrap();
    assert_eq!(spec.binds[0], format!("perry-ws-{id}-data:/ws"));
    // An exit code that is not 31 is the same.
    e.docker.state.lock().unwrap().helper_error = false;
    e.docker.state.lock().unwrap().containers.clear();
    e.docker.set_helper_exits(&[127]);
    e.rt.ensure_running(&id).await.unwrap();
}

#[tokio::test]
async fn a_running_helper_of_the_workspace_blocks_a_second_one() {
    let e = env_with(folder_config()).await;
    let id = e.workspace("a").await;
    let name = format!("perry-helper-{id}");
    let spec = ContainerSpec {
        name: name.clone(),
        image: "x".into(),
        env: vec![],
        labels: Labels::new(),
        network: "none".into(),
        network_alias: name.clone(),
        binds: vec![],
        privileged: false,
        stop_timeout_secs: 1,
        restart_unless_stopped: false,
        command: Vec::new(),
        auto_remove: false,
        limits: Default::default(),
    };
    e.docker.create_container(&spec).await.unwrap();
    e.docker.set_running(&name, true);
    let err = e.rt.ensure_running(&id).await.unwrap_err();
    assert!(matches!(err, RuntimeError::DataFolder(_)), "{err}");
    assert!(e.docker.helpers().is_empty());
    // A helper that ended is removed, and the start goes on.
    e.docker.set_running(&name, false);
    e.rt.ensure_running(&id).await.unwrap();
    assert!(e.docker.container(&name).is_none());
    assert_eq!(e.docker.helpers().len(), 1);
}
