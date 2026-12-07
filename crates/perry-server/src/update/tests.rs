//! Tests of the self-update with a fake Docker, a fake host and a fake rollout.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::*;
use crate::app::{DriftOutcome, HostError, WorkspaceHost};
use crate::db::{NewSession, NewWorkspace, OidcLogin, SecretsKey, SessionTrigger, UpdateWorkspace};
use crate::docker::{ContainerInfo, DockerError, Labels, RunnerEndpoint, VolumeInfo, VolumeSpec};

// ---- fakes ----

#[derive(Default)]
struct DockerState {
    pulled: Vec<String>,
    /// WI-127: images that Docker has already, with their IDs (not pulled by the update).
    local: HashMap<String, String>,
    fail_pull: Option<String>,
    containers: HashMap<String, (ContainerInfo, ContainerSpec)>,
    created: Vec<ContainerSpec>,
    /// WI-125: the inspect data of containers by ID, and the bodies of the raw creates.
    full: HashMap<String, bollard::models::ContainerInspectResponse>,
    bodies: Vec<(String, bollard::models::ContainerCreateBody)>,
    /// WI-172: the daemon of the workspace container and the host side of a load.
    load: load::LoadState,
}

#[derive(Default, Clone)]
struct FakeDocker(Arc<Mutex<DockerState>>);

impl FakeDocker {
    fn state(&self) -> std::sync::MutexGuard<'_, DockerState> {
        self.0.lock().unwrap()
    }

    /// The updater container stops (it ran and ended).
    fn stop_updater(&self, id: &str) {
        let name = updater_name(id);
        self.state().containers.remove(&name);
    }

    fn updater_spec(&self, id: &str) -> Option<ContainerSpec> {
        self.state()
            .containers
            .get(&updater_name(id))
            .map(|(_, s)| s.clone())
    }
}

#[async_trait]
impl DockerApi for FakeDocker {
    async fn ensure_network(&self, _: &str) -> Result<(), DockerError> {
        Ok(())
    }
    async fn connect_to_network(&self, _: &str, _: &str) -> Result<bool, DockerError> {
        Ok(true)
    }
    async fn create_volume(&self, _: &VolumeSpec) -> Result<(), DockerError> {
        Ok(())
    }
    async fn inspect_volume(&self, _: &str) -> Result<Option<VolumeInfo>, DockerError> {
        Ok(None)
    }
    async fn list_volumes(&self, _: &Labels) -> Result<Vec<VolumeInfo>, DockerError> {
        Ok(vec![])
    }
    async fn remove_volume(&self, _: &str) -> Result<(), DockerError> {
        Ok(())
    }
    async fn inspect_image(&self, r: &str) -> Result<Option<String>, DockerError> {
        let s = self.state();
        if let Some(id) = s.local.get(r) {
            return Ok(Some(id.clone()));
        }
        Ok(s.pulled
            .iter()
            .any(|p| p == r)
            .then(|| format!("sha256:{r}")))
    }
    async fn pull_image(&self, r: &str) -> Result<(), DockerError> {
        let mut s = self.state();
        if let Some(bad) = &s.fail_pull
            && r.contains(bad.as_str())
        {
            return Err(DockerError::Other("no such image".into()));
        }
        s.pulled.push(r.to_owned());
        Ok(())
    }
    async fn create_container(&self, spec: &ContainerSpec) -> Result<String, DockerError> {
        let mut s = self.state();
        s.created.push(spec.clone());
        let info = ContainerInfo {
            id: format!("id-{}", spec.name),
            name: spec.name.clone(),
            image: spec.image.clone(),
            image_id: String::new(),
            labels: spec.labels.clone(),
            env: vec![],
            running: false,
            ws_mount: None,
        };
        s.containers.insert(spec.name.clone(), (info, spec.clone()));
        Ok(format!("id-{}", spec.name))
    }
    async fn inspect_container(&self, n: &str) -> Result<Option<ContainerInfo>, DockerError> {
        Ok(self.state().containers.get(n).map(|(i, _)| i.clone()))
    }
    async fn list_containers(&self, _: &Labels) -> Result<Vec<ContainerInfo>, DockerError> {
        Ok(vec![])
    }
    async fn start_container(&self, id: &str) -> Result<(), DockerError> {
        for (info, _) in self.state().containers.values_mut() {
            if info.id == id {
                info.running = true;
            }
        }
        Ok(())
    }
    async fn stop_container(&self, _: &str, _: u64) -> Result<(), DockerError> {
        Ok(())
    }
    async fn remove_container(&self, id: &str) -> Result<(), DockerError> {
        self.state().containers.retain(|_, (i, _)| i.id != id);
        Ok(())
    }
    async fn exec_collect(
        &self,
        container: &str,
        command: &[String],
    ) -> Result<crate::docker::ExecOutput, DockerError> {
        self.load_exec_collect(container, command)
    }
    async fn exec_stream(
        &self,
        container: &str,
        command: &[String],
    ) -> Result<crate::docker::ExecStream, DockerError> {
        self.load_exec_stream(container, command)
    }
    async fn import_image_stream(
        &self,
        archive: crate::docker::ByteStream,
    ) -> Result<Vec<String>, DockerError> {
        self.load_import(archive).await
    }
    async fn tag_image(&self, image: &str, repo: &str, tag: &str) -> Result<(), DockerError> {
        self.load_tag(image, repo, tag)
    }
    async fn inspect_container_full(
        &self,
        n: &str,
    ) -> Result<Option<bollard::models::ContainerInspectResponse>, DockerError> {
        Ok(self.state().full.get(n).cloned())
    }
    async fn inspect_image_full(
        &self,
        r: &str,
    ) -> Result<Option<bollard::models::ImageInspect>, DockerError> {
        Ok(Some(bollard::models::ImageInspect {
            id: Some(r.to_owned()),
            config: Some(Default::default()),
            ..Default::default()
        }))
    }
    async fn create_container_body(
        &self,
        name: &str,
        body: bollard::models::ContainerCreateBody,
    ) -> Result<String, DockerError> {
        let mut s = self.state();
        s.bodies.push((name.to_owned(), body.clone()));
        let info = ContainerInfo {
            id: format!("id-{name}"),
            name: name.to_owned(),
            image: body.image.clone().unwrap_or_default(),
            image_id: String::new(),
            labels: body
                .labels
                .clone()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            env: vec![],
            running: false,
            ws_mount: None,
        };
        let spec = ContainerSpec {
            name: name.to_owned(),
            image: info.image.clone(),
            env: vec![],
            labels: Labels::new(),
            network: String::new(),
            network_alias: String::new(),
            binds: vec![],
            privileged: false,
            stop_timeout_secs: 0,
            restart_unless_stopped: false,
            command: body.cmd.clone().unwrap_or_default(),
            auto_remove: false,
            limits: Default::default(),
        };
        s.containers.insert(name.to_owned(), (info, spec));
        Ok(format!("id-{name}"))
    }
}

#[derive(Default)]
struct FakeHost {
    default_image: Mutex<Option<String>>,
}

#[async_trait]
impl WorkspaceHost for FakeHost {
    async fn ensure_running(&self, _: &str) -> Result<RunnerEndpoint, HostError> {
        Err(HostError("not used".into()))
    }
    async fn stop(&self, _: &str) -> Result<(), HostError> {
        Ok(())
    }
    async fn remove(&self, _: &str) -> Result<(), HostError> {
        Ok(())
    }
    async fn startup(&self) -> Result<Vec<String>, HostError> {
        Ok(vec![])
    }
    fn set_default_workspace_image(&self, image: &str) {
        *self.default_image.lock().unwrap() = Some(image.to_owned());
    }
}

#[derive(Default)]
struct FakeRollout {
    /// The answer of `check_workspace` for each workspace. `Current` when missing.
    outcomes: Mutex<HashMap<String, Vec<DriftOutcome>>>,
    checks: Mutex<Vec<String>>,
    recreated: Mutex<Vec<String>>,
    told: Mutex<Vec<(String, String)>>,
    tell_error: Mutex<Option<TellError>>,
}

