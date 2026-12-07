//! The [`DockerApi`] implementation on `bollard`.

use std::collections::HashMap;

use async_trait::async_trait;
use bollard::Docker;
use bollard::errors::Error;
use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, ContainerSummary, EndpointSettings, HostConfig,
    ImageInspect, NetworkConnectRequest, NetworkCreateRequest, NetworkingConfig, RestartPolicy,
    RestartPolicyNameEnum, VolumeCreateRequest,
};
use bollard::query_parameters::{
    CreateImageOptions, ListContainersOptions, ListVolumesOptions, LogsOptionsBuilder,
    RemoveContainerOptions, RemoveVolumeOptions, StopContainerOptions,
};

use super::api::{
    ByteStream, ContainerInfo, ContainerSpec, DockerApi, DockerError, EXEC_TEXT_LIMIT, ExecEnd,
    ExecOutput, ExecStream, HelperResult, HelperSpec, Labels, VolumeInfo, VolumeSpec, WsMount,
};

/// Docker access through the local socket (or `DOCKER_HOST`).
#[derive(Clone)]
pub struct BollardDocker {
    docker: Docker,
}

impl BollardDocker {
    /// Connect with the local defaults. This does not contact the daemon yet.
    pub fn connect_local() -> Result<Self, DockerError> {
        Ok(Self {
            docker: Docker::connect_with_local_defaults().map_err(map_err)?,
        })
    }

    pub fn new(docker: Docker) -> Self {
        Self { docker }
    }
}

fn map_err(e: Error) -> DockerError {
    match e {
        Error::DockerResponseServerError {
            status_code: 404, ..
        } => DockerError::NotFound,
        Error::DockerResponseServerError {
            status_code: 304, ..
        } => DockerError::NotModified,
        Error::DockerResponseServerError {
            status_code: 409,
            message,
        } => DockerError::Conflict(message),
        Error::IOError { err } => DockerError::Unavailable(err.to_string()),
        other => DockerError::Other(other.to_string()),
    }
}

/// Docker answers 304 when the container is already started or stopped. That is success.
fn not_modified_ok(r: Result<(), DockerError>) -> Result<(), DockerError> {
    match r {
        Err(DockerError::NotModified) => Ok(()),
        other => other,
    }
}

fn label_filter(labels: &Labels) -> HashMap<String, Vec<String>> {
    let list = labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
    HashMap::from([("label".to_owned(), list)])
}

fn to_map(labels: &Labels) -> HashMap<String, String> {
    labels.clone().into_iter().collect()
}

fn from_map(labels: Option<HashMap<String, String>>) -> Labels {
    labels.unwrap_or_default().into_iter().collect()
}

/// The source of the `/ws` mount of an inspected container.
fn ws_mount_of(c: &ContainerInspectResponse) -> Option<WsMount> {
    let m = c
        .mounts
        .as_ref()?
        .iter()
        .find(|m| m.destination.as_deref() == Some("/ws"))?;
    match m.typ.as_deref() {
        Some("volume") => Some(WsMount::Volume(m.name.clone().unwrap_or_default())),
        Some("bind") => Some(WsMount::Folder(m.source.clone().unwrap_or_default())),
        _ => None,
    }
}

fn from_inspect(c: ContainerInspectResponse) -> ContainerInfo {
    let ws_mount = ws_mount_of(&c);
    let config = c.config.unwrap_or_default();
    ContainerInfo {
        id: c.id.unwrap_or_default(),
        name: c
            .name
            .unwrap_or_default()
            .trim_start_matches('/')
            .to_owned(),
        image: config.image.unwrap_or_default(),
        image_id: c.image.unwrap_or_default(),
        labels: from_map(config.labels),
        env: config.env.unwrap_or_default(),
        running: c.state.and_then(|s| s.running).unwrap_or(false),
        ws_mount,
    }
}

fn from_summary(c: ContainerSummary) -> ContainerInfo {
    use bollard::models::ContainerSummaryStateEnum as S;
    ContainerInfo {
        id: c.id.unwrap_or_default(),
        name: c
            .names
            .and_then(|n| n.into_iter().next())
            .unwrap_or_default()
            .trim_start_matches('/')
            .to_owned(),
        image: c.image.unwrap_or_default(),
        image_id: c.image_id.unwrap_or_default(),
        labels: from_map(c.labels),
        env: Vec::new(),
        running: matches!(c.state, Some(S::RUNNING) | Some(S::RESTARTING)),
        ws_mount: None,
    }
}

