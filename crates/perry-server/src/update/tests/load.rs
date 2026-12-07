//! Tests of the image load (WI-172): the copy from the Docker of a workspace container into the
//! Docker of the host, the REST route and the runner request. The fake Docker has no network
//! and no real daemon.

use std::collections::HashMap;

use futures_util::StreamExt;

use super::*;
use crate::docker::{ByteStream, ExecEnd, ExecOutput, ExecStream, LoadError};

/// The state of the fake daemon of the workspace container, and of the host side of a load.
pub(super) struct LoadState {
    /// The images of the daemon in the workspace container: name to image ID.
    pub ws_images: HashMap<String, String>,
    /// The chunks that `docker save` writes.
    pub chunks: Vec<Vec<u8>>,
    pub save_exit: i64,
    pub save_stderr: String,
    /// The stream gives an error after this many chunks.
    pub break_after: Option<usize>,
    /// The host load fails with this text after it read the stream.
    pub import_fail: Option<String>,
    /// The load answer has no image ID for this workspace image ID.
    pub archive_misses: Option<String>,
    /// The load answer has these lines for every image (instead of the real one).
    pub answer_override: Option<Vec<String>>,
    /// The sizes of the chunks that the host load read, one by one.
    pub import_chunk_sizes: Vec<usize>,
    /// How many times `docker save` started and how many times the host load ran.
    pub saves: usize,
    pub imports: usize,
    /// All commands that ran in the container.
    pub commands: Vec<Vec<String>>,
    /// The image IDs of all save commands, in order.
    pub saved_ids: Vec<String>,
    /// The tags that the host got: image, repo, tag.
    pub tags: Vec<(String, String, String)>,
    pub fail_tag: Option<String>,
    /// The stream gives its chunks and then waits for ever (a stalled `docker save`).
    pub stall: bool,
    /// Set when the stream of a save is dropped.
    pub stream_dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Sets a flag when it is dropped.
struct DropFlag(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Default for LoadState {
    fn default() -> Self {
        Self {
            ws_images: HashMap::new(),
            chunks: vec![vec![1; 10], vec![2; 20], vec![3; 30]],
            save_exit: 0,
            save_stderr: String::new(),
            break_after: None,
            import_fail: None,
            archive_misses: None,
            answer_override: None,
            import_chunk_sizes: Vec::new(),
            saves: 0,
            imports: 0,
            commands: Vec::new(),
            saved_ids: Vec::new(),
            tags: Vec::new(),
            fail_tag: None,
            stall: false,
            stream_dropped: Default::default(),
        }
    }
}

impl FakeDocker {
    pub(super) fn load_exec_collect(
        &self,
        container: &str,
        command: &[String],
    ) -> Result<ExecOutput, DockerError> {
        let mut s = self.state();
        if !s
            .containers
            .iter()
            .any(|(n, (i, _))| n == container || i.id == container)
        {
            return Err(DockerError::NotFound);
        }
        s.load.commands.push(command.to_vec());
        let strings: Vec<&str> = command.iter().map(String::as_str).collect();
        let ok = |stdout: &str| ExecOutput {
            end: ExecEnd {
                exit_code: Some(0),
                stderr: String::new(),
            },
            stdout: stdout.to_owned(),
        };
        match strings.as_slice() {
            [
                "docker",
                "image",
                "inspect",
                "--format",
                "{{.Id}}",
                "--",
                name,
            ] => Ok(match s.load.ws_images.get(*name) {
                Some(id) => ok(&format!("{id}\n")),
                None => ExecOutput {
                    end: ExecEnd {
                        exit_code: Some(1),
                        stderr: format!("Error: No such image: {name}\n"),
                    },
                    stdout: String::new(),
                },
            }),
            other => panic!("unexpected exec: {other:?}"),
        }
    }

    pub(super) fn load_exec_stream(
        &self,
        container: &str,
        command: &[String],
    ) -> Result<ExecStream, DockerError> {
        let mut s = self.state();
        if !s
            .containers
            .iter()
            .any(|(n, (i, _))| n == container || i.id == container)
        {
            return Err(DockerError::NotFound);
        }
        s.load.commands.push(command.to_vec());
        assert_eq!(&command[..4], ["docker", "image", "save", "--"]);
        s.load.saves += 1;
        s.load.saved_ids.extend(command[4..].iter().cloned());
        let break_after = s.load.break_after;
        let chunks: Vec<Result<bytes::Bytes, DockerError>> = s
            .load
            .chunks
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if break_after == Some(i) {
                    Err(DockerError::Other("connection reset".into()))
                } else {
                    Ok(bytes::Bytes::from(c.clone()))
                }
            })
            .collect();
        let broken = break_after.is_some_and(|n| n < chunks.len());
        let end = ExecEnd {
            exit_code: Some(s.load.save_exit),
            stderr: s.load.save_stderr.clone(),
        };
        // A stream that breaks stops at the error, as the real one does.
        let mut items = Vec::new();
        for item in chunks {
            let stop = item.is_err();
            items.push(item);
            if stop {
                break;
            }
        }
        let end_future = async move {
            if broken {
                Err(DockerError::Other("the exec reader stopped".into()))
            } else {
                Ok(end)
            }
        };
        let guard = DropFlag(s.load.stream_dropped.clone());
        let stall = s.load.stall;
        let stdout = futures_util::stream::iter(items)
            .chain(
                futures_util::stream::iter(stall.then_some(()))
                    .then(|()| std::future::pending::<Result<bytes::Bytes, DockerError>>()),
            )
            .map(move |item| {
                let _keep = &guard;
                item
            })
            .boxed();
        Ok(ExecStream {
            stdout,
            end: Box::pin(end_future),
        })
    }

