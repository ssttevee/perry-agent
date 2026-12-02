//! Tests of the helper of the one-container update with a stateful fake Docker.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use bollard::models::{
    ContainerConfig, ContainerCreateBody, ContainerInspectResponse, ContainerState,
    ContainerStateStatusEnum, EndpointSettings, HostConfig, ImageConfig, ImageInspect,
    NetworkSettings, RestartPolicy, RestartPolicyNameEnum,
};

use super::container::*;
use crate::docker::spec_copy::LABEL_UPDATE_SERVER;
use crate::docker::{
    ContainerInfo, ContainerSpec, DockerApi, DockerError, Labels, VolumeInfo, VolumeSpec,
};

const OLD_ID: &str = "3f2a9c0b1d4e5f60718293a4b5c6d7e8f9011223344556677889900aabbccdde";
const OLD_IMAGE: &str = "sha256:oldimage";
const NEW_IMAGE: &str = "sha256:newimage";
const NET: &str = "perry-net";

fn s(v: &[&str]) -> Option<Vec<String>> {
    Some(v.iter().map(|x| (*x).to_owned()).collect())
}

#[derive(Default)]
struct State {
    containers: Vec<ContainerInspectResponse>,
    calls: Vec<String>,
    /// Calls that fail: `stop`, `create`, `rename`, `start_new`, `start_old`, `connect`.
    fail: HashSet<&'static str>,
    /// The new container exits at once when it starts.
    crash_new: bool,
    next_ip: u8,
    counter: u32,
}

#[derive(Default)]
struct Fake(Mutex<State>);

impl Fake {
    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn add_old(&self, name: &str, running: bool) {
        let c = ContainerInspectResponse {
            id: Some(OLD_ID.into()),
            name: Some(format!("/{name}")),
            image: Some(OLD_IMAGE.into()),
            state: Some(ContainerState {
                running: Some(running),
                status: Some(if running {
                    ContainerStateStatusEnum::RUNNING
                } else {
                    ContainerStateStatusEnum::EXITED
                }),
                ..Default::default()
            }),
            config: Some(ContainerConfig {
                image: Some("ghcr.io/x/perry-server:old".into()),
                env: s(&["PERRY_BASE_URL=https://perry.example.org"]),
                ..Default::default()
            }),
            host_config: Some(HostConfig {
                network_mode: Some(NET.into()),
                binds: s(&["perry-data:/data"]),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                    maximum_retry_count: None,
                }),
                ..Default::default()
            }),
            network_settings: Some(NetworkSettings {
                networks: Some(HashMap::from([
                    (
                        NET.to_owned(),
                        EndpointSettings {
                            aliases: s(&["perry-server"]),
                            ip_address: Some("10.0.0.2".into()),
                            ..Default::default()
                        },
                    ),
                    ("other".to_owned(), EndpointSettings::default()),
                ])),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.st().containers.push(c);
    }

    fn find(&self, key: &str) -> Option<ContainerInspectResponse> {
        self.st()
            .containers
            .iter()
            .find(|c| c.id.as_deref() == Some(key) || c.name.as_deref() == Some(&format!("/{key}")))
            .cloned()
    }

    fn running_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .st()
            .containers
            .iter()
            .filter(|c| c.state.as_ref().and_then(|s| s.running).unwrap_or(false))
            .map(|c| c.name.clone().unwrap().trim_start_matches('/').to_owned())
            .collect();
        v.sort();
        v
    }

    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .st()
            .containers
            .iter()
            .map(|c| c.name.clone().unwrap().trim_start_matches('/').to_owned())
            .collect();
        v.sort();
        v
    }

    fn calls(&self) -> Vec<String> {
        self.st().calls.clone()
    }

    fn mutate(&self, key: &str, f: impl FnOnce(&mut ContainerInspectResponse)) -> bool {
        let mut st = self.st();
        for c in st.containers.iter_mut() {
            if c.id.as_deref() == Some(key) || c.name.as_deref() == Some(&format!("/{key}")) {
                f(c);
                return true;
            }
        }
        false
    }
}

fn err(what: &str) -> DockerError {
    DockerError::Other(format!("{what} failed"))
}