#[async_trait]
impl DockerApi for BollardDocker {
    async fn ensure_network(&self, name: &str) -> Result<(), DockerError> {
        match self.docker.inspect_network(name, None).await {
            Ok(_) => return Ok(()),
            Err(e) => match map_err(e) {
                DockerError::NotFound => {}
                other => return Err(other),
            },
        }
        let req = NetworkCreateRequest {
            name: name.to_owned(),
            driver: Some("bridge".to_owned()),
            ..Default::default()
        };
        match self.docker.create_network(req).await {
            Ok(_) => Ok(()),
            // Another caller created it between the two calls.
            Err(e) => match map_err(e) {
                DockerError::Conflict(_) => Ok(()),
                other => Err(other),
            },
        }
    }

    async fn connect_to_network(
        &self,
        container: &str,
        network: &str,
    ) -> Result<bool, DockerError> {
        let on_network = |c: &ContainerInspectResponse| {
            c.network_settings
                .as_ref()
                .and_then(|n| n.networks.as_ref())
                .is_some_and(|n| n.contains_key(network))
        };
        let current = self
            .docker
            .inspect_container(container, None)
            .await
            .map_err(map_err)?;
        if on_network(&current) {
            return Ok(false);
        }
        let req = NetworkConnectRequest {
            container: container.to_owned(),
            endpoint_config: None,
        };
        match self.docker.connect_network(network, req).await {
            Ok(()) => Ok(true),
            Err(e) => {
                // Another caller joined between the two calls: that is success.
                let err = map_err(e);
                let now = self
                    .docker
                    .inspect_container(container, None)
                    .await
                    .map_err(map_err)?;
                if on_network(&now) {
                    Ok(false)
                } else {
                    Err(err)
                }
            }
        }
    }

    async fn create_volume(&self, spec: &VolumeSpec) -> Result<(), DockerError> {
        let req = VolumeCreateRequest {
            name: Some(spec.name.clone()),
            labels: Some(to_map(&spec.labels)),
            ..Default::default()
        };
        self.docker.create_volume(req).await.map_err(map_err)?;
        Ok(())
    }

    async fn inspect_volume(&self, name: &str) -> Result<Option<VolumeInfo>, DockerError> {
        match self.docker.inspect_volume(name).await {
            Ok(v) => Ok(Some(VolumeInfo {
                name: v.name,
                labels: v.labels.into_iter().collect(),
            })),
            Err(e) => match map_err(e) {
                DockerError::NotFound => Ok(None),
                other => Err(other),
            },
        }
    }

    async fn list_volumes(&self, labels: &Labels) -> Result<Vec<VolumeInfo>, DockerError> {
        let options = ListVolumesOptions {
            filters: Some(label_filter(labels)),
        };
        let res = self
            .docker
            .list_volumes(Some(options))
            .await
            .map_err(map_err)?;
        Ok(res
            .volumes
            .unwrap_or_default()
            .into_iter()
            .map(|v| VolumeInfo {
                name: v.name,
                labels: v.labels.into_iter().collect(),
            })
            .collect())
    }

    async fn remove_volume(&self, name: &str) -> Result<(), DockerError> {
        self.docker
            .remove_volume(name, Some(RemoveVolumeOptions { force: false }))
            .await
            .map_err(map_err)
    }

    async fn inspect_image(&self, reference: &str) -> Result<Option<String>, DockerError> {
        match self.docker.inspect_image(reference).await {
            Ok(image) => Ok(image.id),
            Err(e) => match map_err(e) {
                DockerError::NotFound => Ok(None),
                other => Err(other),
            },
        }
    }

