//! Copy images from the Docker daemon of a workspace container into the Docker of the host
//! (WI-172, design v11 section 6).
//!
//! The workspace container runs its own `dockerd`. An agent builds Perry images there. The
//! server runs `docker image save` in the container with a Docker exec, and gives the output
//! stream chunk by chunk to the image load of the host Docker. The archive has several GB, so
//! it is never held in memory and never goes through the runner link.
//!
//! Steps, in this order:
//!
//! 1. Check the names. Find the running workspace container by its Perry labels.
//! 2. Resolve each name to an image ID in the daemon of the container.
//! 3. Save each distinct ID (not the names) in its own archive, so the archive has no tags.
//!    The host Docker loads the layers and the image without a name.
//! 4. Check that `docker save` ended with the exit code 0. Take the image ID from the load
//!    answer of the host (`Loaded image ID: ...`). The workspace daemon and the host can use
//!    different image stores (containerd or classic), so the ID in the host can differ from
//!    the ID in the workspace. The answer must have exactly one ID, or the load fails.
//! 5. Only now add the requested names to the images of the host, by the IDs of the host.
//!
//! A load that fails before step 5 changes nothing on the host, except the layers that Docker
//! keeps. Step 5 has no rollback: Docker has no atomic multi-tag call. A tag that was added
//! before a failure stays, and it points to the complete image.

use std::time::Duration;

use futures_util::StreamExt;

use super::api::{ByteStream, DockerApi, DockerError, ExecEnd};
use super::runtime::{LABEL_MANAGED, LABEL_WORKSPACE, container_name};

/// How many images one call can copy.
pub const MAX_IMAGES: usize = 16;
/// The longest name that a call accepts.
const MAX_NAME_LEN: usize = 255;
/// How long the load waits for the end of `docker save` after a failed import. It only adds
/// the error text of `docker save` to the message.
const SAVE_END_WAIT: Duration = Duration::from_secs(3);

/// One image that is now in the Docker of the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedImage {
    /// The name that the caller asked for.
    pub name: String,
    /// The image ID in the Docker of the host (`sha256:...`).
    pub id: String,
}

/// Why a load failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    /// A name is not valid, or the list is empty or too long.
    #[error("{0}")]
    Invalid(String),
    /// An image is not in the daemon of the workspace.
    #[error("the image {0} is not in the Docker of the workspace")]
    NotFound(String),
    /// The workspace container is not running, or its Docker does not work.
    #[error("{0}")]
    Unavailable(String),
    /// The host has no space for the images.
    #[error("the host has no space for the images: {0}")]
    NoSpace(String),
    /// The save, the stream or the load failed.
    #[error("{0}")]
    Failed(String),
    /// Another load runs. One load at a time, because each one moves several GB.
    #[error("another image load is running")]
    Busy,
}

/// A name that was checked: the text, and its parts for the tag call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageName {
    pub full: String,
    pub repo: String,
    pub tag: String,
}

/// Check an image name. The rules are strict on purpose: the name goes to a command without a
/// shell, and the host Docker rejects some names only at the tag step, after the load.
///
/// - The repository has lowercase parts, separated by `/`. The first part can have a port.
/// - The tag is optional (`latest`). A digest (`@`) is not allowed.
pub fn parse_name(name: &str) -> Result<ImageName, LoadError> {
    let bad = |why: &str| LoadError::Invalid(format!("bad image name {name:?}: {why}"));
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(bad("the length is not valid"));
    }
    if name.contains('@') {
        return Err(bad("a digest is not allowed, use a tag"));
    }
    let (repo, tag) = match name.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => (repo, tag),
        _ => (name, "latest"),
    };
    let tag_ok = !tag.is_empty()
        && tag.len() <= 128
        && tag.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if !tag_ok {
        return Err(bad("the tag is not valid"));
    }
    let parts: Vec<&str> = repo.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        let mut part = *part;
        // The first part is a registry when it has a `.` or a `:`, or it is `localhost`. A
        // registry can have a port (digits).
        let registry =
            index == 0 && parts.len() > 1 && (part.contains(['.', ':']) || part == "localhost");
        if registry {
            if let Some((host, port)) = part.split_once(':') {
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(bad("the port of the registry is not valid"));
                }
                part = host;
            }
            let host_ok = part.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
            if !host_ok {
                return Err(bad("the registry name is not valid"));
            }
        } else if !path_component_ok(part) {
            return Err(bad("the repository is not valid"));
        }
    }
    Ok(ImageName {
        full: name.to_owned(),
        repo: repo.to_owned(),
        tag: tag.to_owned(),
    })
}

/// A path component of a repository, as Docker defines it: runs of lowercase letters and
/// digits, with one of `.`, `_`, `__` or `-` (one or more) between two runs.
fn path_component_ok(part: &str) -> bool {
    let bytes = part.as_bytes();
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if bytes.is_empty() || !alnum(bytes[0]) || !alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        if alnum(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && !alnum(bytes[i]) {
            i += 1;
        }
        let separator = &part[start..i];
        let ok = separator == "."
            || separator == "_"
            || separator == "__"
            || separator.bytes().all(|b| b == b'-');
        if !ok {
            return false;
        }
    }
    true
}