#[async_trait]
impl Rollout for FakeRollout {
    async fn check_workspace(&self, ws: &str) -> DriftOutcome {
        self.checks.lock().unwrap().push(ws.to_owned());
        let mut map = self.outcomes.lock().unwrap();
        match map.get_mut(ws) {
            Some(list) if list.len() > 1 => list.remove(0),
            Some(list) if list.len() == 1 => list[0].clone(),
            _ => DriftOutcome::Current,
        }
    }
    async fn recreate_workspace(&self, w: &crate::db::Workspace) -> Result<(), String> {
        self.recreated.lock().unwrap().push(w.id.clone());
        Ok(())
    }
    async fn tell(&self, session: &str, text: &str) -> Result<(), TellError> {
        if let Some(err) = self.tell_error.lock().unwrap().clone() {
            return Err(err);
        }
        self.told
            .lock()
            .unwrap()
            .push((session.to_owned(), text.to_owned()));
        Ok(())
    }
}

struct Env {
    mgr: Arc<UpdateManager>,
    db: Db,
    docker: FakeDocker,
    host: Arc<FakeHost>,
    rollout: Arc<FakeRollout>,
    dir: tempfile::TempDir,
}

impl Env {
    fn update_dir(&self) -> PathBuf {
        self.dir.path().join("update")
    }

    fn write_result(&self, id: &str, text: &str) {
        std::fs::write(self.update_dir().join(format!("{id}.result")), text).unwrap();
    }
}

fn timing() -> Timing {
    Timing {
        poll: Duration::from_millis(10),
        max_age: Duration::from_secs(600),
        busy_wait: Duration::from_millis(50),
        busy_poll: Duration::from_millis(10),
    }
}

async fn env_with(timing: Timing, settings_ok: bool) -> Env {
    env_build(timing, |update_dir, data_dir| {
        settings_ok.then(|| UpdateSettings {
            deploy_dir: "/srv/perry/deploy".into(),
            env_file: "/srv/perry/deploy/.generated/compose.env".into(),
            project: "perry".into(),
            update_dir,
            host_update_dir: "/srv/perry/deploy/.generated/update".into(),
            data_dir,
            registry: "localhost:5050".into(),
            server_image: "localhost:5050/perry-server:dev-old".into(),
            running_image_id: "sha256:running".into(),
            updater_image: "docker:27.5.1-cli".into(),
            network: "perry-net".into(),
            health_url: "http://perry-server:8080/api/v1/version".into(),
            docker_socket: "/var/run/docker.sock".into(),
            container: None,
        })
    })
    .await
}

async fn env_build(
    timing: Timing,
    make_settings: impl FnOnce(PathBuf, PathBuf) -> Option<UpdateSettings>,
) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let update_dir = dir.path().join("update");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&update_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let db = Db::open(
        data_dir.join("perry.db"),
        SecretsKey::from_slice(&[1u8; 32]).unwrap(),
    )
    .await
    .unwrap();
    db.migrate().await.unwrap();
    let docker = FakeDocker::default();
    let host = Arc::new(FakeHost::default());
    let rollout = Arc::new(FakeRollout::default());
    let settings = make_settings(update_dir, data_dir).ok_or_else(|| "no stack".to_owned());
    let mgr = UpdateManager::new(
        db.clone(),
        Arc::new(docker.clone()),
        host.clone(),
        rollout.clone(),
        settings,
        "localhost:5050/perry-workspace:dev-old".into(),
        timing,
    );
    Env {
        mgr,
        db,
        docker,
        host,
        rollout,
        dir,
    }
}

async fn env() -> Env {
    env_with(timing(), true).await
}

fn tag(t: &str) -> StartInput {
    StartInput {
        tag: Some(t.to_owned()),
        ..Default::default()
    }
}

async fn wait_for<F, Fut>(mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..500 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the condition did not become true");
}

async fn state_of(e: &Env, id: &str) -> UpdateState {
    e.db.get_update(id).await.unwrap().unwrap().state()
}

async fn wait_state(e: &Env, id: &str, want: UpdateState) {
    let mut last = UpdateState::Pulling;
    for _ in 0..500 {
        last = state_of(e, id).await;
        if last == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the state is {last:?}, not {want:?}");
}

async fn session(db: &Db) -> (crate::db::Workspace, String) {
    let user = db
        .upsert_user_from_oidc(OidcLogin {
            issuer: "i".into(),
            sub: "s".into(),
            email: None,
            display_name: None,
            is_admin: true,
        })
        .await
        .unwrap();
    let ws = db
        .create_workspace(NewWorkspace {
            slug: "demo".into(),
            name: "Demo".into(),
            owner_id: user.id.clone(),
            runner_image: None,
        })
        .await
        .unwrap();
    let s = db
        .create_session(NewSession {
            workspace_id: ws.id.clone(),
            project_id: None,
            title: None,
            cwd: "/ws".into(),
            worktree_id: None,
            model: None,
            trigger: SessionTrigger::Manual,
            schedule_run_id: None,
            created_by: user.id,
            client_request_id: None,
            private: false,
        })
        .await
        .unwrap();
    (ws, s.id)
}

mod load;

// ---- tests ----

#[tokio::test]
async fn an_update_pulls_records_backs_up_and_starts_the_updater() {
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid.clone()),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    assert_eq!(row.state(), UpdateState::Pulling);
    assert_eq!(row.to_server_image, "localhost:5050/perry-server:dev-new");
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    // The pulls come first: the three images and the updater image.
    {
        let s = e.docker.state();
        for image in [
            "localhost:5050/perry-server:dev-new",
            "localhost:5050/perry-workspace:dev-new",
            "localhost:5050/perry-executor:dev-new",
            "docker:27.5.1-cli",
        ] {
            assert!(s.pulled.iter().any(|p| p == image), "{image} not pulled");
        }
    }
    assert_eq!(state_of(&e, &row.id).await, UpdateState::Started);
    // The database copy exists and has the row in the state `started`.
    let backup = e
        .dir
        .path()
        .join("data")
        .join(format!("perry.db.pre-{}", row.id));
    assert!(backup.exists());
    let copy = Db::open(&backup, SecretsKey::from_slice(&[1u8; 32]).unwrap())
        .await
        .unwrap();
    assert_eq!(
        copy.get_update(&row.id).await.unwrap().unwrap().state(),
        UpdateState::Started
    );
    // The updater: the same path for the deploy directory, the socket, the command.
    let spec = e.docker.updater_spec(&row.id).unwrap();
    assert_eq!(spec.image, "docker:27.5.1-cli");
    assert_eq!(
        spec.command,
        vec![
            "sh".to_owned(),
            "/srv/perry/deploy/update.sh".to_owned(),
            row.id.clone()
        ]
    );
    assert!(
        spec.binds
            .contains(&"/srv/perry/deploy:/srv/perry/deploy".to_owned())
    );
    assert!(
        spec.binds
            .contains(&"/var/run/docker.sock:/var/run/docker.sock".to_owned())
    );
    assert!(spec.auto_remove);
    assert_eq!(
        spec.env,
        vec!["PERRY_UPDATE_DIR=/srv/perry/deploy/.generated/update".to_owned()]
    );
    assert_eq!(spec.network, "perry-net");
    // The parameter file.
    let params =
        std::fs::read_to_string(e.update_dir().join(format!("{}.params", row.id))).unwrap();
    assert!(params.contains(&format!("PERRY_UPDATE_ID='{}'", row.id)));
    assert!(params.contains("PERRY_UPDATE_SERVER_IMAGE_TO='localhost:5050/perry-server:dev-new'"));
    assert!(
        params.contains("PERRY_UPDATE_SERVER_IMAGE_FROM='localhost:5050/perry-server:dev-old'")
    );
    assert!(params.contains("PERRY_UPDATE_DIR='/srv/perry/deploy/.generated/update'"));
    // The result `done` finishes the row, moves the default image and tells the session.
    e.write_result(&row.id, "done\n");
    wait_state(&e, &row.id, UpdateState::Done).await;
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    assert_eq!(
        e.host.default_image.lock().unwrap().as_deref(),
        Some("localhost:5050/perry-workspace:dev-new")
    );
    assert_eq!(
        e.mgr.workspace_default(),
        "localhost:5050/perry-workspace:dev-new"
    );
    let told = e.rollout.told.lock().unwrap().clone();
    assert_eq!(told[0].0, sid);
    assert_eq!(told[0].1, "[Perry] The update to dev-new finished.");
    wait_for(|| async {
        e.db.get_update(&row.id)
            .await
            .unwrap()
            .unwrap()
            .told_at
            .is_some()
    })
    .await;
}