    async fn pull_image(&self, reference: &str) -> Result<(), DockerError> {
        use futures_util::StreamExt;
        let options = CreateImageOptions {
            from_image: Some(reference.to_owned()),
            ..Default::default()
        };
        let mut stream = self.docker.create_image(Some(options), None, None);
        while let Some(item) = stream.next().await {
            let info = item.map_err(|e| match map_err(e) {
                DockerError::NotFound => {
                    DockerError::Other("the registry has no such image".into())
                }
                other => other,
            })?;
            // Docker can report a failure inside the stream.
            if let Some(detail) = info.error_detail.as_ref().and_then(|d| d.message.clone()) {
                return Err(DockerError::Other(detail));
            }
        }
        Ok(())
    }

    async fn create_container(&self, spec: &ContainerSpec) -> Result<String, DockerError> {
        let host_config = host_config(spec);
        let networking = NetworkingConfig {
            endpoints_config: Some(HashMap::from([(
                spec.network.clone(),
                EndpointSettings {
                    aliases: Some(vec![spec.network_alias.clone()]),
                    ..Default::default()
                },
            )])),
        };
        let body = ContainerCreateBody {
            image: Some(spec.image.clone()),
            env: Some(spec.env.clone()),
            cmd: (!spec.command.is_empty()).then(|| spec.command.clone()),
            labels: Some(to_map(&spec.labels)),
            stop_timeout: Some(spec.stop_timeout_secs as i64),
            host_config: Some(host_config),
            networking_config: Some(networking),
            ..Default::default()
        };
        let options = bollard::query_parameters::CreateContainerOptions {
            name: Some(spec.name.clone()),
            platform: String::new(),
        };
        let res = self
            .docker
            .create_container(Some(options), body)
            .await
            .map_err(map_err)?;
        Ok(res.id)
    }

    async fn inspect_container(
        &self,
        name_or_id: &str,
    ) -> Result<Option<ContainerInfo>, DockerError> {
        match self.docker.inspect_container(name_or_id, None).await {
            Ok(c) => Ok(Some(from_inspect(c))),
            Err(e) => match map_err(e) {
                DockerError::NotFound => Ok(None),
                other => Err(other),
            },
        }
    }

    async fn list_containers(&self, labels: &Labels) -> Result<Vec<ContainerInfo>, DockerError> {
        let options = ListContainersOptions {
            all: true,
            filters: Some(label_filter(labels)),
            ..Default::default()
        };
        let list = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(map_err)?;
        Ok(list.into_iter().map(from_summary).collect())
    }

    async fn start_container(&self, id: &str) -> Result<(), DockerError> {
        // Docker answers 304 when the container runs already. That is success.
        not_modified_ok(self.docker.start_container(id, None).await.map_err(map_err))
    }

    async fn stop_container(&self, id: &str, timeout_secs: u64) -> Result<(), DockerError> {
        let options = StopContainerOptions {
            signal: None,
            t: Some(timeout_secs as i32),
        };
        let r = self
            .docker
            .stop_container(id, Some(options))
            .await
            .map_err(map_err);
        not_modified_ok(r)
    }

    async fn remove_container(&self, id: &str) -> Result<(), DockerError> {
        let options = RemoveContainerOptions {
            v: false,
            force: true,
            link: false,
        };
        self.docker
            .remove_container(id, Some(options))
            .await
            .map_err(map_err)
    }

    async fn inspect_container_full(
        &self,
        name_or_id: &str,
    ) -> Result<Option<ContainerInspectResponse>, DockerError> {
        match self.docker.inspect_container(name_or_id, None).await {
            Ok(c) => Ok(Some(c)),
            Err(e) => match map_err(e) {
                DockerError::NotFound => Ok(None),
                other => Err(other),
            },
        }
    }

    async fn inspect_image_full(
        &self,
        reference: &str,
    ) -> Result<Option<ImageInspect>, DockerError> {
        match self.docker.inspect_image(reference).await {
            Ok(image) => Ok(Some(image)),
            Err(e) => match map_err(e) {
                DockerError::NotFound => Ok(None),
                other => Err(other),
            },
        }
    }

    async fn create_container_body(
        &self,
        name: &str,
        body: ContainerCreateBody,
    ) -> Result<String, DockerError> {
        let options = bollard::query_parameters::CreateContainerOptions {
            name: Some(name.to_owned()),
            platform: String::new(),
        };
        let res = self
            .docker
            .create_container(Some(options), body)
            .await
            .map_err(map_err)?;
        Ok(res.id)
    }