    pub(super) async fn load_import(
        &self,
        mut archive: ByteStream,
    ) -> Result<Vec<String>, DockerError> {
        let mut sizes = Vec::new();
        let mut failed = None;
        while let Some(item) = archive.next().await {
            match item {
                Ok(bytes) => sizes.push(bytes.len()),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        let mut s = self.state();
        s.load.imports += 1;
        s.load.import_chunk_sizes.extend(sizes);
        if let Some(e) = failed {
            return Err(e);
        }
        if let Some(text) = s.load.import_fail.clone() {
            return Err(DockerError::Other(text));
        }
        // The image of the archive is now in the host, without a name. The host uses its own
        // ID (as a classic store does), which is not the ID of the workspace daemon.
        let id = s.load.saved_ids.last().cloned().unwrap_or_default();
        if let Some(lines) = s.load.answer_override.clone() {
            return Ok(lines);
        }
        if s.load.archive_misses.as_deref() == Some(id.as_str()) {
            return Ok(vec![]);
        }
        let host_id = host_id_of(&id);
        s.local.insert(host_id.clone(), host_id.clone());
        Ok(vec![host_id])
    }

    pub(super) fn load_tag(&self, image: &str, repo: &str, tag: &str) -> Result<(), DockerError> {
        let mut s = self.state();
        if s.load.fail_tag.as_deref() == Some(repo) {
            return Err(DockerError::Other("tag refused".into()));
        }
        s.load
            .tags
            .push((image.to_owned(), repo.to_owned(), tag.to_owned()));
        let id = s.local.get(image).cloned().unwrap_or_default();
        s.local.insert(format!("{repo}:{tag}"), id);
        Ok(())
    }
}

/// The ID that the fake host gives to an image of the workspace daemon.
pub(super) fn host_id_of(workspace_id: &str) -> String {
    format!("sha256:host-{}", workspace_id.trim_start_matches("sha256:"))
}

/// Put a running workspace container into the fake Docker.
fn add_container(docker: &FakeDocker, workspace_id: &str, labeled: bool, running: bool) {
    let name = crate::docker::container_name(workspace_id);
    let mut labels = Labels::new();
    if labeled {
        labels.insert("perry.managed".into(), "true".into());
        labels.insert("perry.workspace".into(), workspace_id.to_owned());
    }
    let info = ContainerInfo {
        id: format!("id-{name}"),
        name: name.clone(),
        image: "perry-workspace:dev".into(),
        image_id: String::new(),
        labels: labels.clone(),
        env: vec![],
        running,
        ws_mount: None,
    };
    let spec = ContainerSpec {
        name: name.clone(),
        image: info.image.clone(),
        env: vec![],
        labels,
        network: String::new(),
        network_alias: String::new(),
        binds: vec![],
        privileged: true,
        stop_timeout_secs: 0,
        restart_unless_stopped: false,
        command: vec![],
        auto_remove: false,
        limits: Default::default(),
    };
    docker.state().containers.insert(name, (info, spec));
}

fn images(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

/// A workspace with a running container and two images in its daemon.
async fn loaded_env() -> (Env, String) {
    let e = env().await;
    let (ws, _) = session(&e.db).await;
    add_container(&e.docker, &ws.id, true, true);
    {
        let mut s = e.docker.state();
        s.load
            .ws_images
            .insert("perry-server:dev-abc".into(), "sha256:server".into());
        s.load
            .ws_images
            .insert("perry-workspace:dev-abc".into(), "sha256:workspace".into());
        // The same image under a second name.
        s.load.ws_images.insert(
            "perry-workspace-dev:dev-abc".into(),
            "sha256:workspace".into(),
        );
    }
    (e, ws.id)
}

#[tokio::test]
async fn a_load_streams_the_archive_and_tags_after_the_end() {
    let (e, ws) = loaded_env().await;
    let names = images(&[
        "perry-server:dev-abc",
        "perry-workspace:dev-abc",
        "perry-workspace-dev:dev-abc",
    ]);
    let loaded = e.mgr.load_images(&ws, &names).await.unwrap();
    assert_eq!(
        loaded
            .iter()
            .map(|i| (i.name.as_str(), i.id.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("perry-server:dev-abc", "sha256:host-server"),
            ("perry-workspace:dev-abc", "sha256:host-workspace"),
            ("perry-workspace-dev:dev-abc", "sha256:host-workspace"),
        ]
    );
    let s = e.docker.state();
    // One archive for each distinct ID (so the host answer has one ID), by ID, not by name.
    assert_eq!(s.load.saved_ids, vec!["sha256:server", "sha256:workspace"]);
    // The host read the chunks one by one. It never got one big buffer.
    assert_eq!(s.load.import_chunk_sizes, vec![10, 20, 30, 10, 20, 30]);
    assert_eq!((s.load.saves, s.load.imports), (2, 2));
    // The names came after the load, by the ID of the host (not the ID of the workspace).
    assert_eq!(
        s.load.tags,
        vec![
            (
                "sha256:host-server".into(),
                "perry-server".into(),
                "dev-abc".into()
            ),
            (
                "sha256:host-workspace".into(),
                "perry-workspace".into(),
                "dev-abc".into()
            ),
            (
                "sha256:host-workspace".into(),
                "perry-workspace-dev".into(),
                "dev-abc".into()
            ),
        ]
    );
    // The name rules of the update find the image after the load (WI-172 point 5).
    assert!(s.local.contains_key("perry-server:dev-abc"));
}

#[tokio::test]
async fn a_missing_image_is_not_found_and_nothing_runs() {
    let (e, ws) = loaded_env().await;
    let err = e
        .mgr
        .load_images(
            &ws,
            &images(&["perry-server:dev-abc", "perry-server:dev-nope"]),
        )
        .await
        .unwrap_err();
    assert_eq!(err, LoadError::NotFound("perry-server:dev-nope".into()));
    let s = e.docker.state();
    assert_eq!((s.load.saves, s.load.imports), (0, 0));
    assert!(s.load.tags.is_empty());
}

#[tokio::test]
async fn a_failed_save_changes_no_name_of_the_host() {
    let (e, ws) = loaded_env().await;
    {
        let mut s = e.docker.state();
        s.load.save_exit = 1;
        s.load.save_stderr = "error: disk is full\n".into();
    }
    let err = e
        .mgr
        .load_images(&ws, &images(&["perry-server:dev-abc"]))
        .await
        .unwrap_err();
    let LoadError::Failed(text) = err else {
        panic!("wrong error: {err:?}");
    };
    assert!(text.contains("docker save failed"), "{text}");
    assert!(text.contains("exit code 1"), "{text}");
    assert!(text.contains("disk is full"), "{text}");
    assert!(e.docker.state().load.tags.is_empty());
}

#[tokio::test]
async fn a_stream_that_breaks_gives_a_clear_error_and_no_names() {
    let (e, ws) = loaded_env().await;
    e.docker.state().load.break_after = Some(1);
    let err = e
        .mgr
        .load_images(&ws, &images(&["perry-server:dev-abc"]))
        .await
        .unwrap_err();
    let LoadError::Failed(text) = err else {
        panic!("wrong error: {err:?}");
    };
    assert!(text.contains("the load into the host failed"), "{text}");
    assert!(text.contains("connection reset"), "{text}");
    let s = e.docker.state();
    assert_eq!(s.load.import_chunk_sizes, vec![10]);
    assert!(s.load.tags.is_empty());
}

#[tokio::test]
async fn a_host_without_space_is_reported_as_no_space() {
    let (e, ws) = loaded_env().await;
    e.docker.state().load.import_fail =
        Some("write /var/lib/docker/tmp: No space left on device".into());
    let err = e
        .mgr
        .load_images(&ws, &images(&["perry-server:dev-abc"]))
        .await
        .unwrap_err();
    assert!(matches!(err, LoadError::NoSpace(_)), "{err:?}");
    assert!(err.to_string().contains("No space left on device"));
    assert!(e.docker.state().load.tags.is_empty());
}

#[tokio::test]
async fn an_answer_without_an_image_id_fails_before_the_names() {
    let (e, ws) = loaded_env().await;
    e.docker.state().load.archive_misses = Some("sha256:workspace".into());
    let err = e
        .mgr
        .load_images(
            &ws,
            &images(&["perry-server:dev-abc", "perry-workspace:dev-abc"]),
        )
        .await
        .unwrap_err();
    let LoadError::Failed(text) = err else {
        panic!("wrong error: {err:?}");
    };
    assert!(text.contains("did not report an image ID"), "{text}");
    assert!(text.contains("sha256:workspace"), "{text}");
    // Not one name changed, also not the name of the image that did load.
    assert!(e.docker.state().load.tags.is_empty());
}

#[tokio::test]
async fn an_answer_with_two_image_ids_is_refused() {
    let (e, ws) = loaded_env().await;
    e.docker.state().load.answer_override = Some(vec!["sha256:a".into(), "sha256:b".into()]);
    let err = e
        .mgr
        .load_images(&ws, &images(&["perry-server:dev-abc"]))
        .await
        .unwrap_err();
    let LoadError::Failed(text) = err else {
        panic!("wrong error: {err:?}");
    };
    assert!(text.contains("unexpected answer"), "{text}");
    assert!(e.docker.state().load.tags.is_empty());
}

#[tokio::test]
async fn a_second_load_that_fails_leaves_no_name_of_the_first() {
    let (e, ws) = loaded_env().await;
    e.docker.state().load.archive_misses = Some("sha256:workspace".into());
    let names = images(&["perry-server:dev-abc", "perry-workspace:dev-abc"]);
    assert!(e.mgr.load_images(&ws, &names).await.is_err());
    let s = e.docker.state();
    assert_eq!((s.load.saves, s.load.imports), (2, 2));
    assert!(s.load.tags.is_empty());
}

#[tokio::test]
async fn a_workspace_container_that_is_not_usable_is_unavailable() {
    let e = env().await;
    let (ws, _) = session(&e.db).await;
    let names = images(&["perry-server:dev-abc"]);
    // No container.
    let err = e.mgr.load_images(&ws.id, &names).await.unwrap_err();
    assert!(matches!(err, LoadError::Unavailable(_)), "{err:?}");
    // A container that is stopped.
    add_container(&e.docker, &ws.id, true, false);
    let err = e.mgr.load_images(&ws.id, &names).await.unwrap_err();
    assert!(err.to_string().contains("not running"), "{err}");
    // A container with the right name and without the Perry labels.
    add_container(&e.docker, &ws.id, false, true);
    let err = e.mgr.load_images(&ws.id, &names).await.unwrap_err();
    assert!(err.to_string().contains("no Perry labels"), "{err}");
    assert!(e.docker.state().load.commands.is_empty());
}

#[tokio::test]
async fn bad_names_are_refused_before_any_docker_call() {
    let (e, ws) = loaded_env().await;
    for bad in [
        images(&[]),
        images(&["--all"]),
        images(&["perry-server@sha256:abc"]),
        images(&["Perry-Server:dev"]),
        images(&["a", "b c"]),
    ] {
        let err = e.mgr.load_images(&ws, &bad).await.unwrap_err();
        assert!(matches!(err, LoadError::Invalid(_)), "{bad:?}: {err:?}");
    }
    assert!(e.docker.state().load.commands.is_empty());
}

#[tokio::test]
async fn a_stalled_load_stops_at_the_deadline_and_frees_the_lock() {
    let (e, ws) = loaded_env().await;
    e.docker.state().load.stall = true;
    let err = e
        .mgr
        .load_images_within(
            &ws,
            &images(&["perry-server:dev-abc"]),
            std::time::Duration::from_millis(200),
        )
        .await
        .unwrap_err();
    let LoadError::Failed(text) = err else {
        panic!("wrong error: {err:?}");
    };
    assert!(text.contains("did not end"), "{text}");
    {
        let s = e.docker.state();
        // The stream is dropped, so the save ends. No name changed.
        assert!(
            s.load
                .stream_dropped
                .load(std::sync::atomic::Ordering::SeqCst)
        );
        assert!(s.load.tags.is_empty());
    }
    // The lock is free: the next load works.
    e.docker.state().load.stall = false;
    e.mgr
        .load_images(&ws, &images(&["perry-server:dev-abc"]))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_second_load_at_the_same_time_gets_busy() {
    let (e, ws) = loaded_env().await;
    let guard = e.mgr.load_lock.lock().await;
    let err = e
        .mgr
        .load_images(&ws, &images(&["perry-server:dev-abc"]))
        .await
        .unwrap_err();
    assert_eq!(err, LoadError::Busy);
    drop(guard);
    e.mgr
        .load_images(&ws, &images(&["perry-server:dev-abc"]))
        .await
        .unwrap();
}

// ---- the REST route ----

mod route {
    use super::super::api::{Api, api};
    use super::*;
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    async fn prepared() -> (Api, String) {
        let a = api(true).await;
        let (ws, _) = session(&a.env.db).await;
        add_container(&a.env.docker, &ws.id, true, true);
        {
            let mut s = a.env.docker.state();
            s.load
                .ws_images
                .insert("perry-server:dev-abc".into(), "sha256:server".into());
        }
        (a, ws.id)
    }

    const PATH: &str = "/admin/images/load";

    #[tokio::test]
    async fn an_admin_loads_images_and_gets_names_and_ids() {
        let (a, ws) = prepared().await;
        let (status, body) = a
            .call(
                true,
                Method::POST,
                PATH,
                Some(json!({"workspace": ws, "images": ["perry-server:dev-abc"]})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({"images": [{"name": "perry-server:dev-abc", "id": "sha256:host-server"}]})
        );
        assert_eq!(a.env.docker.state().load.tags.len(), 1);
    }

    #[tokio::test]
    async fn only_an_instance_admin_can_load() {
        let (a, ws) = prepared().await;
        let (status, _) = a
            .call(
                false,
                Method::POST,
                PATH,
                Some(json!({"workspace": ws, "images": ["perry-server:dev-abc"]})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(a.env.docker.state().load.saves, 0);
    }

    #[tokio::test]
    async fn the_route_maps_the_errors_to_status_codes() {
        let (a, ws) = prepared().await;
        let post = |workspace: &str, names: serde_json::Value| {
            let body = json!({"workspace": workspace, "images": names});
            let a = &a;
            async move { a.call(true, Method::POST, PATH, Some(body)).await }
        };
        // 400: a bad name, and an empty list.
        assert_eq!(post(&ws, json!(["--all"])).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(post(&ws, json!([])).await.0, StatusCode::BAD_REQUEST);
        // 404: an unknown workspace, and an image that is not in the workspace daemon.
        assert_eq!(
            post("no-such-workspace", json!(["perry-server:dev-abc"]))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let (status, body) = post(&ws, json!(["perry-server:dev-nope"])).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("perry-server:dev-nope"),
            "{body}"
        );
        // 502 with the Docker error, and 507 for no space.
        a.env.docker.state().load.import_fail = Some("layer is bad".into());
        let (status, body) = post(&ws, json!(["perry-server:dev-abc"])).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(body["message"].as_str().unwrap().contains("layer is bad"));
        a.env.docker.state().load.import_fail = Some("no space left on device".into());
        assert_eq!(
            post(&ws, json!(["perry-server:dev-abc"])).await.0,
            StatusCode::INSUFFICIENT_STORAGE
        );
        // 503: the container does not run.
        a.env
            .docker
            .state()
            .containers
            .values_mut()
            .for_each(|(i, _)| i.running = false);
        assert_eq!(
            post(&ws, json!(["perry-server:dev-abc"])).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn a_server_without_a_manager_cannot_load() {
        let a = api(false).await;
        let (status, _) = a
            .call(
                true,
                Method::POST,
                PATH,
                Some(json!({"workspace": "w", "images": ["a"]})),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    }
}

// ---- the runner request ----

mod runner {
    use super::*;
    use crate::api::updates::runner_load_images as run;
    use perry_protocol::runner::RunnerResponse;
    use perry_protocol::{SessionId, WorkspaceId};

    async fn state_with_manager(e: &Env) -> crate::api::AppState {
        let state = crate::api::AppState::new(
            e.db.clone(),
            std::sync::Arc::new(crate::api::fake::FakeRunner::new()),
            &crate::api::ApiConfig::default(),
        );
        assert!(state.updates.set(e.mgr.clone()).is_ok());
        state
    }

    fn ids(ws: &str, session: &str) -> (WorkspaceId, SessionId) {
        (ws.parse().unwrap(), session.parse().unwrap())
    }

    #[tokio::test]
    async fn the_session_of_an_admin_loads_from_its_own_workspace() {
        let e = env().await;
        let (ws, sid) = session(&e.db).await;
        add_container(&e.docker, &ws.id, true, true);
        e.docker
            .state()
            .load
            .ws_images
            .insert("perry-server:dev-abc".into(), "sha256:server".into());
        let state = state_with_manager(&e).await;
        let (w, s) = ids(&ws.id, &sid);
        match run(&state, w, s, images(&["perry-server:dev-abc"])).await {
            RunnerResponse::ImagesLoaded { images } => {
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].id, "sha256:host-server");
            }
            other => panic!("wrong answer: {other:?}"),
        }
        // A missing image is `not_found`, a bad name is `invalid_request`.
        let (w, s) = ids(&ws.id, &sid);
        match run(&state, w, s, images(&["perry-server:dev-nope"])).await {
            RunnerResponse::Error { code, .. } => assert_eq!(code, "not_found"),
            other => panic!("wrong answer: {other:?}"),
        }
        let (w, s) = ids(&ws.id, &sid);
        match run(&state, w, s, images(&["-x"])).await {
            RunnerResponse::Error { code, .. } => assert_eq!(code, "invalid_request"),
            other => panic!("wrong answer: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_session_that_is_not_an_admin_or_not_in_the_workspace_is_refused() {
        let e = env().await;
        let (ws, sid) = session(&e.db).await;
        add_container(&e.docker, &ws.id, true, true);
        let state = state_with_manager(&e).await;
        // The creator is not an admin any more.
        let user = e.db.get_session(&sid).await.unwrap().unwrap().created_by;
        e.db.set_user_admin(&user, false).await.unwrap();
        let (w, s) = ids(&ws.id, &sid);
        match run(&state, w, s, images(&["perry-server:dev-abc"])).await {
            RunnerResponse::Error { code, .. } => assert_eq!(code, "forbidden"),
            other => panic!("wrong answer: {other:?}"),
        }
        // A runner of another workspace cannot use the session.
        let (_, s) = ids(&ws.id, &sid);
        let other_workspace: WorkspaceId = "0190b000-0000-7000-8000-000000000001".parse().unwrap();
        match run(
            &state,
            other_workspace,
            s,
            images(&["perry-server:dev-abc"]),
        )
        .await
        {
            RunnerResponse::Error { code, .. } => assert_eq!(code, "not_found"),
            other => panic!("wrong answer: {other:?}"),
        }
        assert_eq!(e.docker.state().load.saves, 0);
    }
}

// ---- the update with the names of a load (WI-172 point 5) ----

/// An update with the full local name `perry-server:dev-abc` (no registry prefix) finds the
/// loaded images in the Docker of the host. It pulls none of them. A dev override moves to the
/// matching local `perry-workspace-dev` image.
#[tokio::test]
async fn an_update_with_local_names_uses_the_loaded_images_and_moves_a_dev_override() {
    let e = env().await;
    let (ws, sid) = session(&e.db).await;
    e.db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            image_override: Some(Some("perry-workspace-dev:dev-old".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // The images that `perry_load_images` put into the host Docker.
    {
        let mut s = e.docker.state();
        for name in [
            "perry-server:dev-abc",
            "perry-workspace:dev-abc",
            "perry-workspace-dev:dev-abc",
            "perry-executor:dev-abc",
        ] {
            s.local.insert(name.to_owned(), format!("sha256:{name}"));
        }
    }
    let row = e
        .mgr
        .start(StartInput {
            session_id: Some(sid),
            ..tag("perry-server:dev-abc")
        })
        .await
        .unwrap();
    assert_eq!(row.to_server_image, "perry-server:dev-abc");
    assert_eq!(row.to_workspace_image, "perry-workspace:dev-abc");
    assert_eq!(row.to_executor_image, "perry-executor:dev-abc");
    // The row has no tag: the value was an image name.
    assert_eq!(row.tag, None);
    wait_for(|| async { e.docker.updater_spec(&row.id).is_some() }).await;
    // Only the updater image is pulled. The three local images are not.
    assert_eq!(
        e.docker.state().pulled,
        vec!["docker:27.5.1-cli".to_owned()]
    );
    e.write_result(&row.id, "done\n");
    wait_for(|| async { !e.rollout.told.lock().unwrap().is_empty() }).await;
    let moved = e.db.get_workspace(&ws.id).await.unwrap().unwrap();
    assert_eq!(
        moved.image_override.as_deref(),
        Some("perry-workspace-dev:dev-abc")
    );
    assert_eq!(e.mgr.workspace_default(), "perry-workspace:dev-abc");
}

/// A tag value without `:` and without `/` is a tag, not a name. `perry-server` alone would
/// look for `<registry>/perry-perry-server`. The tool text tells the agent to give the tag.
#[tokio::test]
async fn a_server_name_needs_its_tag_or_it_is_read_as_a_tag() {
    use crate::update::settings::is_image_name;
    assert!(is_image_name("perry-server:dev-abc"));
    assert!(!is_image_name("perry-server"));
}
