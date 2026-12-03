//! The settings of the self-update (WI-114, design v8 section 7): where the stack lives on
//! the host, which images it runs now and which images a tag means.

use std::path::PathBuf;

use crate::config::ServerConfig;
use crate::docker::ContainerInfo;

/// The pinned image of the updater container. It has the Docker CLI and the Compose plugin.
/// The environment variable `PERRY_UPDATER_IMAGE` replaces it.
pub const DEFAULT_UPDATER_IMAGE: &str = "docker:27.5.1-cli";

/// The registry of the dev profile as the Docker daemon of the host sees it.
pub const DEFAULT_DEV_UPDATE_REGISTRY: &str = "localhost:5050";

/// The registry of the release images.
pub const DEFAULT_RELEASE_REGISTRY: &str = "ghcr.io/ssttevee";

/// In the server container: the directory that holds the files of the updates.
pub const DEFAULT_UPDATE_DIR: &str = "/var/lib/perry/update";

/// The reason when the server does not run in a Compose stack (one `docker run`, WI-124).
pub const SINGLE_CONTAINER_REASON: &str = "Self-update is not available: the server does not run in a Compose stack, and it cannot find its own container. To update, pull the new server image and start the container again. The data volume keeps your data. See docs/install-manual.md.";

/// The three images of a stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSet {
    pub server: String,
    pub workspace: String,
    pub executor: String,
}

/// Everything that the updater needs to know about the stack.
#[derive(Debug, Clone)]
pub struct UpdateSettings {
    /// The deploy directory on the host. The updater mounts it at the same path.
    pub deploy_dir: PathBuf,
    /// `compose.env` on the host.
    pub env_file: PathBuf,
    pub project: String,
    /// The directory of the update files as this server sees it.
    pub update_dir: PathBuf,
    /// The same directory on the host.
    pub host_update_dir: PathBuf,
    /// The data directory of this server (it holds `perry.db`).
    pub data_dir: PathBuf,
    /// The registry prefix of the images that a tag means.
    pub registry: String,
    /// The server image now.
    pub server_image: String,
    /// The ID of the image of the container that runs this server now. Empty when unknown.
    /// An update to an image with the same ID is refused.
    pub running_image_id: String,
    pub updater_image: String,
    /// The stack network. The updater joins it to reach the server.
    pub network: String,
    pub health_url: String,
    pub docker_socket: String,
    /// Set for a server in one container (WI-125). The Compose fields above are empty then.
    pub container: Option<ContainerMode>,
}

/// What the update needs to know about a server in one container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerMode {
    /// The full ID of the container of this server process.
    pub id: String,
    pub name: String,
    /// The ID of the image of this container. The helper starts from it.
    pub image_id: String,
    /// The port of the server inside the container.
    pub port: u16,
}

fn label<'a>(own: Option<&'a ContainerInfo>, name: &str) -> Option<&'a str> {
    own.and_then(|c| c.labels.get(name))
        .map(String::as_str)
        .filter(|v| !v.is_empty())
}