/// Check the list of names.
pub fn parse_names(names: &[String]) -> Result<Vec<ImageName>, LoadError> {
    if names.is_empty() {
        return Err(LoadError::Invalid("images must not be empty".to_owned()));
    }
    if names.len() > MAX_IMAGES {
        return Err(LoadError::Invalid(format!(
            "at most {MAX_IMAGES} images in one call"
        )));
    }
    names.iter().map(|n| parse_name(n)).collect()
}

fn is_no_space(text: &str) -> bool {
    text.to_ascii_lowercase().contains("no space left")
}

/// A Docker error of the host (the load or the tag) as a load error.
fn host_error(context: &str, err: DockerError) -> LoadError {
    let text = err.to_string();
    if is_no_space(&text) {
        return LoadError::NoSpace(text);
    }
    match err {
        DockerError::Unavailable(_) => {
            LoadError::Unavailable(format!("{context}: the Docker of the host: {text}"))
        }
        _ => LoadError::Failed(format!("{context}: {text}")),
    }
}

/// A Docker error of the exec in the workspace container.
fn exec_error(context: &str, err: DockerError) -> LoadError {
    match err {
        DockerError::NotFound => {
            LoadError::Unavailable("the workspace container does not exist or stopped".to_owned())
        }
        other => LoadError::Unavailable(format!("{context}: {other}")),
    }
}

fn describe_end(end: &ExecEnd) -> String {
    let code = end
        .exit_code
        .map_or_else(|| "no exit code".to_owned(), |c| format!("exit code {c}"));
    let text = end.stderr.trim();
    if text.is_empty() {
        code
    } else {
        format!("{code}: {text}")
    }
}

/// Find the running workspace container. A container with the right name but without the
/// Perry labels of this workspace is not used.
async fn find_container(docker: &dyn DockerApi, workspace_id: &str) -> Result<String, LoadError> {
    let name = container_name(workspace_id);
    let info = docker
        .inspect_container(&name)
        .await
        .map_err(|e| exec_error("cannot inspect the workspace container", e))?
        .ok_or_else(|| {
            LoadError::Unavailable("the workspace container does not exist".to_owned())
        })?;
    let ours = info.labels.get(LABEL_MANAGED).map(String::as_str) == Some("true")
        && info.labels.get(LABEL_WORKSPACE).map(String::as_str) == Some(workspace_id);
    if !ours {
        return Err(LoadError::Unavailable(
            "the container of this workspace has no Perry labels".to_owned(),
        ));
    }
    if !info.running {
        return Err(LoadError::Unavailable(
            "the workspace container is not running".to_owned(),
        ));
    }
    Ok(info.id)
}

/// The image ID of a name in the daemon of the workspace container.
async fn resolve(
    docker: &dyn DockerApi,
    container: &str,
    name: &ImageName,
) -> Result<String, LoadError> {
    let command: Vec<String> = ["docker", "image", "inspect", "--format", "{{.Id}}", "--"]
        .into_iter()
        .map(str::to_owned)
        .chain([name.full.clone()])
        .collect();
    let out = docker
        .exec_collect(container, &command)
        .await
        .map_err(|e| exec_error("cannot run docker in the workspace container", e))?;
    if out.end.exit_code == Some(0) {
        let id = out.stdout.trim();
        return if id.starts_with("sha256:") && !id.contains(char::is_whitespace) {
            Ok(id.to_owned())
        } else {
            Err(LoadError::Failed(format!(
                "the Docker of the workspace gave a bad image ID for {}",
                name.full
            )))
        };
    }
    if out
        .end
        .stderr
        .to_ascii_lowercase()
        .contains("no such image")
    {
        return Err(LoadError::NotFound(name.full.clone()));
    }
    Err(LoadError::Unavailable(format!(
        "docker image inspect failed in the workspace container ({})",
        describe_end(&out.end)
    )))
}

/// Copy the images. See the module docs.
pub async fn load_images(
    docker: &dyn DockerApi,
    workspace_id: &str,
    names: &[String],
) -> Result<Vec<LoadedImage>, LoadError> {
    let names = parse_names(names)?;
    let container = find_container(docker, workspace_id).await?;

    let mut ids = Vec::with_capacity(names.len());
    for name in &names {
        ids.push(resolve(docker, &container, name).await?);
    }
    // One archive for each image, once. One archive means one answer of the host with one
    // image ID, so the ID of the host is clear. (The IDs of the workspace daemon and of the
    // host can differ, because the two daemons can use different image stores.)
    let mut unique: Vec<String> = Vec::new();
    for id in &ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let mut host_ids: Vec<(String, String)> = Vec::with_capacity(unique.len());
    for id in &unique {
        let host_id = copy_one(docker, &container, id).await?;
        host_ids.push((id.clone(), host_id));
    }
    let host_id_of = |id: &String| {
        host_ids
            .iter()
            .find(|(from, _)| from == id)
            .map(|(_, to)| to.clone())
            .expect("each ID was copied")
    };
    let ids: Vec<String> = ids.iter().map(host_id_of).collect();

    for (name, id) in names.iter().zip(&ids) {
        match docker.inspect_image(id).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(LoadError::Failed(format!(
                    "the host did not keep the loaded image of {}",
                    name.full
                )));
            }
            Err(e) => return Err(host_error("cannot check the loaded image", e)),
        }
    }
    // All images are in the host. Now the names.
    for (name, id) in names.iter().zip(&ids) {
        docker
            .tag_image(id, &name.repo, &name.tag)
            .await
            .map_err(|e| host_error(&format!("cannot tag {}", name.full), e))?;
    }
    Ok(names
        .into_iter()
        .zip(ids)
        .map(|(n, id)| LoadedImage { name: n.full, id })
        .collect())
}

