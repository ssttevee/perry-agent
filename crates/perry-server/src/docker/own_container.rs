//! The container of the server itself (WI-124).
//!
//! A server in a container (`docker run`) joins the workspace network on its own, so that it
//! reaches the workspace containers by name. For this it must know its own container.
//!
//! Sources, in this order:
//! 1. `/proc/self/mountinfo`: Docker bind-mounts `/etc/hostname` and `/etc/resolv.conf` from
//!    `.../containers/<id>/...`. This works with a custom `--hostname`.
//! 2. `/proc/self/cgroup`: the cgroup path of the container holds the id (cgroup v1 and v2 with
//!    a private or host cgroup namespace may hide it).
//! 3. `HOSTNAME`: Docker sets it to the first 12 characters of the id, unless the user gives
//!    `--hostname`.
//!
//! Each candidate is checked with Docker: the container must exist and its id must start with
//! the candidate. So a custom host name never selects another container.

use super::api::{ContainerInfo, DockerApi};

/// The ids (64 hex characters) in the text, in order of appearance.
fn full_ids(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<String>| {
        if run.len() == 64 && !out.contains(run) {
            out.push(run.clone());
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_hexdigit() && !c.is_ascii_uppercase() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// The container ids in the text of `/proc/self/mountinfo`.
pub fn ids_from_mountinfo(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.contains("/containers/"))
        .flat_map(full_ids)
        .collect()
}

/// The container ids in the text of `/proc/self/cgroup`.
pub fn ids_from_cgroup(text: &str) -> Vec<String> {
    full_ids(text)
}

/// All candidates in the order of use. The host name counts only when it is hex.
pub fn candidates(mountinfo: &str, cgroup: &str, hostname: Option<&str>) -> Vec<String> {
    let mut out = ids_from_mountinfo(mountinfo);
    for id in ids_from_cgroup(cgroup) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if let Some(h) = hostname.map(str::trim)
        && h.len() >= 12
        && h.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        && !out.contains(&h.to_owned())
    {
        out.push(h.to_owned());
    }
    out
}

/// True when this process very likely runs in a container.
fn in_container(candidates: &[String]) -> bool {
    !candidates.is_empty() || std::path::Path::new("/.dockerenv").exists()
}

/// Find the container of this server. `None` when the server does not run in a container, or
/// when it cannot find it. The second case logs a warning.
pub async fn find(docker: &dyn DockerApi) -> Option<ContainerInfo> {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let hostname = std::env::var("HOSTNAME").ok();
    let list = candidates(
        &read("/proc/self/mountinfo"),
        &read("/proc/self/cgroup"),
        hostname.as_deref(),
    );
    find_in(docker, &list, in_container(&list)).await
}

async fn find_in(
    docker: &dyn DockerApi,
    list: &[String],
    in_container: bool,
) -> Option<ContainerInfo> {
    for candidate in list {
        match docker.inspect_container(candidate).await {
            Ok(Some(info)) if info.id.starts_with(candidate.as_str()) => return Some(info),
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, "cannot ask Docker for the own container");
                return None;
            }
        }
    }
    if in_container {
        tracing::warn!(
            "the server runs in a container, but cannot find the id of that container (host network mode or a hidden cgroup?). It does not join the workspace network itself. Connect it to that network with `docker network connect`"
        );
    }
    None
}