#[tokio::test]
async fn a_second_update_gets_busy() {
    let e = env().await;
    let first = e.mgr.start(tag("a")).await.unwrap();
    assert_eq!(e.mgr.start(tag("b")).await.unwrap_err(), StartError::Busy);
    wait_for(|| async { e.docker.updater_spec(&first.id).is_some() }).await;
    assert_eq!(e.mgr.start(tag("b")).await.unwrap_err(), StartError::Busy);
    e.write_result(&first.id, "done\n");
    wait_state(&e, &first.id, UpdateState::Done).await;
    // A final update does not block the next one.
    e.mgr.start(tag("b")).await.unwrap();
}

#[tokio::test]
async fn a_request_is_checked_before_any_row() {
    let e = env().await;
    for bad in ["", "a b", "-x", "x;y"] {
        assert!(matches!(
            e.mgr.start(tag(bad)).await.unwrap_err(),
            StartError::Invalid(_)
        ));
    }
    assert!(matches!(
        e.mgr.start(StartInput::default()).await.unwrap_err(),
        StartError::Invalid(_)
    ));
    assert!(matches!(
        e.mgr
            .start(StartInput {
                server_image: Some("a b".into()),
                workspace_image: Some("w:1".into()),
                executor_image: Some("e:1".into()),
                ..Default::default()
            })
            .await
            .unwrap_err(),
        StartError::Invalid(_)
    ));
    assert!(e.db.list_updates(10).await.unwrap().is_empty());
    // A server without a stack cannot update.
    let none = env_with(timing(), false).await;
    assert!(matches!(
        none.mgr.start(tag("a")).await.unwrap_err(),
        StartError::Unavailable(_)
    ));
}