#[async_trait]
impl DockerApi for Fake {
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
    async fn inspect_image(&self, _: &str) -> Result<Option<String>, DockerError> {
        Ok(None)
    }
    async fn pull_image(&self, _: &str) -> Result<(), DockerError> {
        Ok(())
    }
    async fn create_container(&self, _: &ContainerSpec) -> Result<String, DockerError> {
        unimplemented!()
    }
    async fn inspect_container(&self, _: &str) -> Result<Option<ContainerInfo>, DockerError> {
        unimplemented!()
    }
    async fn list_containers(&self, _: &Labels) -> Result<Vec<ContainerInfo>, DockerError> {
        Ok(vec![])
    }
    async fn start_container(&self, id: &str) -> Result<(), DockerError> {
        let is_new = self
            .find(id)
            .is_some_and(|c| c.id.as_deref() != Some(OLD_ID));
        self.st()
            .calls
            .push(format!("start {}", if is_new { "new" } else { "old" }));
        let fail = self
            .st()
            .fail
            .contains(if is_new { "start_new" } else { "start_old" });
        if fail {
            return Err(err("start"));
        }
        let crash = is_new && self.st().crash_new;
        let ip = {
            let mut st = self.st();
            st.next_ip += 1;
            format!("10.0.1.{}", st.next_ip)
        };
        let found = self.mutate(id, |c| {
            c.state = Some(ContainerState {
                running: Some(!crash),
                status: Some(if crash {
                    ContainerStateStatusEnum::EXITED
                } else {
                    ContainerStateStatusEnum::RUNNING
                }),
                exit_code: Some(if crash { 1 } else { 0 }),
                ..Default::default()
            });
            if is_new
                && let Some(nets) = c
                    .network_settings
                    .as_mut()
                    .and_then(|n| n.networks.as_mut())
                && let Some(ep) = nets.get_mut(NET)
            {
                ep.ip_address = Some(ip.clone());
            }
        });
        if found {
            Ok(())
        } else {
            Err(DockerError::NotFound)
        }
    }
    async fn stop_container(&self, id: &str, _: u64) -> Result<(), DockerError> {
        self.st().calls.push(format!("stop {id}"));
        if self.st().fail.contains("stop") && id == OLD_ID {
            return Err(err("stop"));
        }
        self.mutate(id, |c| {
            c.state = Some(ContainerState {
                running: Some(false),
                status: Some(ContainerStateStatusEnum::EXITED),
                ..Default::default()
            })
        });
        Ok(())
    }
    async fn remove_container(&self, id: &str) -> Result<(), DockerError> {
        self.st().calls.push(format!("remove {id}"));
        self.st().containers.retain(|c| c.id.as_deref() != Some(id));
        Ok(())
    }
    async fn inspect_container_full(
        &self,
        key: &str,
    ) -> Result<Option<ContainerInspectResponse>, DockerError> {
        Ok(self.find(key))
    }
    async fn inspect_image_full(&self, r: &str) -> Result<Option<ImageInspect>, DockerError> {
        let id = match r {
            OLD_IMAGE => OLD_IMAGE,
            "ghcr.io/x/perry-server:new" => NEW_IMAGE,
            _ => return Ok(None),
        };
        Ok(Some(ImageInspect {
            id: Some(id.into()),
            config: Some(ImageConfig::default()),
            ..Default::default()
        }))
    }
    async fn create_container_body(
        &self,
        name: &str,
        body: ContainerCreateBody,
    ) -> Result<String, DockerError> {
        self.st().calls.push("create".to_owned());
        if self.st().fail.contains("create") {
            return Err(err("create"));
        }
        let id = {
            let mut st = self.st();
            st.counter += 1;
            format!("{:064x}", st.counter)
        };
        let nets = body
            .networking_config
            .and_then(|n| n.endpoints_config)
            .unwrap_or_default();
        self.st().containers.push(ContainerInspectResponse {
            id: Some(id.clone()),
            name: Some(format!("/{name}")),
            image: Some(NEW_IMAGE.into()),
            state: Some(ContainerState {
                running: Some(false),
                status: Some(ContainerStateStatusEnum::CREATED),
                ..Default::default()
            }),
            config: Some(ContainerConfig {
                labels: body.labels,
                env: body.env,
                ..Default::default()
            }),
            host_config: body.host_config,
            network_settings: Some(NetworkSettings {
                networks: Some(nets),
                ..Default::default()
            }),
            ..Default::default()
        });
        Ok(id)
    }
    async fn rename_container(&self, id: &str, new_name: &str) -> Result<(), DockerError> {
        self.st().calls.push(format!("rename {new_name}"));
        if self.st().fail.contains("rename") {
            return Err(err("rename"));
        }
        let clash = self
            .st()
            .containers
            .iter()
            .any(|c| c.name.as_deref() == Some(&format!("/{new_name}")));
        if clash {
            return Err(DockerError::Conflict("name in use".into()));
        }
        self.mutate(id, |c| c.name = Some(format!("/{new_name}")));
        Ok(())
    }
    async fn set_restart_policy(&self, id: &str, policy: RestartPolicy) -> Result<(), DockerError> {
        self.st().calls.push(format!("policy {:?}", policy.name));
        self.mutate(id, |c| {
            if let Some(h) = c.host_config.as_mut() {
                h.restart_policy = Some(policy);
            }
        });
        Ok(())
    }
    async fn connect_to_network_with(
        &self,
        id: &str,
        network: &str,
        endpoint: EndpointSettings,
    ) -> Result<(), DockerError> {
        self.st().calls.push(format!("connect {network}"));
        if self.st().fail.contains("connect") {
            return Err(err("connect"));
        }
        self.mutate(id, |c| {
            if let Some(n) = c.network_settings.as_mut() {
                n.networks
                    .get_or_insert_with(Default::default)
                    .insert(network.to_owned(), endpoint);
            }
        });
        Ok(())
    }
    async fn kill_container(&self, id: &str) -> Result<(), DockerError> {
        self.st().calls.push(format!("kill {id}"));
        Ok(())
    }
}