/// The registry of the images that a tag means.
fn registry_of(env: &dyn Fn(&str) -> Option<String>, config: &ServerConfig) -> String {
    let registry = non_empty(env("PERRY_UPDATE_REGISTRY")).unwrap_or_else(|| {
        if config.docker.dev_registry.is_some() {
            DEFAULT_DEV_UPDATE_REGISTRY.to_owned()
        } else {
            DEFAULT_RELEASE_REGISTRY.to_owned()
        }
    });
    registry.trim_end_matches('/').to_owned()
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

impl UpdateSettings {
    /// Find the settings. `env` reads an environment variable. `own` is the container of this
    /// server (its Compose labels are the fallback for the host paths). `Err` tells why the
    /// server cannot update itself. Then the API answers with that text.
    pub fn detect(
        env: &dyn Fn(&str) -> Option<String>,
        own: Option<&ContainerInfo>,
        config: &ServerConfig,
    ) -> Result<Self, String> {
        let Some(deploy_dir) = non_empty(env("PERRY_DEPLOY_DIR"))
            .or_else(|| label(own, "com.docker.compose.project.working_dir").map(str::to_owned))
        else {
            return Self::detect_container(env, own, config);
        };
        let deploy_dir = PathBuf::from(deploy_dir);
        let project = non_empty(env("PERRY_PROJECT"))
            .or_else(|| label(own, "com.docker.compose.project").map(str::to_owned))
            .ok_or_else(|| "the server does not know the Compose project name".to_owned())?;
        let env_file = non_empty(env("PERRY_UPDATE_ENV_FILE"))
            .or_else(|| {
                label(own, "com.docker.compose.project.environment_file").map(str::to_owned)
            })
            .map(PathBuf::from)
            .unwrap_or_else(|| deploy_dir.join(".generated").join("compose.env"));
        let server_image = non_empty(env("PERRY_SERVER_IMAGE"))
            .or_else(|| own.map(|c| c.image.clone()).filter(|i| !i.is_empty()))
            .ok_or_else(|| "the server does not know its own image".to_owned())?;
        let host_update_dir = env_file
            .parent()
            .map(|p| p.join("update"))
            .unwrap_or_else(|| deploy_dir.join(".generated").join("update"));
        let update_dir = PathBuf::from(
            non_empty(env("PERRY_UPDATE_DIR")).unwrap_or_else(|| DEFAULT_UPDATE_DIR.to_owned()),
        );
        if !update_dir.is_dir() {
            return Err(format!(
                "the update directory {} is not mounted in the server container (see deploy/compose.yaml)",
                update_dir.display()
            ));
        }
        let registry = registry_of(env, config);
        let settings = Self {
            deploy_dir,
            env_file,
            project,
            update_dir,
            host_update_dir,
            data_dir: config.data_dir.clone(),
            registry,
            server_image,
            running_image_id: own.map(|c| c.image_id.clone()).unwrap_or_default(),
            updater_image: non_empty(env("PERRY_UPDATER_IMAGE"))
                .unwrap_or_else(|| DEFAULT_UPDATER_IMAGE.to_owned()),
            network: config.docker.network.clone(),
            health_url: format!(
                "http://perry-server:{}/api/v1/version",
                config.listen.port()
            ),
            docker_socket: non_empty(env("PERRY_DOCKER_SOCKET"))
                .unwrap_or_else(|| "/var/run/docker.sock".to_owned()),
            container: None,
        };
        settings.check()?;
        Ok(settings)
    }

    /// The settings of a server in one container (WI-125). There is no deploy directory. The
    /// files of the update are in `<data dir>/update`.
    fn detect_container(
        env: &dyn Fn(&str) -> Option<String>,
        own: Option<&ContainerInfo>,
        config: &ServerConfig,
    ) -> Result<Self, String> {
        let own = own
            .filter(|c| !c.id.is_empty() && !c.image_id.is_empty())
            .ok_or_else(|| SINGLE_CONTAINER_REASON.to_owned())?;
        let server_image = non_empty(env("PERRY_SERVER_IMAGE"))
            .or_else(|| Some(own.image.clone()).filter(|i| !i.is_empty()))
            .ok_or_else(|| "the server does not know its own image".to_owned())?;
        valid_image(&server_image)?;
        let ip = config.listen.ip();
        if ip.is_loopback() {
            return Err(format!(
                "the server listens on {ip}, so the update cannot check the new server. Listen on 0.0.0.0."
            ));
        }
        let update_dir = non_empty(env("PERRY_UPDATE_DIR"))
            .map(PathBuf::from)
            .unwrap_or_else(|| config.data_dir.join("update"));
        std::fs::create_dir_all(&update_dir).map_err(|e| {
            format!(
                "cannot make the update directory {}: {e}",
                update_dir.display()
            )
        })?;
        let registry = registry_of(env, config);
        valid_registry(&registry)?;
        Ok(Self {
            deploy_dir: PathBuf::new(),
            env_file: PathBuf::new(),
            project: String::new(),
            host_update_dir: update_dir.clone(),
            update_dir,
            data_dir: config.data_dir.clone(),
            registry,
            server_image,
            running_image_id: own.image_id.clone(),
            updater_image: String::new(),
            network: config.docker.network.clone(),
            health_url: String::new(),
            docker_socket: String::new(),
            container: Some(ContainerMode {
                id: own.id.clone(),
                name: own.name.clone(),
                image_id: own.image_id.clone(),
                port: config.listen.port(),
            }),
        })
    }

    /// The paths and names go into a shell file. Refuse what would need quoting.
    fn check(&self) -> Result<(), String> {
        let texts = [
            self.deploy_dir.to_string_lossy(),
            self.env_file.to_string_lossy(),
            self.host_update_dir.to_string_lossy(),
            std::borrow::Cow::Borrowed(self.project.as_str()),
            std::borrow::Cow::Borrowed(self.docker_socket.as_str()),
        ];
        for text in texts {
            if !safe_text(&text, true) {
                return Err(format!(
                    "the value {text:?} has a character that is not allowed"
                ));
            }
        }
        for image in [&self.server_image, &self.updater_image] {
            valid_image(image)?;
        }
        valid_registry(&self.registry)?;
        if !self.deploy_dir.is_absolute() || !self.env_file.is_absolute() {
            return Err("the deploy directory and the env file must be absolute paths".to_owned());
        }
        Ok(())
    }

    /// The directory of the env file, when it is not inside the deploy directory. The updater
    /// must mount it too.
    pub fn extra_mount(&self) -> Option<PathBuf> {
        let dir = self.env_file.parent()?;
        (!dir.starts_with(&self.deploy_dir)).then(|| dir.to_path_buf())
    }

    /// The images that a tag means: `<registry>/perry-<name>:<tag>`.
    pub fn images_for_tag(&self, tag: &str) -> ImageSet {
        let image = |name: &str| format!("{}/perry-{name}:{tag}", self.registry);
        ImageSet {
            server: image("server"),
            workspace: image("workspace"),
            executor: image("executor"),
        }
    }
}

/// The last part of the repository of an image reference (without the tag and the digest).
pub fn repository_name(image: &str) -> &str {
    let no_digest = image.split('@').next().unwrap_or(image);
    let last = no_digest.rsplit('/').next().unwrap_or(no_digest);
    last.split(':').next().unwrap_or(last)
}

/// The new image of a workspace image that an update moves. A workspace image of this stack
/// (`perry-workspace` or `perry-workspace-dev`, in any registry) gets the registry prefix and
/// the tag of the new workspace image of the update. Another image gives `None`.
pub fn retag_workspace_image(current: &str, new_workspace_image: &str) -> Option<String> {
    let name = repository_name(current);
    let tag = image_tag(new_workspace_image)?;
    matches!(name, "perry-workspace" | "perry-workspace-dev")
        .then(|| format!("{}{name}:{tag}", image_prefix(new_workspace_image)))
}

/// The registry and path before the last part of an image reference, with the last `/`. It
/// is empty for a name with no `/`.
pub fn image_prefix(image: &str) -> String {
    let repo = image.split('@').next().unwrap_or(image);
    match repo.rsplit_once('/') {
        Some((prefix, _)) => format!("{prefix}/"),
        None => String::new(),
    }
}

/// True when the value of the single field of the Updates page (or of the tag of the tool)
/// is a full image name and not a tag. A tag has no `/` and no `:`.
pub fn is_image_name(value: &str) -> bool {
    value.contains('/') || value.contains(':')
}

/// The image with the name `perry-<name>` in the same place and with the same tag as the
/// server image `server`. A server image with a digest and no tag has no tag to copy.
pub fn sibling_image(server: &str, name: &str) -> Result<String, String> {
    if server.contains('@') && image_tag(server).is_none() {
        return Err(format!(
            "{server} has a digest and no tag, so Perry cannot find the {name} image. Give the workspace image and the executor image too"
        ));
    }
    let tag = image_tag(server)
        .map(|t| format!(":{t}"))
        .unwrap_or_default();
    Ok(format!("{}perry-{name}{tag}", image_prefix(server)))
}

/// The tag of an image reference, when it has one.
pub fn image_tag(image: &str) -> Option<&str> {
    let no_digest = image.split('@').next().unwrap_or(image);
    let last = no_digest.rsplit('/').next().unwrap_or(no_digest);
    last.split_once(':').map(|(_, tag)| tag)
}

fn safe_text(text: &str, allow_space: bool) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric() || "._-/:@+=,".contains(c) || (allow_space && c == ' ')
        })
}