#[tokio::test]
async fn explicit_images_work_without_a_tag() {
    let e = env().await;
    let row = e
        .mgr
        .start(StartInput {
            server_image: Some("ghcr.io/x/perry-server:1".into()),
            workspace_image: Some("ghcr.io/x/perry-workspace:1".into()),
            executor_image: Some("ghcr.io/x/perry-executor:1".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(row.to_server_image, "ghcr.io/x/perry-server:1");
    assert_eq!(row.tag, None);
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
}

const LOCAL_IMAGES: [&str; 3] = [
    "ghcr.io/x/perry-server:dev1",
    "ghcr.io/x/perry-workspace:dev1",
    "ghcr.io/x/perry-executor:dev1",
];

fn add_local(e: &Env, images: &[&str]) {
    let mut s = e.docker.state();
    for image in images {
        s.local
            .insert((*image).to_owned(), format!("sha256:local-{image}"));
    }
}

#[tokio::test]
async fn an_image_name_that_is_local_is_not_pulled() {
    let e = env().await;
    add_local(&e, &LOCAL_IMAGES);
    // The one field takes a full server image name. The other two images follow from it.
    let row = e
        .mgr
        .start(tag("ghcr.io/x/perry-server:dev1"))
        .await
        .unwrap();
    assert_eq!(row.tag, None);
    assert_eq!(row.to_server_image, LOCAL_IMAGES[0]);
    assert_eq!(row.to_workspace_image, LOCAL_IMAGES[1]);
    assert_eq!(row.to_executor_image, LOCAL_IMAGES[2]);
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    // Only the updater image is pulled. A pull of it is always done.
    assert_eq!(
        e.docker.state().pulled,
        vec!["docker:27.5.1-cli".to_owned()]
    );
}

#[tokio::test]
async fn an_image_name_that_is_not_local_is_pulled() {
    let e = env().await;
    add_local(&e, &LOCAL_IMAGES[..2]);
    let row = e
        .mgr
        .start(StartInput {
            server_image: Some(LOCAL_IMAGES[0].into()),
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    assert_eq!(
        e.docker.state().pulled,
        vec![LOCAL_IMAGES[2].to_owned(), "docker:27.5.1-cli".to_owned()]
    );
}

#[tokio::test]
async fn a_tag_is_pulled_even_when_the_images_are_local() {
    let e = env().await;
    let named = [
        "localhost:5050/perry-server:dev-new",
        "localhost:5050/perry-workspace:dev-new",
        "localhost:5050/perry-executor:dev-new",
    ];
    add_local(&e, &named);
    let row = e.mgr.start(tag("dev-new")).await.unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    let pulled = e.docker.state().pulled.clone();
    for image in named {
        assert!(pulled.contains(&image.to_owned()), "{image} {pulled:?}");
    }
}

#[tokio::test]
async fn a_missing_image_that_cannot_be_pulled_stops_the_update_with_no_change() {
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    e.docker.state().fail_pull = Some("perry-server".into());
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("ghcr.io/x/perry-server:nope")
        })
        .await
        .unwrap();
    wait_state(&e, &row.id, UpdateState::Failed).await;
    let reason =
        e.db.get_update(&row.id)
            .await
            .unwrap()
            .unwrap()
            .reason
            .unwrap();
    assert!(
        reason.contains("cannot pull ghcr.io/x/perry-server:nope"),
        "{reason}"
    );
    assert!(e.docker.state().created.is_empty());
    assert!(!e.update_dir().join(format!("{}.params", row.id)).exists());
    assert!(
        !e.dir
            .path()
            .join("data")
            .join(format!("perry.db.pre-{}", row.id))
            .exists()
    );
}

#[tokio::test]
async fn the_same_image_id_as_the_running_server_is_refused() {
    let e = env().await;
    add_local(&e, &LOCAL_IMAGES);
    // The same image under a new name.
    e.docker
        .state()
        .local
        .insert(LOCAL_IMAGES[0].to_owned(), "sha256:running".to_owned());
    let row = e.mgr.start(tag(LOCAL_IMAGES[0])).await.unwrap();
    wait_state(&e, &row.id, UpdateState::Failed).await;
    let reason =
        e.db.get_update(&row.id)
            .await
            .unwrap()
            .unwrap()
            .reason
            .unwrap();
    assert!(reason.contains("already runs this image"), "{reason}");
    assert!(e.docker.state().pulled.is_empty());
    assert!(
        !e.dir
            .path()
            .join("data")
            .join(format!("perry.db.pre-{}", row.id))
            .exists()
    );
    // The next update can start.
    e.mgr.start(tag("dev-next")).await.unwrap();
}

#[tokio::test]
async fn a_tag_that_moved_to_the_running_image_is_refused() {
    let e = env().await;
    // The pull gives the image that runs now.
    e.docker.state().local.insert(
        "localhost:5050/perry-server:latest".to_owned(),
        "sha256:running".to_owned(),
    );
    let row = e.mgr.start(tag("latest")).await.unwrap();
    wait_state(&e, &row.id, UpdateState::Failed).await;
    assert!(
        e.docker
            .state()
            .pulled
            .contains(&"localhost:5050/perry-server:latest".to_owned())
    );
}

#[tokio::test]
async fn an_image_name_in_the_field_of_the_tag_is_checked() {
    let e = env().await;
    for bad in ["bad name:1", "x/y:1;rm", "-x/y:1"] {
        assert!(matches!(
            e.mgr.start(tag(bad)).await.unwrap_err(),
            StartError::Invalid(_)
        ));
    }
    // A digest with no tag: the other images cannot follow.
    let digest = format!("ghcr.io/x/perry-server@sha256:{}", "a".repeat(64));
    let err = e.mgr.start(tag(&digest)).await.unwrap_err();
    assert!(
        matches!(&err, StartError::Invalid(t) if t.contains("digest")),
        "{err:?}"
    );
    // With the other two images the digest is fine.
    e.mgr
        .start(StartInput {
            server_image: Some(digest),
            workspace_image: Some(LOCAL_IMAGES[1].into()),
            executor_image: Some(LOCAL_IMAGES[2].into()),
            ..Default::default()
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_retagged_override_follows_the_registry_of_the_new_workspace_image() {
    let (e, _ws, _) = override_env().await;
    add_local(&e, &LOCAL_IMAGES);
    let row = e
        .mgr
        .start(tag("ghcr.io/x/perry-server:dev1"))
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    // The override of the workspace moves to the same place as the new workspace image. It
    // is not pulled from the registry of the tags.
    let pulled = e.docker.state().pulled.clone();
    assert!(
        pulled.contains(&"ghcr.io/x/perry-workspace-dev:dev1".to_owned()),
        "{pulled:?}"
    );
    assert!(
        !pulled.iter().any(|p| p.starts_with("localhost:5050/")),
        "{pulled:?}"
    );
}

#[tokio::test]
async fn a_failed_pull_changes_nothing_and_ends_the_update() {
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    e.docker.state().fail_pull = Some("perry-server".into());
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("nope")
        })
        .await
        .unwrap();
    wait_state(&e, &row.id, UpdateState::Failed).await;
    let done = e.db.get_update(&row.id).await.unwrap().unwrap();
    assert!(
        done.reason
            .unwrap()
            .contains("cannot pull localhost:5050/perry-server:nope")
    );
    assert!(e.docker.state().created.is_empty());
    assert!(!e.update_dir().join(format!("{}.params", row.id)).exists());
    assert!(
        !e.dir
            .path()
            .join("data")
            .join(format!("perry.db.pre-{}", row.id))
            .exists()
    );
    assert_eq!(*e.host.default_image.lock().unwrap(), None);
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    assert!(e.rollout.told.lock().unwrap()[0].1.contains("failed"));
    // The next update can start.
    e.docker.state().fail_pull = None;
    e.mgr.start(tag("ok")).await.unwrap();
}

#[tokio::test]
async fn a_rolled_back_update_keeps_the_old_default_and_tells_the_reason() {
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("bad")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.write_result(
        &row.id,
        "rolled_back\nthe new server did not answer in 120 seconds\n",
    );
    wait_state(&e, &row.id, UpdateState::RolledBack).await;
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    let text = e.rollout.told.lock().unwrap()[0].1.clone();
    assert!(text.starts_with(
        "[Perry] The update to bad was rolled back: the new server did not answer in 120 seconds."
    ));
    assert!(text.contains(&format!(
        "The log is in /srv/perry/deploy/.generated/update/{}.log.",
        row.id
    )));
    assert_eq!(*e.host.default_image.lock().unwrap(), None);
    assert_eq!(
        e.mgr.workspace_default(),
        "localhost:5050/perry-workspace:dev-old"
    );
    assert!(e.rollout.checks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_missing_result_runs_the_updater_again_and_then_fails() {
    let e = env().await;
    let row = e.mgr.start(tag("lost")).await.unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    // The updater ends without a result. The manager starts it again with --resume.
    e.docker.stop_updater(&row.id);
    wait_for(|| async {
        e.docker
            .updater_spec(&row.id)
            .is_some_and(|s| s.command.contains(&"--resume".to_owned()))
    })
    .await;
    let spec = e.docker.updater_spec(&row.id).unwrap();
    assert_eq!(spec.command[1], "/srv/perry/deploy/update.sh");
    // It ends again without a result: failed.
    e.docker.stop_updater(&row.id);
    wait_state(&e, &row.id, UpdateState::Failed).await;
    let reason =
        e.db.get_update(&row.id)
            .await
            .unwrap()
            .unwrap()
            .reason
            .unwrap();
    assert!(reason.contains("stopped without a result"));
}

#[tokio::test]
async fn an_update_that_takes_too_long_fails() {
    let e = env_with(
        Timing {
            max_age: Duration::ZERO,
            ..timing()
        },
        true,
    )
    .await;
    let row = e.mgr.start(tag("slow")).await.unwrap();
    wait_state(&e, &row.id, UpdateState::Failed).await;
    let reason =
        e.db.get_update(&row.id)
            .await
            .unwrap()
            .unwrap()
            .reason
            .unwrap();
    assert!(reason.contains("10 minutes"));
}

#[tokio::test]
async fn the_start_of_the_server_finishes_open_updates() {
    // A row `started` with a result: the new server finishes it.
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    let row =
        e.db.create_update(NewUpdate {
            tag: Some("t".into()),
            from_server_image: "s:o".into(),
            to_server_image: "s:t".into(),
            from_workspace_image: "w:o".into(),
            to_workspace_image: "localhost:5050/perry-workspace:t".into(),
            from_executor_image: "e:o".into(),
            to_executor_image: "e:t".into(),
            session_id: Some(sid),
        })
        .await
        .unwrap();
    e.db.mark_update_started(&row.id, "/data/x").await.unwrap();
    e.write_result(&row.id, "done\n");
    e.mgr.recover().await;
    assert_eq!(state_of(&e, &row.id).await, UpdateState::Done);
    assert_eq!(e.rollout.told.lock().unwrap().len(), 1);
    assert_eq!(
        e.mgr.workspace_default(),
        "localhost:5050/perry-workspace:t"
    );

    // A row `pulling`: the server stopped during the pull. Nothing changed.
    let e = env().await;
    let row = e.mgr.start(tag("x")).await.unwrap();
    // Take the task away: use a second manager on the same database.
    let again = UpdateManager::new(
        e.db.clone(),
        Arc::new(e.docker.clone()),
        e.host.clone(),
        e.rollout.clone(),
        Ok(e.mgr.settings().unwrap().clone()),
        "w".into(),
        timing(),
    );
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    // After the first manager started the updater, the row is `started` with no result, and
    // the updater runs. The second manager waits for the result.
    e.write_result(&row.id, "rolled_back\nnot good\n");
    again.recover().await;
    assert_eq!(state_of(&e, &row.id).await, UpdateState::RolledBack);
}

#[tokio::test]
async fn a_pulling_row_at_start_fails() {
    let e = env().await;
    let row =
        e.db.create_update(NewUpdate {
            tag: None,
            from_server_image: "s:o".into(),
            to_server_image: "s:t".into(),
            from_workspace_image: "w:o".into(),
            to_workspace_image: "w:t".into(),
            from_executor_image: "e:o".into(),
            to_executor_image: "e:t".into(),
            session_id: None,
        })
        .await
        .unwrap();
    e.mgr.recover().await;
    assert_eq!(state_of(&e, &row.id).await, UpdateState::Failed);
}

#[tokio::test]
async fn an_untold_result_is_told_at_the_next_start() {
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    let row =
        e.db.create_update(NewUpdate {
            tag: Some("t".into()),
            from_server_image: "s:o".into(),
            to_server_image: "s:t".into(),
            from_workspace_image: "w:o".into(),
            to_workspace_image: "w:t".into(),
            from_executor_image: "e:o".into(),
            to_executor_image: "e:t".into(),
            session_id: Some(sid),
        })
        .await
        .unwrap();
    e.db.finish_update(&row.id, UpdateState::RolledBack, Some("r"))
        .await
        .unwrap();
    e.mgr.recover().await;
    assert_eq!(e.rollout.told.lock().unwrap().len(), 1);
    // It is told once.
    e.mgr.recover().await;
    assert_eq!(e.rollout.told.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_session_that_is_gone_counts_as_told() {
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    *e.rollout.tell_error.lock().unwrap() = Some(TellError::Gone);
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("g")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.write_result(&row.id, "done\n");
    wait_state(&e, &row.id, UpdateState::Done).await;
    wait_for(|| async {
        e.db.get_update(&row.id)
            .await
            .unwrap()
            .unwrap()
            .told_at
            .is_some()
    })
    .await;
}

#[tokio::test]
async fn the_rollout_moves_workspace_images_and_falls_back() {
    let e = env().await;
    let (ws, sid) = session(&e.db).await;
    // The workspace has an override from the dev image repository.
    e.db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace-dev:dev".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // A second workspace with an unrelated image stays as it is.
    let owner = ws.owner_id.clone();
    let other =
        e.db.create_workspace(NewWorkspace {
            slug: "other".into(),
            name: "Other".into(),
            owner_id: owner,
            runner_image: None,
        })
        .await
        .unwrap();
    e.db.update_workspace(
        &other.id,
        UpdateWorkspace {
            image_override: Some(Some("example.com/custom:1".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // The new container of the first workspace does not get ready.
    e.rollout.outcomes.lock().unwrap().insert(
        ws.id.clone(),
        vec![DriftOutcome::Failed("no health".into())],
    );
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    // The first workspace went to the new tag, failed, and has its old image again.
    let first = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(
        first.image_override.as_deref(),
        Some("perry-workspace-dev:dev")
    );
    assert_eq!(*e.rollout.recreated.lock().unwrap(), vec![ws.id.clone()]);
    let second = e.db.get_workspace(&other.id).await.unwrap().unwrap();
    assert_eq!(
        second.image_override.as_deref(),
        Some("example.com/custom:1")
    );
    let text = e.rollout.told.lock().unwrap()[0].1.clone();
    assert!(text.contains("The update to dev-new finished."));
    assert!(text.contains("The workspace demo did not start with the new image (no health)."));
    assert!(text.contains("It uses perry-workspace-dev:dev again."));
    // Both workspaces were checked.
    let checks: HashSet<String> = e.rollout.checks.lock().unwrap().iter().cloned().collect();
    assert_eq!(checks, HashSet::from([ws.id.clone(), other.id.clone()]));
}

/// WI-169: a change that fails before the old container is touched keeps that container. The
/// fallback puts the old image back, and it does not recreate a container that uses it.
#[tokio::test]
async fn the_fallback_does_not_recreate_a_container_that_uses_the_old_image() {
    let e = env().await;
    let (ws, sid) = session(&e.db).await;
    e.db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace-dev:dev".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // The change fails. With the old image back, the check finds the container current.
    e.rollout.outcomes.lock().unwrap().insert(
        ws.id.clone(),
        vec![
            DriftOutcome::Failed("cannot pull the image".into()),
            DriftOutcome::Current,
        ],
    );
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    let w = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(w.image_override.as_deref(), Some("perry-workspace-dev:dev"));
    assert!(e.rollout.recreated.lock().unwrap().is_empty());
    let text = e.rollout.told.lock().unwrap()[0].1.clone();
    assert!(
        text.contains("It uses perry-workspace-dev:dev again."),
        "{text}"
    );
}

#[tokio::test]
async fn the_rollout_sets_the_new_tag_on_a_workspace_that_works() {
    let e = env().await;
    let (ws, sid) = session(&e.db).await;
    e.db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace-dev:dev".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // The workspace is busy at first, and then it is created again.
    e.rollout.outcomes.lock().unwrap().insert(
        ws.id.clone(),
        vec![DriftOutcome::Busy, DriftOutcome::Recreated],
    );
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    let first = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(
        first.image_override.as_deref(),
        Some("localhost:5050/perry-workspace-dev:dev-new")
    );
    assert!(e.rollout.recreated.lock().unwrap().is_empty());
    assert_eq!(
        e.rollout.told.lock().unwrap()[0].1,
        "[Perry] The update to dev-new finished."
    );
}

#[test]
fn settings_come_from_the_environment_and_the_labels() {
    let dir = tempfile::tempdir().unwrap();
    let env_map: HashMap<&str, String> =
        HashMap::from([("PERRY_UPDATE_DIR", dir.path().display().to_string())]);
    let getter = |name: &str| env_map.get(name).cloned();
    let mut labels = Labels::new();
    labels.insert(
        "com.docker.compose.project.working_dir".into(),
        "/h/perry/deploy".into(),
    );
    labels.insert("com.docker.compose.project".into(), "perry".into());
    labels.insert(
        "com.docker.compose.project.environment_file".into(),
        "/h/perry/deploy/.generated/compose.env".into(),
    );
    let own = ContainerInfo {
        id: "c".into(),
        name: "perry-perry-server-1".into(),
        image: "localhost:5050/perry-server:dev-1".into(),
        image_id: String::new(),
        labels,
        env: vec![],
        running: true,
        ws_mount: None,
    };
    let mut config: crate::config::ServerConfig = toml::from_str(
        "listen = \"0.0.0.0:8080\"\nbase_url = \"https://x\"\ndata_dir = \"/data\"\nsecrets_key_file = \"/k\"\n[auth]\nmode = \"dev\"\n",
    )
    .unwrap_or_else(|e| panic!("config: {e}"));
    config.docker.dev_registry = Some("perry-registry:5000".into());
    let s = UpdateSettings::detect(&getter, Some(&own), &config).unwrap();
    assert_eq!(s.deploy_dir, PathBuf::from("/h/perry/deploy"));
    assert_eq!(s.project, "perry");
    assert_eq!(
        s.host_update_dir,
        PathBuf::from("/h/perry/deploy/.generated/update")
    );
    assert_eq!(s.registry, "localhost:5050");
    assert_eq!(s.server_image, "localhost:5050/perry-server:dev-1");
    assert_eq!(s.health_url, "http://perry-server:8080/api/v1/version");
    assert_eq!(s.extra_mount(), None);
    assert_eq!(
        crate::update::retag_workspace_image(
            "perry-workspace-dev:dev",
            "localhost:5050/perry-workspace:t"
        ),
        Some("localhost:5050/perry-workspace-dev:t".into())
    );
    assert_eq!(
        crate::update::retag_workspace_image("custom:1", "localhost:5050/x:t"),
        None
    );
    // The env wins. Without a deploy directory the settings are not available.
    let reason = UpdateSettings::detect(&getter, None, &config).unwrap_err();
    assert_eq!(reason, super::settings::SINGLE_CONTAINER_REASON);
    // An update directory that is not mounted is not available.
    let none = |_: &str| None;
    assert!(UpdateSettings::detect(&none, Some(&own), &config).is_err());
}

// ---- the API ----

mod api {
    use super::*;
    use crate::api::fake::FakeRunner;
    use crate::api::{ApiConfig, AppState, router};
    use crate::identity::{AuthMethod, AuthenticatedUser};
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::{Method, StatusCode};
    use axum::middleware::{Next, from_fn};
    use axum::response::Response;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    async fn test_auth(mut req: Request, next: Next) -> Response {
        let user = req
            .headers()
            .get("x-test-user")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if let Some(user_id) = user {
            let is_admin = req.headers().contains_key("x-test-admin");
            req.extensions_mut().insert(AuthenticatedUser {
                user_id,
                is_admin,
                method: AuthMethod::Dev,
            });
        }
        next.run(req).await
    }

    pub(super) struct Api {
        pub(super) env: Env,
        pub(super) state: AppState,
        pub(super) app: axum::Router,
    }

    pub(super) async fn api(with_manager: bool) -> Api {
        api_with(env().await, with_manager).await
    }

    async fn api_with(env: Env, with_manager: bool) -> Api {
        let state = AppState::new(
            env.db.clone(),
            Arc::new(FakeRunner::new()),
            &ApiConfig::default(),
        );
        if with_manager {
            assert!(state.updates.set(env.mgr.clone()).is_ok());
        }
        let app = router(state.clone()).layer(from_fn(test_auth));
        Api { env, state, app }
    }

    impl Api {
        pub(super) async fn call(
            &self,
            admin: bool,
            method: Method,
            path: &str,
            body: Option<Value>,
        ) -> (StatusCode, Value) {
            let mut req = Request::builder()
                .method(method)
                .uri(format!("/api/v1{path}"))
                .header("x-test-user", "u1");
            if admin {
                req = req.header("x-test-admin", "1");
            }
            let body = match body {
                Some(v) => {
                    req = req.header("content-type", "application/json");
                    Body::from(v.to_string())
                }
                None => Body::empty(),
            };
            let resp = self
                .app
                .clone()
                .oneshot(req.body(body).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        }
    }

    #[tokio::test]
    async fn only_an_admin_can_start_or_list_updates() {
        let a = api(true).await;
        let (status, _) = a
            .call(
                false,
                Method::POST,
                "/admin/update",
                Some(json!({"tag": "t"})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = a.call(false, Method::GET, "/admin/updates", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(a.env.db.list_updates(5).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_api_starts_lists_and_refuses_a_second_update() {
        let a = api(true).await;
        let (status, body) = a
            .call(
                true,
                Method::POST,
                "/admin/update",
                Some(json!({"tag": "dev-1"})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["state"], "pulling");
        assert_eq!(body["tag"], "dev-1");
        let id = body["id"].as_str().unwrap().to_owned();
        let (status, body) = a
            .call(
                true,
                Method::POST,
                "/admin/update",
                Some(json!({"tag": "dev-2"})),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let (status, body) = a
            .call(
                true,
                Method::POST,
                "/admin/update",
                Some(json!({"tag": "a b"})),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (status, body) = a.call(true, Method::GET, "/admin/updates", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["items"][0]["id"], id);
        assert_eq!(
            body["items"][0]["log_path"],
            format!("/srv/perry/deploy/.generated/update/{id}.log")
        );
        wait_for(|| async { a.env.docker.updater_spec(&id).is_some() }).await;
    }

    #[tokio::test]
    async fn a_server_that_cannot_update_answers_501() {
        let a = api(false).await;
        let (status, body) = a
            .call(
                true,
                Method::POST,
                "/admin/update",
                Some(json!({"tag": "t"})),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
        assert_eq!(body["code"], "update_unavailable");
        let _ = &a.state;
    }

    #[tokio::test]
    async fn the_list_and_the_start_give_the_reason_when_the_settings_are_missing() {
        let a = api_with(env_with(timing(), false).await, true).await;
        for (method, path, body) in [
            (Method::GET, "/admin/updates", None),
            (Method::POST, "/admin/update", Some(json!({"tag": "t"}))),
        ] {
            let (status, body) = a.call(true, method, path, body).await;
            assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
            assert_eq!(body["code"], "update_unavailable");
            assert!(
                body["message"].as_str().unwrap().contains("no stack"),
                "{body}"
            );
        }
    }

    #[tokio::test]
    async fn the_tool_request_needs_a_session_of_an_admin() {
        use crate::api::updates::runner_start;
        use perry_protocol::runner::RunnerResponse;
        let a = api(true).await;
        let (ws, sid) = session(&a.env.db).await;
        let session_id: perry_protocol::SessionId = sid.parse().unwrap();
        let ws_id: perry_protocol::WorkspaceId = ws.id.parse().unwrap();
        // The session of an admin starts the update, and the row keeps the session.
        let answer = runner_start(&a.state, ws_id, session_id, "dev-9".into()).await;
        let RunnerResponse::UpdateStarted { update_id } = answer else {
            panic!("{answer:?}");
        };
        let row = a.env.db.get_update(&update_id).await.unwrap().unwrap();
        assert_eq!(row.session_id.as_deref(), Some(sid.as_str()));
        // A second one: conflict.
        let answer = runner_start(&a.state, ws_id, session_id, "dev-10".into()).await;
        assert!(matches!(answer, RunnerResponse::Error { ref code, .. } if code == "conflict"));
        // Another workspace may not use the session.
        let other: perry_protocol::WorkspaceId =
            "0190b000-0000-7000-8000-000000000001".parse().unwrap();
        let answer = runner_start(&a.state, other, session_id, "dev-11".into()).await;
        assert!(matches!(answer, RunnerResponse::Error { ref code, .. } if code == "not_found"));
        // The user is not an admin any more: forbidden.
        let b = api(true).await;
        let (ws, sid) = session(&b.env.db).await;
        sqlx::query("UPDATE users SET is_admin = 0")
            .execute(b.env.db.pool())
            .await
            .unwrap();
        let answer = runner_start(
            &b.state,
            ws.id.parse().unwrap(),
            sid.parse().unwrap(),
            "dev-9".into(),
        )
        .await;
        assert!(matches!(answer, RunnerResponse::Error { ref code, .. } if code == "forbidden"));
        assert!(b.env.db.list_updates(5).await.unwrap().is_empty());
    }
}

// ---- review fixes ----

fn plain(to_ws: &str) -> NewUpdate {
    NewUpdate {
        tag: Some("t".into()),
        from_server_image: "s:o".into(),
        to_server_image: "s:t".into(),
        from_workspace_image: "w:o".into(),
        to_workspace_image: to_ws.into(),
        from_executor_image: "e:o".into(),
        to_executor_image: "e:t".into(),
        session_id: None,
    }
}

#[tokio::test]
async fn an_update_without_a_session_gets_its_rollout_after_a_restart() {
    let e = env().await;
    let (ws, _) = session(&e.db).await;
    e.db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace:old".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let row =
        e.db.create_update(plain("localhost:5050/perry-workspace:t"))
            .await
            .unwrap();
    e.db.finish_update(&row.id, UpdateState::Done, None)
        .await
        .unwrap();
    // The server stopped before the rollout ended: the row is final and not told.
    e.mgr.recover().await;
    assert!(e.rollout.checks.lock().unwrap().contains(&ws.id));
    let w = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(
        w.image_override.as_deref(),
        Some("localhost:5050/perry-workspace:t")
    );
    assert!(
        e.db.get_update(&row.id)
            .await
            .unwrap()
            .unwrap()
            .told_at
            .is_some()
    );
}

#[tokio::test]
async fn an_old_result_does_not_undo_a_newer_update() {
    let e = env().await;
    let (_, sid) = session(&e.db).await;
    let mut a = plain("w:a");
    a.session_id = Some(sid);
    let a = e.db.create_update(a).await.unwrap();
    e.db.finish_update(&a.id, UpdateState::Done, None)
        .await
        .unwrap();
    let b = e.db.create_update(plain("w:b")).await.unwrap();
    e.db.finish_update(&b.id, UpdateState::Done, None)
        .await
        .unwrap();
    e.db.mark_update_told(&b.id).await.unwrap();
    e.mgr.recover().await;
    // A is told, but its image is not the default.
    assert_eq!(e.rollout.told.lock().unwrap().len(), 1);
    assert_ne!(e.mgr.workspace_default(), "w:a");
    assert_eq!(*e.host.default_image.lock().unwrap(), None);
}

#[tokio::test]
async fn a_workspace_that_stays_busy_falls_back_when_its_late_change_fails() {
    let e = env().await;
    let (ws, sid) = session(&e.db).await;
    e.db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace-dev:dev".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Busy for the wait, then the new container does not start.
    e.rollout.outcomes.lock().unwrap().insert(
        ws.id.clone(),
        vec![
            DriftOutcome::Busy,
            DriftOutcome::Busy,
            DriftOutcome::Busy,
            DriftOutcome::Busy,
            DriftOutcome::Busy,
            DriftOutcome::Busy,
            DriftOutcome::Failed("late".into()),
        ],
    );
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    assert!(e.rollout.told.lock().unwrap()[0].1.contains("is busy"));
    wait_for(|| async { !e.rollout.recreated.lock().unwrap().is_empty() }).await;
    let w = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(w.image_override.as_deref(), Some("perry-workspace-dev:dev"));
}

async fn override_env() -> (Env, crate::db::Workspace, String) {
    let e = env().await;
    let (ws, sid) = session(&e.db).await;
    e.db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            image_override: Some(Some("localhost:5050/perry-workspace-dev:dev-good".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    (e, ws, sid)
}

#[tokio::test]
async fn an_update_pulls_the_new_image_of_a_retagged_override_before_the_swap() {
    let (e, ws, sid) = override_env().await;
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    // The pull happened in the pull phase, before the result of the updater.
    let new = "localhost:5050/perry-workspace-dev:dev-new";
    assert!(e.docker.state().pulled.iter().any(|i| i == new));
    // The override changes only in the rollout, after `done`.
    let before = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(
        before.image_override.as_deref(),
        Some("localhost:5050/perry-workspace-dev:dev-good")
    );
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    let after = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(after.image_override.as_deref(), Some(new));
}

#[tokio::test]
async fn a_failed_pull_of_an_override_keeps_the_old_override_and_adds_a_note() {
    let (e, ws, sid) = override_env().await;
    e.docker.state().fail_pull = Some("perry-workspace-dev".into());
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    // The update itself goes on.
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    let after = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(
        after.image_override.as_deref(),
        Some("localhost:5050/perry-workspace-dev:dev-good")
    );
    let text = e.rollout.told.lock().unwrap()[0].1.clone();
    assert!(text.contains("The update to dev-new finished."));
    assert!(text.contains("The workspace demo keeps localhost:5050/perry-workspace-dev:dev-good"));
    assert!(text.contains("the new image is not available"));
}

#[tokio::test]
async fn the_rollout_pulls_an_override_image_that_the_pull_phase_missed() {
    let (e, ws, sid) = override_env().await;
    // The pull in the pull phase fails once. The rollout pulls again.
    e.docker.state().fail_pull = Some("perry-workspace-dev".into());
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("dev-new")
        })
        .await
        .unwrap();
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    e.docker.state().fail_pull = None;
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    let after = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(
        after.image_override.as_deref(),
        Some("localhost:5050/perry-workspace-dev:dev-new")
    );
}

// ---- a server in one container (WI-125) ----

mod container_mode {
    use super::*;
    use bollard::models::{
        ContainerConfig, ContainerInspectResponse, EndpointSettings, HostConfig, MountPoint,
        NetworkSettings,
    };

    const OWN_ID: &str = "3f2a9c0b1d4e5f60718293a4b5c6d7e8f9011223344556677889900aabbccdde";

    fn own_inspect(network: &str, mount: &str, network_mode: &str) -> ContainerInspectResponse {
        ContainerInspectResponse {
            id: Some(OWN_ID.into()),
            name: Some("/perry-server".into()),
            image: Some("sha256:ownimage".into()),
            config: Some(ContainerConfig {
                user: Some("perry".into()),
                image: Some("localhost:5050/perry-server:dev-old".into()),
                ..Default::default()
            }),
            host_config: Some(HostConfig {
                network_mode: Some(network_mode.into()),
                group_add: Some(vec!["999".into()]),
                ..Default::default()
            }),
            network_settings: Some(NetworkSettings {
                networks: Some(HashMap::from([(
                    network.to_owned(),
                    EndpointSettings::default(),
                )])),
                ..Default::default()
            }),
            mounts: Some(vec![MountPoint {
                destination: Some(mount.into()),
                ..Default::default()
            }]),
            ..Default::default()
        }
    }

    /// An env whose server runs in one container. `inspect` is the inspect data of it.
    async fn env_container(
        inspect: impl FnOnce(&std::path::Path) -> ContainerInspectResponse,
    ) -> Env {
        let dir_for_mount = std::cell::RefCell::new(PathBuf::new());
        let e = env_build(timing(), |update_dir, data_dir| {
            *dir_for_mount.borrow_mut() = data_dir.clone();
            Some(UpdateSettings {
                deploy_dir: PathBuf::new(),
                env_file: PathBuf::new(),
                project: String::new(),
                host_update_dir: update_dir.clone(),
                update_dir,
                data_dir,
                registry: "localhost:5050".into(),
                server_image: "localhost:5050/perry-server:dev-old".into(),
                running_image_id: "sha256:ownimage".into(),
                updater_image: String::new(),
                network: "perry-net".into(),
                health_url: String::new(),
                docker_socket: String::new(),
                container: Some(ContainerMode {
                    id: OWN_ID.into(),
                    name: "perry-server".into(),
                    image_id: "sha256:ownimage".into(),
                    port: 8080,
                }),
            })
        })
        .await;
        let data = dir_for_mount.borrow().clone();
        e.docker
            .state()
            .full
            .insert(OWN_ID.to_owned(), inspect(&data));
        e
    }

    fn good(data: &std::path::Path) -> ContainerInspectResponse {
        // The temporary directory is below its parent. The mount is the parent.
        let mount = data.parent().unwrap().display().to_string();
        own_inspect("perry-net", &mount, "perry-net")
    }

    #[tokio::test]
    async fn an_update_starts_a_helper_with_the_mounts_of_the_server() {
        let e = env_container(good).await;
        let row = e.mgr.start(tag("dev-new")).await.unwrap();
        wait_for(|| async {
            e.docker
                .state()
                .containers
                .contains_key(&updater_name(&row.id))
        })
        .await;
        // Only the server and the workspace image are pulled.
        {
            let s = e.docker.state();
            assert!(
                s.pulled
                    .contains(&"localhost:5050/perry-server:dev-new".to_owned())
            );
            assert!(
                s.pulled
                    .contains(&"localhost:5050/perry-workspace:dev-new".to_owned())
            );
            assert!(
                s.pulled
                    .iter()
                    .all(|p| !p.contains("executor") && !p.contains("docker:"))
            );
        }
        assert_eq!(state_of(&e, &row.id).await, UpdateState::Started);
        assert!(
            e.dir
                .path()
                .join("data")
                .join(format!("perry.db.pre-{}", row.id))
                .exists()
        );
        let (name, body) = e.docker.state().bodies[0].clone();
        assert_eq!(name, updater_name(&row.id));
        // The image is the image of the running server (not a name that can move).
        assert_eq!(body.image.as_deref(), Some("sha256:ownimage"));
        assert_eq!(
            body.cmd.unwrap(),
            [
                "update-container".to_owned(),
                "--dir".to_owned(),
                e.update_dir().display().to_string(),
                "--id".to_owned(),
                row.id.clone()
            ]
        );
        assert_eq!(body.user.as_deref(), Some("perry"));
        let host = body.host_config.unwrap();
        assert_eq!(host.volumes_from.unwrap(), [OWN_ID]);
        assert_eq!(host.group_add.unwrap(), ["999"]);
        assert_eq!(host.network_mode.as_deref(), Some("perry-net"));
        assert_eq!(host.auto_remove, None);
        // The parameter file names the container by its full ID.
        let text =
            std::fs::read_to_string(container::params_path(&e.update_dir(), &row.id)).unwrap();
        let params: container::Params = serde_json::from_str(&text).unwrap();
        assert_eq!(params.old_container_id, OWN_ID);
        assert_eq!(params.old_image_id, "sha256:ownimage");
        assert_eq!(params.name, "perry-server");
        assert_eq!(
            params.to_server_image,
            "localhost:5050/perry-server:dev-new"
        );
        assert_eq!(
            params.to_workspace_image,
            "localhost:5050/perry-workspace:dev-new"
        );
        assert_eq!(params.network, "perry-net");
        assert_eq!(params.port, 8080);
        // A result of the helper finishes the row. The helper container is removed.
        e.docker
            .state()
            .containers
            .get_mut(&updater_name(&row.id))
            .unwrap()
            .0
            .running = false;
        e.write_result(&row.id, "rolled_back\nthe new server did not answer\n");
        wait_state(&e, &row.id, UpdateState::RolledBack).await;
        wait_for(|| async {
            !e.docker
                .state()
                .containers
                .contains_key(&updater_name(&row.id))
        })
        .await;
    }

    #[tokio::test]
    async fn a_container_with_the_helper_name_but_no_label_is_not_used_or_removed() {
        let e = env_container(good).await;
        let row = e.mgr.start(tag("dev-new")).await.unwrap();
        wait_for(|| async { e.docker.state().bodies.len() == 1 }).await;
        // Put a stranger with the same name and no label in the place of the helper.
        let name = updater_name(&row.id);
        {
            let mut s = e.docker.state();
            let (info, spec) = s.containers.get(&name).cloned().unwrap();
            let mut stranger = info;
            stranger.labels = Labels::new();
            stranger.running = false;
            s.containers.insert(name.clone(), (stranger, spec));
        }
        let before = e.docker.state().bodies.len();
        // The watch finds no result and no running helper. It must not remove the stranger.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(e.docker.state().bodies.len(), before);
        assert!(e.docker.state().containers.contains_key(&name));
        wait_state(&e, &row.id, UpdateState::Failed).await;
        assert!(e.docker.state().containers.contains_key(&name));
    }

    #[tokio::test]
    async fn a_missing_result_runs_the_helper_again_with_resume() {
        let e = env_container(good).await;
        let row = e.mgr.start(tag("dev-new")).await.unwrap();
        wait_for(|| async { e.docker.state().bodies.len() == 1 }).await;
        // The helper container is gone with no result.
        e.docker.stop_updater(&row.id);
        wait_for(|| async { e.docker.state().bodies.len() == 2 }).await;
        let cmd = e.docker.state().bodies[1].1.cmd.clone().unwrap();
        assert_eq!(cmd.last().map(String::as_str), Some("--resume"));
    }

    async fn failed_before_any_change(e: &Env, needle: &str) {
        let row = e.mgr.start(tag("dev-new")).await.unwrap();
        wait_state(e, &row.id, UpdateState::Failed).await;
        let reason =
            e.db.get_update(&row.id)
                .await
                .unwrap()
                .unwrap()
                .reason
                .unwrap();
        assert!(reason.contains(needle), "{reason}");
        assert!(e.docker.state().bodies.is_empty());
        assert!(
            !e.dir
                .path()
                .join("data")
                .join(format!("perry.db.pre-{}", row.id))
                .exists()
        );
    }

    #[tokio::test]
    async fn a_local_image_is_used_and_the_same_image_is_refused_in_one_container() {
        let e = env_container(good).await;
        let local = "ghcr.io/x/perry-server:dev1";
        e.docker
            .state()
            .local
            .insert(local.to_owned(), "sha256:ownimage".to_owned());
        e.docker.state().local.insert(
            "ghcr.io/x/perry-workspace:dev1".to_owned(),
            "sha256:w".to_owned(),
        );
        // The same image ID as the running container: refused, and nothing is pulled.
        let row = e.mgr.start(tag(local)).await.unwrap();
        wait_state(&e, &row.id, UpdateState::Failed).await;
        let reason =
            e.db.get_update(&row.id)
                .await
                .unwrap()
                .unwrap()
                .reason
                .unwrap();
        assert!(reason.contains("already runs this image"), "{reason}");
        assert!(e.docker.state().pulled.is_empty());
        assert!(e.docker.state().bodies.is_empty());
        // Another image ID: the helper starts, and nothing is pulled (no executor, no updater).
        e.docker
            .state()
            .local
            .insert(local.to_owned(), "sha256:new".to_owned());
        let row = e.mgr.start(tag(local)).await.unwrap();
        wait_for(|| async {
            e.docker
                .state()
                .containers
                .contains_key(&updater_name(&row.id))
        })
        .await;
        assert!(e.docker.state().pulled.is_empty());
    }

    #[tokio::test]
    async fn a_server_in_one_container_needs_no_executor_image() {
        let e = env_container(good).await;
        let digest = format!("ghcr.io/x/perry-server@sha256:{}", "a".repeat(64));
        e.mgr
            .start(StartInput {
                server_image: Some(digest),
                workspace_image: Some("ghcr.io/x/perry-workspace:dev1".into()),
                ..Default::default()
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_container_that_cannot_be_copied_fails_before_the_backup() {
        let e = env_container(|d| {
            let mount = d.parent().unwrap().display().to_string();
            own_inspect("perry-net", &mount, "host")
        })
        .await;
        failed_before_any_change(&e, "cannot be updated").await;
    }

    #[tokio::test]
    async fn a_server_that_is_not_on_the_workspace_network_fails_before_the_backup() {
        let e = env_container(|d| {
            let mount = d.parent().unwrap().display().to_string();
            own_inspect("bridge", &mount, "bridge")
        })
        .await;
        failed_before_any_change(&e, "not on the network perry-net").await;
    }

    #[tokio::test]
    async fn a_data_directory_off_the_mounts_fails_before_the_backup() {
        let e = env_container(|_| own_inspect("perry-net", "/somewhere/else", "perry-net")).await;
        failed_before_any_change(&e, "not on a volume or a bind mount").await;
    }

    #[test]
    fn a_path_is_under_a_mount() {
        let mounts = vec!["/data".to_owned(), "/".to_owned()];
        assert!(under_mount(Path::new("/data/update"), &mounts));
        assert!(under_mount(Path::new("/data"), &mounts));
        assert!(!under_mount(Path::new("/database"), &mounts));
        assert!(!under_mount(Path::new("/tmp/x"), &mounts));
    }

    fn config(listen: &str) -> crate::config::ServerConfig {
        toml::from_str(&format!(
            "listen = \"{listen}\"\nbase_url = \"https://x\"\ndata_dir = \"/nonexistent\"\nsecrets_key_file = \"/k\"\n[auth]\nmode = \"dev\"\n"
        ))
        .unwrap_or_else(|e| panic!("config: {e}"))
    }

    fn own() -> ContainerInfo {
        ContainerInfo {
            id: OWN_ID.into(),
            name: "perry-server".into(),
            image: "ghcr.io/ssttevee/perry-server:0.1.0".into(),
            image_id: "sha256:ownimage".into(),
            labels: Labels::new(),
            env: vec![],
            running: true,
            ws_mount: None,
        }
    }

    #[test]
    fn a_server_in_one_container_finds_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config("0.0.0.0:8080");
        config.data_dir = dir.path().join("data");
        let none = |_: &str| None;
        let s = UpdateSettings::detect(&none, Some(&own()), &config).unwrap();
        let c = s.container.clone().unwrap();
        assert_eq!((c.id.as_str(), c.port), (OWN_ID, 8080));
        assert_eq!(s.update_dir, dir.path().join("data").join("update"));
        assert!(s.update_dir.is_dir());
        assert_eq!(s.server_image, "ghcr.io/ssttevee/perry-server:0.1.0");
        assert_eq!(s.registry, "ghcr.io/ssttevee");
        assert_eq!(
            s.images_for_tag("0.2.0").workspace,
            "ghcr.io/ssttevee/perry-workspace:0.2.0"
        );
        // A server that listens on the loopback address cannot be checked.
        config.listen = "127.0.0.1:8080".parse().unwrap();
        assert!(
            UpdateSettings::detect(&none, Some(&own()), &config)
                .unwrap_err()
                .contains("0.0.0.0")
        );
        // No own container: not available.
        config.listen = "0.0.0.0:8080".parse().unwrap();
        assert_eq!(
            UpdateSettings::detect(&none, None, &config).unwrap_err(),
            super::super::settings::SINGLE_CONTAINER_REASON
        );
        // The Compose labels win over the one-container mode.
        let mut with_labels = own();
        with_labels.labels.insert(
            "com.docker.compose.project.working_dir".into(),
            "/h/deploy".into(),
        );
        with_labels
            .labels
            .insert("com.docker.compose.project".into(), "perry".into());
        let env = |n: &str| {
            (n == "PERRY_UPDATE_DIR").then(|| dir.path().join("data").display().to_string())
        };
        let s = UpdateSettings::detect(&env, Some(&with_labels), &config).unwrap();
        assert!(s.container.is_none());
        assert_eq!(s.project, "perry");
    }
}