/// A probe that says yes for the addresses in its set (any address when the flag is set).
#[derive(Default)]
struct FakeProbe {
    all: bool,
    refuse: Mutex<Vec<String>>,
}

#[async_trait]
impl Probe for FakeProbe {
    async fn ok(&self, url: &str) -> bool {
        self.all
            && !self
                .refuse
                .lock()
                .unwrap()
                .iter()
                .any(|r| url.contains(r.as_str()))
    }
}

struct Env {
    dir: tempfile::TempDir,
    docker: Fake,
    probe: FakeProbe,
}

fn params() -> Params {
    Params {
        id: "u1".into(),
        name: "perry-server".into(),
        old_container_id: OLD_ID.into(),
        old_image_id: OLD_IMAGE.into(),
        to_server_image: "ghcr.io/x/perry-server:new".into(),
        to_workspace_image: "ghcr.io/x/perry-workspace:new".into(),
        data_dir: String::new(),
        network: NET.into(),
        port: 8080,
        timeout_secs: 1,
    }
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The database and its copy (the copy has other content).
        std::fs::write(dir.path().join("perry.db"), "new data").unwrap();
        std::fs::write(dir.path().join("perry.db-wal"), "wal").unwrap();
        std::fs::write(dir.path().join("perry.db-shm"), "shm").unwrap();
        std::fs::write(dir.path().join("perry.db.pre-u1"), "old data").unwrap();
        let docker = Fake::default();
        docker.add_old("perry-server", true);
        Self {
            dir,
            docker,
            probe: FakeProbe {
                all: true,
                ..Default::default()
            },
        }
    }

    fn helper(&self) -> Helper<'_> {
        let mut p = params();
        p.data_dir = self.dir.path().display().to_string();
        Helper {
            docker: &self.docker,
            probe: &self.probe,
            dir: self.dir.path().to_path_buf(),
            params: p,
            timing: HelperTiming {
                poll: Duration::from_millis(5),
                stop_secs: 1,
            },
        }
    }

    fn file(&self, ext: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(format!("u1.{ext}"))).unwrap_or_default()
    }

    fn exists(&self, name: &str) -> bool {
        self.dir.path().join(name).exists()
    }

    fn db(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("perry.db")).unwrap()
    }
}

