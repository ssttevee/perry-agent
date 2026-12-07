//! The Docker boundary. The runtime talks to Docker only through [`DockerApi`].
//! This lets unit tests use a fake. [`crate::docker::BollardDocker`] is the real one.

use std::collections::BTreeMap;
use std::pin::Pin;

use async_trait::async_trait;
use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, EndpointSettings, ImageInspect, RestartPolicy,
};
use bytes::Bytes;
use futures_util::Stream;
use futures_util::future::BoxFuture;

/// Labels as a sorted map.
pub type Labels = BTreeMap<String, String>;

/// An error from the Docker daemon.
#[derive(Debug, thiserror::Error)]
pub enum DockerError {
    /// The container, volume or network does not exist.
    #[error("not found")]
    NotFound,
    /// The name is in use or the resource is in use.
    #[error("conflict: {0}")]
    Conflict(String),
    /// The container is already in the requested state (HTTP 304).
    #[error("not modified")]
    NotModified,
    /// The daemon is not reachable.
    #[error("docker is unavailable: {0}")]
    Unavailable(String),
    /// Any other error.
    #[error("docker error: {0}")]
    Other(String),
}

/// What to create for a volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeSpec {
    pub name: String,
    pub labels: Labels,
}

/// A volume that exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub name: String,
    pub labels: Labels,
}

/// What to create for a container.
#[derive(Clone, PartialEq, Eq)]
pub struct ContainerSpec {
    pub name: String,
    pub image: String,
    /// `KEY=value` entries. They can hold the runner token.
    pub env: Vec<String>,
    pub labels: Labels,
    pub network: String,
    pub network_alias: String,
    /// `volume:/path` entries.
    pub binds: Vec<String>,
    pub privileged: bool,
    pub stop_timeout_secs: u64,
    /// Docker starts the container again after a crash, a Docker restart or a host restart,
    /// unless someone stopped it (`unless-stopped`). WI-112.
    pub restart_unless_stopped: bool,
    /// The command (arguments for the image entrypoint). Empty means the image default. WI-114.
    pub command: Vec<String>,
    /// Docker removes the container when it exits (a one-shot updater). WI-114.
    pub auto_remove: bool,
    /// The CPU and memory limits. The default is no limit.
    pub limits: super::ResourceLimits,
}

impl std::fmt::Debug for ContainerSpec {
    // The env can hold a token, so it is not printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerSpec")
            .field("name", &self.name)
            .field("image", &self.image)
            .field("labels", &self.labels)
            .field("network", &self.network)
            .field("binds", &self.binds)
            .field("privileged", &self.privileged)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// Where the `/ws` mount of a container comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMount {
    /// A Docker volume, with its name.
    Volume(String),
    /// A folder of the Docker host, with its path.
    Folder(String),
}

/// What to run in a helper container (WI-163). The helper runs one command with the image
/// entrypoint replaced, on no network, without privileges. Docker removes it afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperSpec {
    pub name: String,
    pub image: String,
    /// The command with its arguments. It replaces the entrypoint of the image.
    pub command: Vec<String>,
    /// `KEY=value` entries.
    pub env: Vec<String>,
    /// `source:/path[:ro]` entries.
    pub binds: Vec<String>,
}

/// The end of a helper container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperResult {
    pub exit_code: i64,
    /// The last part of the output (standard output and standard error).
    pub output: String,
}

/// A stream of bytes that can fail. The archive of an image goes through it in chunks, so
/// the server never holds the whole archive in memory (WI-172).
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, DockerError>> + Send>>;

/// The most text that a call keeps of the standard error of an exec (and of the standard
/// output for [`DockerApi::exec_collect`]).
pub const EXEC_TEXT_LIMIT: usize = 64 * 1024;

/// The end of a command that ran in a container (WI-172).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecEnd {
    /// The exit code. `None` when Docker did not give one.
    pub exit_code: Option<i64>,
    /// The last part of the standard error, at most [`EXEC_TEXT_LIMIT`] bytes.
    pub stderr: String,
}

/// The result of a short command in a container (WI-172).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub end: ExecEnd,
    /// The start of the standard output, at most [`EXEC_TEXT_LIMIT`] bytes.
    pub stdout: String,
}

/// A command that runs in a container, with its standard output as a stream (WI-172).
///
/// Read `stdout` to its end, then await `end`. A consumer that stops early drops `stdout`.
/// The reader task of the call then stops and closes the connection to Docker, so the
/// command gets a closed pipe and ends.
pub struct ExecStream {
    pub stdout: ByteStream,
    /// Resolves when the command has ended. It is valid after `stdout` has ended.
    pub end: BoxFuture<'static, Result<ExecEnd, DockerError>>,
}

/// A container that exists.
#[derive(Clone, PartialEq, Eq)]
pub struct ContainerInfo {
    pub id: String,
    pub name: String,
    /// The image reference of the container config (a tag such as `perry-workspace:dev`).
    pub image: String,
    /// The ID of the image that the container was created from (`sha256:...`). It changes
    /// when the tag points to a new build, so compare this value to detect a new image.
    pub image_id: String,
    pub labels: Labels,
    /// `KEY=value` entries. Empty when the source does not give them (list calls).
    pub env: Vec<String>,
    pub running: bool,
    /// The source of the `/ws` mount. `None` when the source does not give it (list calls).
    pub ws_mount: Option<WsMount>,
}

impl std::fmt::Debug for ContainerInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerInfo")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("image", &self.image)
            .field("image_id", &self.image_id)
            .field("labels", &self.labels)
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