/// Make the network and connect the own container to it. A failure is a warning, not an error:
/// the server can still serve the API.
pub async fn join_network(docker: &dyn DockerApi, own: Option<&ContainerInfo>, network: &str) {
    if let Err(err) = docker.ensure_network(network).await {
        tracing::warn!(%err, network, "cannot make the workspace network");
        return;
    }
    let Some(own) = own else { return };
    match docker.connect_to_network(&own.id, network).await {
        Ok(true) => tracing::info!(network, "the server joined the workspace network"),
        Ok(false) => {}
        Err(err) => tracing::warn!(
            %err,
            network,
            "cannot connect the server container to the workspace network. Connect it with `docker network connect`"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "3f2a9c0b1d4e5f60718293a4b5c6d7e8f9011223344556677889900aabbccdde";

    #[test]
    fn the_id_is_in_the_mountinfo_of_a_container() {
        let text = format!(
            "1 0 0:1 / / rw - overlay overlay rw\n\
             2 1 8:1 /var/lib/docker/containers/{ID}/resolv.conf /etc/resolv.conf rw - ext4 /dev/sda1 rw\n\
             3 1 8:1 /var/lib/docker/volumes/{}/_data /data rw - ext4 /dev/sda1 rw\n",
            "a".repeat(64)
        );
        assert_eq!(ids_from_mountinfo(&text), [ID]);
        assert!(ids_from_mountinfo("1 0 0:1 / / rw - overlay overlay rw\n").is_empty());
    }

    #[test]
    fn the_id_is_in_the_cgroup_path() {
        let v1 = format!("12:cpu:/docker/{ID}\n");
        let v2 = format!("0::/system.slice/docker-{ID}.scope\n");
        let k8s = format!("0::/kubepods/burstable/pod1234/{ID}\n");
        for text in [v1, v2, k8s] {
            assert_eq!(ids_from_cgroup(&text), [ID], "{text}");
        }
        assert!(ids_from_cgroup("0::/\n").is_empty());
    }

    #[test]
    fn candidates_have_a_fixed_order_and_no_duplicates() {
        let mountinfo =
            format!("2 1 8:1 /x/containers/{ID}/hostname /etc/hostname rw - ext4 d rw\n");
        let cgroup = format!("0::/docker/{ID}\n");
        assert_eq!(
            candidates(&mountinfo, &cgroup, Some(&ID[..12])),
            [ID, &ID[..12]]
        );
        assert_eq!(
            candidates("", "", Some("perry-server")),
            Vec::<String>::new()
        );
        assert_eq!(candidates("", "", Some(&ID[..12])), [&ID[..12]]);
    }

    use super::super::api::{ContainerSpec, DockerError, Labels, VolumeInfo, VolumeSpec};
    use async_trait::async_trait;
    use std::sync::Mutex;

    /// A Docker with one container and a log of the network calls.
    #[derive(Default)]
    struct Fake {
        own: Option<ContainerInfo>,
        log: Mutex<Vec<String>>,
        fail_connect: bool,
    }

    #[async_trait]
    impl DockerApi for Fake {
        async fn ensure_network(&self, n: &str) -> Result<(), DockerError> {
            self.log.lock().unwrap().push(format!("ensure {n}"));
            Ok(())
        }
        async fn connect_to_network(&self, c: &str, n: &str) -> Result<bool, DockerError> {
            self.log.lock().unwrap().push(format!("connect {c} {n}"));
            if self.fail_connect {
                Err(DockerError::Other("no".into()))
            } else {
                Ok(true)
            }
        }
        async fn inspect_container(&self, n: &str) -> Result<Option<ContainerInfo>, DockerError> {
            Ok(self
                .own
                .clone()
                .filter(|c| c.id.starts_with(n) || c.name == n))
        }
        async fn create_volume(&self, _: &VolumeSpec) -> Result<(), DockerError> {
            unimplemented!()
        }
        async fn inspect_volume(&self, _: &str) -> Result<Option<VolumeInfo>, DockerError> {
            unimplemented!()
        }
        async fn list_volumes(&self, _: &Labels) -> Result<Vec<VolumeInfo>, DockerError> {
            unimplemented!()
        }
        async fn remove_volume(&self, _: &str) -> Result<(), DockerError> {
            unimplemented!()
        }
        async fn inspect_image(&self, _: &str) -> Result<Option<String>, DockerError> {
            unimplemented!()
        }
        async fn pull_image(&self, _: &str) -> Result<(), DockerError> {
            unimplemented!()
        }
        async fn create_container(&self, _: &ContainerSpec) -> Result<String, DockerError> {
            unimplemented!()
        }
        async fn list_containers(&self, _: &Labels) -> Result<Vec<ContainerInfo>, DockerError> {
            unimplemented!()
        }
        async fn start_container(&self, _: &str) -> Result<(), DockerError> {
            unimplemented!()
        }
        async fn stop_container(&self, _: &str, _: u64) -> Result<(), DockerError> {
            unimplemented!()
        }
        async fn remove_container(&self, _: &str) -> Result<(), DockerError> {
            unimplemented!()
        }
    }

    fn info(id: &str, name: &str) -> ContainerInfo {
        ContainerInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            image: String::new(),
            image_id: String::new(),
            labels: Labels::new(),
            env: Vec::new(),
            running: true,
            ws_mount: None,
        }
    }

    #[tokio::test]
    async fn find_accepts_only_a_container_whose_id_matches() {
        let fake = Fake {
            own: Some(info(ID, "perry-server")),
            ..Default::default()
        };
        let found = find_in(&fake, &[ID.to_owned()], true).await;
        assert_eq!(found.unwrap().id, ID);
        // A candidate that Docker resolves by name to another container is not accepted.
        let other = Fake {
            own: Some(info(&"b".repeat(64), "aaaaaaaaaaaa")),
            ..Default::default()
        };
        assert!(
            find_in(&other, &["aaaaaaaaaaaa".to_owned()], true)
                .await
                .is_none()
        );
        assert!(find_in(&fake, &[], false).await.is_none());
    }

    #[tokio::test]
    async fn the_server_joins_the_network_by_the_container_id() {
        let fake = Fake::default();
        join_network(&fake, Some(&info(ID, "perry-server")), "my-net").await;
        assert_eq!(
            *fake.log.lock().unwrap(),
            ["ensure my-net".to_owned(), format!("connect {ID} my-net")]
        );
        // No own container: only the network is made.
        let fake = Fake::default();
        join_network(&fake, None, "my-net").await;
        assert_eq!(*fake.log.lock().unwrap(), ["ensure my-net"]);
        // A failed connect is not fatal.
        let fake = Fake {
            fail_connect: true,
            ..Default::default()
        };
        join_network(&fake, Some(&info(ID, "x")), "my-net").await;
    }
}