#[tokio::test]
async fn a_good_update_swaps_the_container_and_removes_the_old_one() {
    let e = Env::new();
    assert_eq!(e.helper().run(false).await, Some(Final::Done));
    assert_eq!(e.file("result"), "done\n\n");
    assert_eq!(e.file("state"), "done\n");
    // One container, with the old name, the new image and the label of the update.
    assert_eq!(e.docker.names(), ["perry-server"]);
    let new = e.docker.find("perry-server").unwrap();
    assert_ne!(new.id.as_deref(), Some(OLD_ID));
    assert_eq!(new.image.as_deref(), Some(NEW_IMAGE));
    let labels = new.config.unwrap().labels.unwrap();
    assert_eq!(
        labels.get(LABEL_UPDATE_SERVER).map(String::as_str),
        Some("u1")
    );
    // The other network is connected before the start.
    let calls = e.docker.calls();
    let pos = |t: &str| {
        calls
            .iter()
            .position(|c| c == t)
            .unwrap_or_else(|| panic!("{t}: {calls:?}"))
    };
    assert!(pos("rename perry-server-pre-u1") < pos("create"));
    assert!(pos("connect other") < pos("start new"));
    assert!(calls.contains(&format!("remove {OLD_ID}")));
    // The database is not touched.
    assert_eq!(e.db(), "new data");
    // The plan (it has the environment) is removed.
    assert!(!e.exists("u1.plan.json"));
    // A second run does nothing.
    assert_eq!(e.helper().run(true).await, None);
}

#[tokio::test]
async fn a_failed_create_puts_the_old_server_back_and_keeps_the_database() {
    let e = Env::new();
    e.docker.st().fail.insert("create");
    assert_eq!(e.helper().run(false).await, Some(Final::RolledBack));
    assert!(
        e.file("result")
            .starts_with("rolled_back\ncannot create the new container")
    );
    assert_eq!(e.docker.names(), ["perry-server"]);
    let old = e.docker.find("perry-server").unwrap();
    assert_eq!(old.id.as_deref(), Some(OLD_ID));
    assert!(old.state.unwrap().running.unwrap());
    // The restart policy is back.
    assert_eq!(
        old.host_config.unwrap().restart_policy.unwrap().name,
        Some(RestartPolicyNameEnum::UNLESS_STOPPED)
    );
    // The new server never ran: the database stays as it is.
    assert_eq!(e.db(), "new data");
}

#[tokio::test]
async fn a_new_server_that_exits_gives_a_rollback_with_the_database_copy() {
    let e = Env::new();
    e.docker.st().crash_new = true;
    assert_eq!(e.helper().run(false).await, Some(Final::RolledBack));
    assert!(
        e.file("result")
            .starts_with("rolled_back\nthe container stopped with the exit code 1")
    );
    assert_eq!(e.docker.names(), ["perry-server"]);
    assert_eq!(
        e.docker.find("perry-server").unwrap().id.as_deref(),
        Some(OLD_ID)
    );
    assert_eq!(e.docker.running_names(), ["perry-server"]);
    // The copy is back and the files of the log are gone.
    assert_eq!(e.db(), "old data");
    assert!(!e.exists("perry.db-wal"));
    assert!(!e.exists("perry.db-shm"));
    assert!(!e.exists("perry.db.restore"));
}

#[tokio::test]
async fn a_new_server_that_does_not_answer_gives_a_rollback() {
    let mut e = Env::new();
    // The new container gets an address 10.0.1.x. It never answers. The old one answers.
    e.probe = FakeProbe {
        all: true,
        refuse: Mutex::new(vec!["10.0.1.".to_owned()]),
    };
    assert_eq!(e.helper().run(false).await, Some(Final::RolledBack));
    assert!(
        e.file("result")
            .contains("did not run and answer in 1 seconds")
    );
    assert_eq!(e.db(), "old data");
    assert_eq!(e.docker.running_names(), ["perry-server"]);
    assert_eq!(
        e.docker.find("perry-server").unwrap().id.as_deref(),
        Some(OLD_ID)
    );
}