/// The Docker operations that the lifecycle needs.
///
/// Create calls for volumes and networks are idempotent. Remove calls return
/// [`DockerError::NotFound`] for a missing resource. The runtime treats that as success.
#[async_trait]
pub trait DockerApi: Send + Sync {
    /// Create the network if it does not exist.
    async fn ensure_network(&self, name: &str) -> Result<(), DockerError>;
    /// Connect a container to a network. Returns `true` when it joined now and `false` when it
    /// was on the network already. The network must exist.
    async fn connect_to_network(&self, container: &str, network: &str)
    -> Result<bool, DockerError>;
    /// Create a volume. The call succeeds if the volume exists.
    async fn create_volume(&self, spec: &VolumeSpec) -> Result<(), DockerError>;
    /// List volumes that have all the given labels.
    /// Inspect a volume. `None` if it does not exist.
    async fn inspect_volume(&self, name: &str) -> Result<Option<VolumeInfo>, DockerError>;
    async fn list_volumes(&self, labels: &Labels) -> Result<Vec<VolumeInfo>, DockerError>;
    async fn remove_volume(&self, name: &str) -> Result<(), DockerError>;
    /// The ID of a local image, by reference (tag or ID). `None` if the image is not present.
    async fn inspect_image(&self, reference: &str) -> Result<Option<String>, DockerError>;
    /// Pull an image by reference. The call returns when the pull is complete. It fails with
    /// [`DockerError::Other`] (and the message of the registry) when the pull fails.
    async fn pull_image(&self, reference: &str) -> Result<(), DockerError>;
    /// Create a container (not started). Returns its ID.
    async fn create_container(&self, spec: &ContainerSpec) -> Result<String, DockerError>;
    /// Inspect by name or ID. `None` if it does not exist.
    async fn inspect_container(
        &self,
        name_or_id: &str,
    ) -> Result<Option<ContainerInfo>, DockerError>;
    /// List all containers (running or not) that have all the given labels.
    async fn list_containers(&self, labels: &Labels) -> Result<Vec<ContainerInfo>, DockerError>;
    async fn start_container(&self, id: &str) -> Result<(), DockerError>;
    async fn stop_container(&self, id: &str, timeout_secs: u64) -> Result<(), DockerError>;
    async fn remove_container(&self, id: &str) -> Result<(), DockerError>;

    // ---- the calls of the self-update of a one-container server (WI-125) ----
    //
    // They have a default body that fails, so that a fake needs them only when it tests the
    // update.

    /// The full inspect data of a container, by name or ID. `None` if it does not exist.
    async fn inspect_container_full(
        &self,
        _name_or_id: &str,
    ) -> Result<Option<ContainerInspectResponse>, DockerError> {
        Err(unsupported())
    }
    /// The full inspect data of a local image, by reference or ID. `None` if it is not present.
    async fn inspect_image_full(
        &self,
        _reference: &str,
    ) -> Result<Option<ImageInspect>, DockerError> {
        Err(unsupported())
    }
    /// Create a container from a complete create body. Returns its ID.
    async fn create_container_body(
        &self,
        _name: &str,
        _body: ContainerCreateBody,
    ) -> Result<String, DockerError> {
        Err(unsupported())
    }
    async fn rename_container(&self, _id: &str, _new_name: &str) -> Result<(), DockerError> {
        Err(unsupported())
    }
    /// Change the restart policy of a container.
    async fn set_restart_policy(
        &self,
        _id: &str,
        _policy: RestartPolicy,
    ) -> Result<(), DockerError> {
        Err(unsupported())
    }
    /// Connect a container to a network with endpoint settings (aliases, fixed addresses).
    async fn connect_to_network_with(
        &self,
        _container: &str,
        _network: &str,
        _endpoint: EndpointSettings,
    ) -> Result<(), DockerError> {
        Err(unsupported())
    }
    /// Send SIGKILL to a container.
    async fn kill_container(&self, _id: &str) -> Result<(), DockerError> {
        Err(unsupported())
    }

    /// Run a helper container to its end and remove it (WI-163). The local image must exist.
    /// A command that fails gives `Ok` with its exit code. An error means that Docker could not
    /// run the helper.
    async fn run_helper(&self, _spec: &HelperSpec) -> Result<HelperResult, DockerError> {
        Err(unsupported())
    }

    // ---- the copy of images from a workspace daemon to the host (WI-172) ----

    /// Run a short command in a running container, without a shell and without a TTY. Wait for
    /// its end. The output is cut at [`EXEC_TEXT_LIMIT`]. `NotFound` when the container does
    /// not exist.
    async fn exec_collect(
        &self,
        _container: &str,
        _command: &[String],
    ) -> Result<ExecOutput, DockerError> {
        Err(unsupported())
    }
    /// Run a command in a running container, and give its standard output as a stream.
    async fn exec_stream(
        &self,
        _container: &str,
        _command: &[String],
    ) -> Result<ExecStream, DockerError> {
        Err(unsupported())
    }
    /// Load an image archive (the output of `docker save`) into this Docker. The call reads
    /// the stream to its end. A stream error, or an error that Docker reports, is an `Err`.
    /// It returns the IDs that Docker reports as loaded (`Loaded image ID: sha256:...`), in
    /// the order of the answer. These IDs can differ from the IDs of the Docker that made the
    /// archive, because the two Docker daemons can use different image stores.
    async fn import_image_stream(&self, _archive: ByteStream) -> Result<Vec<String>, DockerError> {
        Err(unsupported())
    }
    /// Add the tag `repo:tag` to a local image (by reference or ID).
    async fn tag_image(&self, _image: &str, _repo: &str, _tag: &str) -> Result<(), DockerError> {
        Err(unsupported())
    }
}

fn unsupported() -> DockerError {
    DockerError::Other("this Docker connection does not support the call".to_owned())
}