/// A tag: 1 to 128 characters of `A-Z`, `a-z`, `0-9`, `_`, `.` and `-`. It does not start with
/// `.` or `-`.
pub fn valid_tag(tag: &str) -> Result<(), String> {
    let ok = (1..=128).contains(&tag.len())
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
        && !tag.starts_with(['.', '-']);
    if ok {
        Ok(())
    } else {
        Err("the tag must have 1 to 128 characters of a-z, A-Z, 0-9, _, . and -".to_owned())
    }
}

/// An image reference: letters, digits and `._-/:@`. 255 characters at most.
pub fn valid_image(image: &str) -> Result<(), String> {
    let ok = image.len() <= 255
        && image
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && image
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-/:@".contains(c));
    if ok {
        Ok(())
    } else {
        Err(format!("{image:?} is not a valid image reference"))
    }
}

fn valid_registry(registry: &str) -> Result<(), String> {
    valid_image(registry).map_err(|_| format!("{registry:?} is not a valid registry"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_other_images_follow_the_server_image() {
        assert_eq!(
            sibling_image("ghcr.io/x/perry-server:dev1", "workspace").unwrap(),
            "ghcr.io/x/perry-workspace:dev1"
        );
        // A registry with a port is not a tag.
        assert_eq!(
            sibling_image("localhost:5050/perry-server", "executor").unwrap(),
            "localhost:5050/perry-executor"
        );
        assert_eq!(
            sibling_image("perry-server:dev", "workspace").unwrap(),
            "perry-workspace:dev"
        );
        // A tag with a digest: the tag is copied, the digest is not.
        let digest = format!("r.io/perry-server:1@sha256:{}", "b".repeat(64));
        assert_eq!(
            sibling_image(&digest, "workspace").unwrap(),
            "r.io/perry-workspace:1"
        );
        // A digest with no tag: refused.
        let bare = format!("r.io/perry-server@sha256:{}", "b".repeat(64));
        assert!(sibling_image(&bare, "workspace").is_err());
        assert!(is_image_name("localhost:5050/perry-server:1"));
        assert!(is_image_name("perry-server:1"));
        assert!(!is_image_name("dev-1a2b3c4"));
        assert_eq!(
            retag_workspace_image(
                "ghcr.io/y/perry-workspace-dev:old",
                "r.io/z/perry-workspace:2"
            ),
            Some("r.io/z/perry-workspace-dev:2".into())
        );
    }

    #[test]
    fn tags_and_images_are_checked() {
        assert!(valid_tag("dev-1a2b3c4").is_ok());
        assert!(valid_tag("0.0.2").is_ok());
        assert!(valid_tag("").is_err());
        assert!(valid_tag("-x").is_err());
        assert!(valid_tag("a b").is_err());
        assert!(valid_tag("a'b").is_err());
        assert!(valid_image("localhost:5050/perry-server:dev-1").is_ok());
        assert!(valid_image("x;rm").is_err());
        assert!(valid_image("-x").is_err());
    }

    #[test]
    fn repository_and_tag_of_a_reference() {
        assert_eq!(
            repository_name("localhost:5050/perry-workspace-dev:dev-1"),
            "perry-workspace-dev"
        );
        assert_eq!(repository_name("perry-workspace:dev"), "perry-workspace");
        assert_eq!(
            repository_name("ghcr.io/a/perry-server@sha256:ab"),
            "perry-server"
        );
        assert_eq!(
            image_tag("localhost:5050/perry-server:dev-1"),
            Some("dev-1")
        );
        assert_eq!(image_tag("localhost:5050/perry-server"), None);
    }
}