    async fn rename_container(&self, id: &str, new_name: &str) -> Result<(), DockerError> {
        let options = bollard::query_parameters::RenameContainerOptions {
            name: new_name.to_owned(),
        };
        self.docker
            .rename_container(id, options)
            .await
            .map_err(map_err)
    }

    async fn set_restart_policy(&self, id: &str, policy: RestartPolicy) -> Result<(), DockerError> {
        let body = bollard::models::ContainerUpdateBody {
            restart_policy: Some(policy),
            ..Default::default()
        };
        self.docker
            .update_container(id, body)
            .await
            .map_err(map_err)
    }

    async fn connect_to_network_with(
        &self,
        container: &str,
        network: &str,
        endpoint: EndpointSettings,
    ) -> Result<(), DockerError> {
        let req = NetworkConnectRequest {
            container: container.to_owned(),
            endpoint_config: Some(endpoint),
        };
        self.docker
            .connect_network(network, req)
            .await
            .map_err(map_err)
    }

    async fn kill_container(&self, id: &str) -> Result<(), DockerError> {
        self.docker.kill_container(id, None).await.map_err(map_err)
    }

    async fn run_helper(&self, spec: &HelperSpec) -> Result<HelperResult, DockerError> {
        use futures_util::StreamExt;
        let body = ContainerCreateBody {
            image: Some(spec.image.clone()),
            entrypoint: Some(spec.command.clone()),
            cmd: Some(Vec::new()),
            env: Some(spec.env.clone()),
            labels: Some(HashMap::from([(
                "perry.helper".to_owned(),
                "true".to_owned(),
            )])),
            host_config: Some(HostConfig {
                binds: Some(spec.binds.clone()),
                network_mode: Some("none".to_owned()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let options = bollard::query_parameters::CreateContainerOptions {
            name: Some(spec.name.clone()),
            platform: String::new(),
        };
        let id = self
            .docker
            .create_container(Some(options), body)
            .await
            .map_err(map_err)?
            .id;
        let result = async {
            self.docker
                .start_container(&id, None)
                .await
                .map_err(map_err)?;
            let mut exit_code = None;
            let mut wait = self.docker.wait_container(&id, None);
            while let Some(item) = wait.next().await {
                match item {
                    Ok(r) => exit_code = Some(r.status_code),
                    Err(Error::DockerContainerWaitError { code, .. }) => exit_code = Some(code),
                    Err(e) => return Err(map_err(e)),
                }
            }
            // No status is not a success.
            let exit_code = exit_code.ok_or_else(|| {
                DockerError::Other("Docker gave no exit status for the helper".to_owned())
            })?;
            let logs = LogsOptionsBuilder::default()
                .stdout(true)
                .stderr(true)
                .tail("40")
                .build();
            let mut output = String::new();
            let mut stream = self.docker.logs(&id, Some(logs));
            while let Some(Ok(line)) = stream.next().await {
                output.push_str(&line.to_string());
            }
            Ok(HelperResult { exit_code, output })
        }
        .await;
        // Always remove the helper. A failure of the removal only gets logged.
        let removed = self
            .docker
            .remove_container(
                &id,
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await;
        if let Err(e) = removed {
            tracing::warn!(helper = %spec.name, error = %e, "cannot remove the helper container");
        }
        result
    }

    async fn exec_collect(
        &self,
        container: &str,
        command: &[String],
    ) -> Result<ExecOutput, DockerError> {
        use bollard::container::LogOutput;
        use futures_util::StreamExt;
        let (exec_id, mut output) = self.start_exec(container, command).await?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        while let Some(item) = output.next().await {
            match item.map_err(map_err)? {
                LogOutput::StdOut { message } => push_bounded(&mut stdout, &message),
                LogOutput::StdErr { message } => push_bounded(&mut stderr, &message),
                _ => {}
            }
        }
        let end = self.exec_end(&exec_id, stderr).await?;
        Ok(ExecOutput {
            end,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
        })
    }

    async fn exec_stream(
        &self,
        container: &str,
        command: &[String],
    ) -> Result<ExecStream, DockerError> {
        use bollard::container::LogOutput;
        use futures_util::StreamExt;
        let (exec_id, mut output) = self.start_exec(container, command).await?;
        // A small queue: the reader waits when the consumer is slow, so the archive is never
        // piled up in memory.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, DockerError>>(4);
        let (end_tx, end_rx) = tokio::sync::oneshot::channel();
        let docker = self.clone();
        tokio::spawn(async move {
            let mut stderr = Vec::new();
            let mut failed = None;
            loop {
                // Also stop when the consumer is gone while the command writes nothing.
                let item = tokio::select! {
                    () = tx.closed() => return,
                    item = output.next() => item,
                };
                let Some(item) = item else { break };
                match item {
                    Ok(LogOutput::StdOut { message }) => {
                        if tx.send(Ok(message)).await.is_err() {
                            // The consumer is gone. Drop the connection: the command gets a
                            // closed pipe and ends.
                            return;
                        }
                    }
                    Ok(LogOutput::StdErr { message }) => push_bounded(&mut stderr, &message),
                    Ok(_) => {}
                    Err(e) => {
                        let e = map_err(e);
                        let _ = tx.send(Err(DockerError::Other(e.to_string()))).await;
                        failed = Some(e);
                        break;
                    }
                }
            }
            // Close the stream before the end is read.
            drop(tx);
            let end = match failed {
                Some(e) => Err(e),
                None => docker.exec_end(&exec_id, stderr).await,
            };
            let _ = end_tx.send(end);
        });
        let stdout = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)).boxed();
        let end = futures_util::FutureExt::boxed(async move {
            end_rx.await.unwrap_or_else(|_| {
                Err(DockerError::Other(
                    "the exec reader stopped before the command ended".to_owned(),
                ))
            })
        });
        Ok(ExecStream { stdout, end })
    }

    async fn import_image_stream(&self, archive: ByteStream) -> Result<Vec<String>, DockerError> {
        use futures_util::StreamExt;
        // No `quiet`: it is only for the progress, but the answer text is what we need.
        let options = bollard::query_parameters::ImportImageOptionsBuilder::default().build();
        let mut answers = Box::pin(self.docker.import_image_stream(options, archive, None));
        let mut text = String::new();
        while let Some(item) = answers.next().await {
            let info = item.map_err(map_err)?;
            if let Some(detail) = info.error_detail {
                return Err(DockerError::Other(
                    detail
                        .message
                        .unwrap_or_else(|| "the host Docker reported an error".to_owned()),
                ));
            }
            if let Some(stream) = info.stream
                && text.len() < LOAD_TEXT_LIMIT
            {
                text.push_str(&stream);
            }
        }
        Ok(parse_loaded_ids(&text))
    }

    async fn tag_image(&self, image: &str, repo: &str, tag: &str) -> Result<(), DockerError> {
        let options = bollard::query_parameters::TagImageOptionsBuilder::default()
            .repo(repo)
            .tag(tag)
            .build();
        self.docker
            .tag_image(image, Some(options))
            .await
            .map_err(map_err)
    }
}

/// The most text of the load answer that we keep.
const LOAD_TEXT_LIMIT: usize = 64 * 1024;

/// The image IDs in the text of a load answer: the lines `Loaded image ID: sha256:...`. Other
/// lines (for example `Loaded image: name:tag`) are not IDs and are ignored.
fn parse_loaded_ids(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("Loaded image ID:"))
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .collect()
}

/// Append to a buffer. Keep the last [`EXEC_TEXT_LIMIT`] bytes only.
fn push_bounded(buffer: &mut Vec<u8>, more: &[u8]) {
    buffer.extend_from_slice(more);
    if buffer.len() > EXEC_TEXT_LIMIT {
        let cut = buffer.len() - EXEC_TEXT_LIMIT;
        buffer.drain(..cut);
    }
}

impl BollardDocker {
    /// Create an exec (no TTY, no shell, the Docker socket of the container) and start it
    /// attached. Returns the exec id and the output stream.
    async fn start_exec(
        &self,
        container: &str,
        command: &[String],
    ) -> Result<
        (
            String,
            std::pin::Pin<
                Box<
                    dyn futures_util::Stream<Item = Result<bollard::container::LogOutput, Error>>
                        + Send,
                >,
            >,
        ),
        DockerError,
    > {
        use bollard::exec::{StartExecOptions, StartExecResults};
        let config = bollard::models::ExecConfig {
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            attach_stdin: Some(false),
            tty: Some(false),
            // The Docker CLI of the container must use the daemon of the container.
            env: Some(vec![
                "DOCKER_HOST=unix:///var/run/docker.sock".to_owned(),
                "DOCKER_CONTEXT=default".to_owned(),
            ]),
            cmd: Some(command.to_vec()),
            ..Default::default()
        };
        let exec = self
            .docker
            .create_exec(container, config)
            .await
            .map_err(map_err)?;
        let options = StartExecOptions {
            detach: false,
            tty: false,
            output_capacity: Some(256 * 1024),
        };
        match self
            .docker
            .start_exec(&exec.id, Some(options))
            .await
            .map_err(map_err)?
        {
            StartExecResults::Attached { output, .. } => Ok((exec.id, output)),
            StartExecResults::Detached => Err(DockerError::Other(
                "Docker started the exec detached".to_owned(),
            )),
        }
    }

    /// The exit code of an exec that has ended. Docker can need a moment to set it.
    async fn exec_end(&self, exec_id: &str, stderr: Vec<u8>) -> Result<ExecEnd, DockerError> {
        let mut exit_code = None;
        for _ in 0..20 {
            let info = self.docker.inspect_exec(exec_id).await.map_err(map_err)?;
            if info.running != Some(true) {
                exit_code = info.exit_code;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Ok(ExecEnd {
            exit_code,
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

/// The `HostConfig` of a container spec. The limits are `None` (no limit) by default.
fn host_config(spec: &ContainerSpec) -> HostConfig {
    HostConfig {
        privileged: Some(spec.privileged),
        auto_remove: spec.auto_remove.then_some(true),
        binds: Some(spec.binds.clone()),
        network_mode: Some(spec.network.clone()),
        nano_cpus: spec.limits.nano_cpus,
        memory: spec.limits.memory_bytes,
        restart_policy: spec.restart_unless_stopped.then_some(RestartPolicy {
            name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
            maximum_retry_count: None,
        }),
        ..Default::default()
    }
}

#[cfg(test)]
mod host_config_tests {
    use super::*;
    use crate::docker::ResourceLimits;

    fn spec(limits: ResourceLimits) -> ContainerSpec {
        ContainerSpec {
            name: "n".into(),
            image: "i".into(),
            env: vec![],
            labels: Default::default(),
            network: "net".into(),
            network_alias: "n".into(),
            binds: vec!["v:/ws".into()],
            privileged: true,
            stop_timeout_secs: 45,
            restart_unless_stopped: true,
            command: Vec::new(),
            auto_remove: false,
            limits,
        }
    }

    #[test]
    fn limits_go_into_nano_cpus_and_memory() {
        let hc = host_config(&spec(ResourceLimits {
            nano_cpus: Some(3_500_000_000),
            memory_bytes: Some(12 << 30),
        }));
        assert_eq!(hc.nano_cpus, Some(3_500_000_000));
        assert_eq!(hc.memory, Some(12 << 30));
        assert_eq!(hc.privileged, Some(true));
    }

    #[test]
    fn no_limit_leaves_the_fields_unset() {
        let hc = host_config(&spec(ResourceLimits::default()));
        assert_eq!(hc.nano_cpus, None);
        assert_eq!(hc.memory, None);
    }
}

#[cfg(test)]
mod load_answer_tests {
    use super::parse_loaded_ids;

    #[test]
    fn only_the_id_lines_of_a_load_answer_are_ids() {
        assert_eq!(
            parse_loaded_ids("Loaded image ID: sha256:abc\n"),
            vec!["sha256:abc"]
        );
        assert_eq!(
            parse_loaded_ids(
                "Loaded image: name:tag\nLoaded image ID: sha256:d2\nLoaded image ID: sha256:e3\n"
            ),
            vec!["sha256:d2", "sha256:e3"]
        );
        assert!(parse_loaded_ids("Loaded image: name:tag\n").is_empty());
        assert!(parse_loaded_ids("").is_empty());
    }
}