#[tokio::test]
async fn a_failed_stop_rolls_back_without_a_swap() {
    let e = Env::new();
    e.docker.st().fail.insert("stop");
    assert_eq!(e.helper().run(false).await, Some(Final::RolledBack));
    assert_eq!(e.docker.names(), ["perry-server"]);
    assert!(!e.docker.calls().contains(&"create".to_owned()));
    assert_eq!(e.db(), "new data");
}

#[tokio::test]
async fn an_old_server_that_does_not_start_again_gives_failed() {
    let e = Env::new();
    e.docker.st().fail.insert("create");
    e.docker.st().fail.insert("start_old");
    assert_eq!(e.helper().run(false).await, Some(Final::Failed));
    let result = e.file("result");
    assert!(result.starts_with("failed\n"), "{result}");
    assert!(result.contains("The rollback failed: the old server did not start"));
}

#[tokio::test]
async fn a_gone_old_container_gives_failed_and_the_database_is_not_changed() {
    let e = Env::new();
    e.docker.st().containers.clear();
    assert_eq!(e.helper().run(false).await, Some(Final::Failed));
    assert!(e.file("result").contains("the old container is gone"));
    assert_eq!(e.db(), "new data");
}

#[tokio::test]
async fn a_container_that_cannot_be_copied_is_not_stopped() {
    let e = Env::new();
    e.docker.mutate("perry-server", |c| {
        c.host_config.as_mut().unwrap().network_mode = Some("host".into());
    });
    assert_eq!(e.helper().run(false).await, Some(Final::Failed));
    assert!(e.file("result").contains("Nothing changed"));
    assert!(e.docker.calls().iter().all(|c| !c.starts_with("stop")));
    assert_eq!(e.docker.running_names(), ["perry-server"]);
}

#[tokio::test]
async fn another_image_than_expected_stops_the_update_with_no_change() {
    let e = Env::new();
    e.docker
        .mutate("perry-server", |c| c.image = Some("sha256:other".into()));
    assert_eq!(e.helper().run(false).await, Some(Final::Failed));
    assert!(e.docker.calls().is_empty());
}

#[tokio::test]
async fn a_missing_new_image_stops_the_update_with_no_change() {
    let e = Env::new();
    let mut h = e.helper();
    h.params.to_server_image = "ghcr.io/x/perry-server:none".into();
    assert_eq!(h.run(false).await, Some(Final::Failed));
    assert!(e.docker.calls().is_empty());
}