/// Save one image (by its ID in the workspace daemon), load it into the host, and return the
/// ID that the host reports for it. The answer must have exactly one image ID.
async fn copy_one(docker: &dyn DockerApi, container: &str, id: &str) -> Result<String, LoadError> {
    let command: Vec<String> = ["docker", "image", "save", "--", id]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let saved = docker
        .exec_stream(container, &command)
        .await
        .map_err(|e| exec_error("cannot start docker save in the workspace container", e))?;
    let stdout: ByteStream = saved.stdout.boxed();
    let imported = docker.import_image_stream(stdout).await;
    // `stdout` is gone now: read to its end, or dropped. Both end the command.
    let reported = match imported {
        Ok(reported) => reported,
        Err(err) => {
            let detail = match tokio::time::timeout(SAVE_END_WAIT, saved.end).await {
                Ok(Ok(end)) if end.exit_code != Some(0) => {
                    format!("; docker save: {}", describe_end(&end))
                }
                _ => String::new(),
            };
            return Err(match host_error("the load into the host failed", err) {
                LoadError::Failed(text) => LoadError::Failed(format!("{text}{detail}")),
                other => other,
            });
        }
    };
    let end = saved
        .end
        .await
        .map_err(|e| LoadError::Failed(format!("the stream of docker save broke: {e}")))?;
    if end.exit_code != Some(0) {
        return Err(LoadError::Failed(format!(
            "docker save failed in the workspace container ({})",
            describe_end(&end)
        )));
    }
    match reported.as_slice() {
        [host_id] if host_id.starts_with("sha256:") && !host_id.contains(char::is_whitespace) => {
            Ok(host_id.clone())
        }
        [] => Err(LoadError::Failed(format!(
            "the host Docker did not report an image ID for the loaded image {id} \
             (the answer of the load has no \"Loaded image ID\" line)"
        ))),
        other => Err(LoadError::Failed(format!(
            "the host Docker reported an unexpected answer for the loaded image {id}: {other:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_and_without_registry_parse() {
        let n = parse_name("perry-server:dev-abc1234").unwrap();
        assert_eq!(
            (n.repo.as_str(), n.tag.as_str()),
            ("perry-server", "dev-abc1234")
        );
        let n = parse_name("perry-workspace-dev").unwrap();
        assert_eq!(
            (n.repo.as_str(), n.tag.as_str()),
            ("perry-workspace-dev", "latest")
        );
        let n = parse_name("localhost:5050/perry-server:dev-1-dirty").unwrap();
        assert_eq!(n.repo, "localhost:5050/perry-server");
        assert_eq!(n.tag, "dev-1-dirty");
        let n = parse_name("perry.example.org:5000/team/perry-server").unwrap();
        assert_eq!(n.repo, "perry.example.org:5000/team/perry-server");
        assert_eq!(n.tag, "latest");
    }

    #[test]
    fn bad_names_are_refused() {
        for bad in [
            "",
            "-x",
            "--help",
            "a b",
            "Perry-Server:dev",
            "perry-server:",
            "perry-server:-x",
            "perry-server@sha256:abc",
            "perry-server:dev:1",
            "/perry-server",
            "perry//server",
            "perry-server/",
            "perry-server:a/b",
            "perry;rm",
            "perry\nserver",
            "perry_server_:dev x",
            "a..b",
            "a._b",
            "a___b",
            "a-.b",
            "a.-b",
            "perry-/server",
            "team/a..b:dev",
            "perry.example.org:port/perry-server",
            "perry.example.org:/perry-server",
            "-perry.example.org/perry-server",
            "perry..example.org/perry-server",
        ] {
            assert!(
                matches!(parse_name(bad), Err(LoadError::Invalid(_))),
                "{bad:?} must be refused"
            );
        }
        for good in [
            "a.b",
            "a_b",
            "a__b",
            "a-b",
            "a---b",
            "localhost/perry-server:dev",
            "team/perry__server",
        ] {
            assert!(parse_name(good).is_ok(), "{good:?} must be accepted");
        }
        let long = "a".repeat(300);
        assert!(parse_name(&long).is_err());
    }

    #[test]
    fn the_list_has_limits() {
        assert!(matches!(parse_names(&[]), Err(LoadError::Invalid(_))));
        let many: Vec<String> = (0..=MAX_IMAGES).map(|i| format!("img{i}")).collect();
        assert!(matches!(parse_names(&many), Err(LoadError::Invalid(_))));
    }
}
