//! The Docker boundary. The runtime talks to Docker only through [`DockerApi`].
//! This lets unit tests use a fake. [`crate::docker::BollardDocker`] is the real one.

use std::collections::BTreeMap;

use async_trait::async_trait;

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
}