#[tokio::test]
async fn another_container_with_the_name_is_not_changed() {
    let e = Env::new();
    // The old container is already renamed (a stopped run), and a stranger has the name.
    e.docker.mutate("perry-server", |c| {
        c.name = Some("/perry-server-pre-u1".into());
        c.state.as_mut().unwrap().running = Some(false);
    });
    e.docker.st().containers.push(ContainerInspectResponse {
        id: Some("f".repeat(64)),
        name: Some("/perry-server".into()),
        state: Some(ContainerState {
            running: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    });
    // The old container cannot get its name back. The result is failed. The stranger stays.
    assert_eq!(e.helper().run(true).await, Some(Final::Failed));
    assert!(e.docker.find(&"f".repeat(64)).is_some());
    assert!(
        e.docker
            .calls()
            .iter()
            .all(|c| !c.contains(&"f".repeat(64)))
    );
}

#[tokio::test]
async fn a_run_after_the_swap_continues_and_does_not_stop_the_old_container_again() {
    // The state of a helper that stopped after the rename: the old container has the
    // temporary name and is stopped. There is no plan file yet.
    let e = Env::new();
    e.docker.mutate("perry-server", |c| {
        c.name = Some("/perry-server-pre-u1".into());
        c.state.as_mut().unwrap().running = Some(false);
    });
    assert_eq!(e.helper().run(true).await, Some(Final::Done));
    assert!(e.docker.calls().iter().all(|c| !c.starts_with("stop")));
    assert_eq!(e.file("result"), "done\n\n");
    assert_eq!(e.docker.names(), ["perry-server"]);
}

#[tokio::test]
async fn an_old_container_that_was_started_again_is_stopped_before_the_new_one_starts() {
    let e = Env::new();
    // The helper stopped after the rename. Someone started the old container again.
    e.docker.mutate("perry-server", |c| {
        c.name = Some("/perry-server-pre-u1".into());
    });
    assert_eq!(e.helper().run(true).await, Some(Final::Done));
    let calls = e.docker.calls();
    let stop = calls
        .iter()
        .position(|c| c == &format!("stop {OLD_ID}"))
        .unwrap();
    let start = calls.iter().position(|c| c == "start new").unwrap();
    assert!(stop < start, "{calls:?}");
}

#[tokio::test]
async fn a_created_but_not_started_new_container_is_used_again() {
    let e = Env::new();
    // Run until the new container is created, then stop the helper: a failed start.
    e.docker.st().fail.insert("start_new");
    assert_eq!(e.helper().run(false).await, Some(Final::RolledBack));
    // Now the same case by hand: a rollback marker is not there, so start again from a clean
    // state with an existing new container.
    let e = Env::new();
    let h = e.helper();
    // Make the swap by hand: stop, rename, create.
    e.docker.mutate("perry-server", |c| {
        c.name = Some("/perry-server-pre-u1".into());
        c.state.as_mut().unwrap().running = Some(false);
    });
    let n = e
        .docker
        .create_container_body(
            "perry-server",
            ContainerCreateBody {
                labels: Some(HashMap::from([(
                    LABEL_UPDATE_SERVER.to_owned(),
                    "u1".to_owned(),
                )])),
                networking_config: Some(bollard::models::NetworkingConfig {
                    endpoints_config: Some(HashMap::from([(
                        NET.to_owned(),
                        EndpointSettings::default(),
                    )])),
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    e.docker.st().calls.clear();
    assert_eq!(h.run(true).await, Some(Final::Done));
    // No second container was created.
    assert!(!e.docker.calls().contains(&"create".to_owned()));
    assert!(e.docker.find(&n).is_some());
}

#[tokio::test]
async fn a_run_in_the_state_rolling_back_finishes_the_rollback() {
    let e = Env::new();
    std::fs::write(e.dir.path().join("u1.state"), "rolling_back\n").unwrap();
    std::fs::write(e.dir.path().join("u1.reason"), "the earlier reason\n").unwrap();
    std::fs::write(e.dir.path().join("u1.newran"), "1\n").unwrap();
    // The new container is gone already, the old one is renamed and stopped.
    e.docker.mutate("perry-server", |c| {
        c.name = Some("/perry-server-pre-u1".into());
        c.state.as_mut().unwrap().running = Some(false);
    });
    assert_eq!(e.helper().run(true).await, Some(Final::RolledBack));
    assert_eq!(e.file("result"), "rolled_back\nthe earlier reason\n");
    assert_eq!(e.db(), "old data");
    assert_eq!(e.docker.running_names(), ["perry-server"]);
    assert!(!e.exists("u1.newran"));
}

#[tokio::test]
async fn an_existing_result_ends_the_run_and_removes_the_old_container_after_done() {
    let e = Env::new();
    e.docker.mutate("perry-server", |c| {
        c.name = Some("/perry-server-pre-u1".into());
    });
    std::fs::write(e.dir.path().join("u1.result"), "done\n\n").unwrap();
    assert_eq!(e.helper().run(true).await, None);
    assert!(e.docker.names().is_empty());
    // After rolled_back, the old container stays.
    let e = Env::new();
    std::fs::write(e.dir.path().join("u1.result"), "rolled_back\nx\n").unwrap();
    assert_eq!(e.helper().run(true).await, None);
    assert_eq!(e.docker.names(), ["perry-server"]);
}

#[test]
fn the_parameters_are_checked() {
    let mut p = params();
    p.data_dir = "/data".into();
    assert!(p.check().is_ok());
    for bad in [
        Params {
            id: "a/b".into(),
            ..p.clone()
        },
        Params {
            id: String::new(),
            ..p.clone()
        },
        Params {
            name: "x y".into(),
            ..p.clone()
        },
        Params {
            old_container_id: "abc".into(),
            ..p.clone()
        },
        Params {
            network: String::new(),
            ..p.clone()
        },
        Params {
            port: 0,
            ..p.clone()
        },
    ] {
        assert!(bad.check().is_err(), "{bad:?}");
    }
    assert_eq!(p.pre_name(), "perry-server-pre-u1");
}
