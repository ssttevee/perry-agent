//! Copy the settings of a container to a new container with a new image (WI-125).
//!
//! The self-update of a server in one container makes the new container from the inspect data
//! of the old one. [`build`] is a pure function: inspect data in, create body out.
//!
//! What it keeps: the environment, the labels, the command, the entrypoint, the user, the
//! working directory, the health check, the stop settings, and the complete `HostConfig`
//! (ports, mounts, restart policy, limits, security). It keeps the networks with their
//! aliases and their fixed addresses.
//!
//! What it leaves out: every value that the OLD image gave (it is equal to the default of the
//! old image), so that the NEW image gives its own default. For example `PERRY_BUILD_ID` and
//! the health check come from the image. Docker does not keep the information whether a
//! user typed a value that is equal to the image default. Such a value counts as a default.
//! This is a known limit.

use std::collections::{BTreeMap, HashMap};

use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, EndpointIpamConfig, EndpointSettings,
    ImageConfig, NetworkingConfig,
};

/// The label that marks the server container that an update made.
pub const LABEL_UPDATE_SERVER: &str = "perry.update.server";
/// The label of the helper container of an update (also the Compose updater).
pub const LABEL_UPDATE: &str = "perry.update";

/// What the update replaces in the environment of the server.
#[derive(Debug, Clone, Default)]
pub struct EnvReplace {
    /// The new workspace image. It replaces `PERRY_WORKSPACE_IMAGE` and `PERRY_RUNNER_IMAGE`
    /// when the old container has them.
    pub workspace_image: Option<String>,
    /// The new server image. It replaces `PERRY_SERVER_IMAGE` when the old container has it.
    pub server_image: Option<String>,
}

/// The new container. It can go to a file, so that a helper that starts again makes the same
/// container.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NewContainer {
    /// The create body. It has only the first network.
    pub body: ContainerCreateBody,
    /// The other networks. Connect them after the create and before the start.
    pub extra_networks: Vec<NamedEndpoint>,
}

/// Make the create body of the new container.
///
/// - `old` is the inspect data of the old container.
/// - `old_image` is the config of the OLD image (the defaults to leave out).
/// - `new_image` is the reference of the new image.
pub fn build(
    old: &ContainerInspectResponse,
    old_image: &ImageConfig,
    new_image: &str,
    update_id: &str,
    replace: &EnvReplace,
) -> Result<NewContainer, String> {
    let old_id = old.id.clone().unwrap_or_default();
    let config = old
        .config
        .clone()
        .ok_or("the inspect data of the container has no config")?;
    let mut host = old
        .host_config
        .clone()
        .ok_or("the inspect data of the container has no host config")?;
    if host.auto_remove == Some(true) {
        return Err("the container has the option --rm; the update cannot keep the old container for a rollback".to_owned());
    }
    let mode = host.network_mode.clone().unwrap_or_default();
    if mode == "host" || mode.starts_with("container:") {
        return Err(format!(
            "the network mode {mode:?} is not supported; the update must reach the new server on a network"
        ));
    }
    host.container_id_file = None;
    host.binds = Some(merged_binds(old, &host));

    let mut labels: HashMap<String, String> = config.labels.clone().unwrap_or_default();
    if let Some(defaults) = &old_image.labels {
        labels.retain(|k, v| defaults.get(k) != Some(v));
    }
    labels.remove(LABEL_UPDATE);
    labels.insert(LABEL_UPDATE_SERVER.to_owned(), update_id.to_owned());

    let body = ContainerCreateBody {
        hostname: config
            .hostname
            .clone()
            .filter(|h| !h.is_empty() && !old_id.starts_with(h.as_str())),
        domainname: config.domainname.clone().filter(|d| !d.is_empty()),
        user: differs(&config.user, &old_image.user)
            .then(|| config.user.clone().unwrap_or_default()),
        attach_stdin: config.attach_stdin,
        attach_stdout: config.attach_stdout,
        attach_stderr: config.attach_stderr,
        exposed_ports: {
            let defaults = old_image.exposed_ports.clone().unwrap_or_default();
            let ports: Vec<String> = config
                .exposed_ports
                .clone()
                .unwrap_or_default()
                .into_iter()
                .filter(|p| !defaults.contains(p))
                .collect();
            (!ports.is_empty()).then_some(ports)
        },
        tty: config.tty,
        open_stdin: config.open_stdin,
        stdin_once: config.stdin_once,
        env: Some(env_of(&config.env, &old_image.env, &old_id, replace)),
        cmd: list_differs(&config.cmd, &old_image.cmd)
            .then(|| config.cmd.clone().unwrap_or_default()),
        healthcheck: (config.healthcheck != old_image.healthcheck)
            .then(|| config.healthcheck.clone())
            .flatten(),
        image: Some(new_image.to_owned()),
        // Anonymous volumes are in the binds. A new list would make new anonymous volumes.
        volumes: None,
        working_dir: differs(&config.working_dir, &old_image.working_dir)
            .then(|| config.working_dir.clone().unwrap_or_default()),
        entrypoint: list_differs(&config.entrypoint, &old_image.entrypoint)
            .then(|| config.entrypoint.clone().unwrap_or_default()),
        network_disabled: config.network_disabled,
        labels: Some(labels),
        stop_signal: differs(&config.stop_signal, &old_image.stop_signal)
            .then(|| config.stop_signal.clone().unwrap_or_default()),
        stop_timeout: config.stop_timeout,
        host_config: Some(host),
        ..Default::default()
    };

    let (first, extra) = networks_of(old, &mode, &old_id);
    let mut body = body;
    body.networking_config = first.map(|(name, endpoint)| NetworkingConfig {
        endpoints_config: Some(HashMap::from([(name, endpoint)])),
    });
    Ok(NewContainer {
        body,
        extra_networks: extra,
    })
}

/// An optional text differs from the default. `None` and an empty text are the same.
fn differs(value: &Option<String>, default: &Option<String>) -> bool {
    value.as_deref().unwrap_or("") != default.as_deref().unwrap_or("")
}

fn list_differs(value: &Option<Vec<String>>, default: &Option<Vec<String>>) -> bool {
    let empty = Vec::new();
    value.as_ref().unwrap_or(&empty) != default.as_ref().unwrap_or(&empty)
}

/// The environment of the new container: the entries that the image did not give, with the
/// replaced values.
fn env_of(
    env: &Option<Vec<String>>,
    defaults: &Option<Vec<String>>,
    old_id: &str,
    replace: &EnvReplace,
) -> Vec<String> {
    let defaults = defaults.clone().unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for entry in env.clone().unwrap_or_default() {
        if defaults.contains(&entry) {
            continue;
        }
        let (key, value) = entry.split_once('=').unwrap_or((entry.as_str(), ""));
        // Docker sets HOSTNAME to the short ID of the old container. The new one has its own.
        if key == "HOSTNAME" && !value.is_empty() && old_id.starts_with(value) {
            continue;
        }
        let new_value = match key {
            "PERRY_WORKSPACE_IMAGE" | "PERRY_RUNNER_IMAGE" => replace.workspace_image.as_deref(),
            "PERRY_SERVER_IMAGE" => replace.server_image.as_deref(),
            _ => None,
        };
        out.push(match new_value {
            Some(v) => format!("{key}={v}"),
            None => entry,
        });
    }
    out
}

/// The destination of a bind entry `source:destination[:options]`.
fn bind_destination(bind: &str) -> Option<&str> {
    bind.split(':').nth(1)
}

/// The binds of the host config, and a bind for each volume of the old container that has no
/// bind and no mount. The second kind is an anonymous volume of the image (`VOLUME /data`).
/// The new container must use the same volume, or the data would stay in the old one.
fn merged_binds(old: &ContainerInspectResponse, host: &bollard::models::HostConfig) -> Vec<String> {
    let mut binds = host.binds.clone().unwrap_or_default();
    let mut covered: Vec<String> = binds
        .iter()
        .filter_map(|b| bind_destination(b).map(str::to_owned))
        .collect();
    covered.extend(
        host.mounts
            .iter()
            .flatten()
            .filter_map(|m| m.target.clone()),
    );
    for mount in old.mounts.iter().flatten() {
        let Some(dest) = mount.destination.clone() else {
            continue;
        };
        if covered.contains(&dest) {
            continue;
        }
        let source = match mount.typ.as_deref() {
            Some("volume") => mount.name.clone(),
            Some("bind") => mount.source.clone(),
            _ => None,
        };
        let Some(source) = source.filter(|s| !s.is_empty()) else {
            continue;
        };
        let ro = if mount.rw == Some(false) { ":ro" } else { "" };
        binds.push(format!("{source}:{dest}{ro}"));
        covered.push(dest);
    }
    binds
}

/// A network name and the settings of the endpoint on it.
type NamedEndpoint = (String, EndpointSettings);

/// The first network and the other networks, with cleaned endpoint settings.
fn networks_of(
    old: &ContainerInspectResponse,
    mode: &str,
    old_id: &str,
) -> (Option<NamedEndpoint>, Vec<NamedEndpoint>) {
    let networks: BTreeMap<String, EndpointSettings> = old
        .network_settings
        .as_ref()
        .and_then(|n| n.networks.clone())
        .unwrap_or_default()
        .into_iter()
        .collect();
    if networks.is_empty() {
        return (None, Vec::new());
    }
    // The network of the network mode goes first. "default" means "bridge".
    let wanted = if mode.is_empty() || mode == "default" {
        "bridge"
    } else {
        mode
    };
    let first_name = if networks.contains_key(wanted) {
        wanted.to_owned()
    } else {
        networks.keys().next().cloned().unwrap_or_default()
    };
    let mut first = None;
    let mut extra = Vec::new();
    for (name, endpoint) in networks {
        let clean = clean_endpoint(endpoint, old_id);
        if name == first_name {
            first = Some((name, clean));
        } else {
            extra.push((name, clean));
        }
    }
    (first, extra)
}

/// Keep what the user chose: aliases, fixed addresses, links and driver options. Leave out
/// what Docker made: the IDs, the addresses, the gateways and the MAC address.
fn clean_endpoint(endpoint: EndpointSettings, old_id: &str) -> EndpointSettings {
    let short = &old_id[..old_id.len().min(12)];
    let aliases: Vec<String> = endpoint
        .aliases
        .unwrap_or_default()
        .into_iter()
        .filter(|a| !a.is_empty() && a != old_id && a != short)
        .collect();
    let ipam = endpoint.ipam_config.filter(|i| {
        i.ipv4_address.as_deref().is_some_and(|a| !a.is_empty())
            || i.ipv6_address.as_deref().is_some_and(|a| !a.is_empty())
    });
    EndpointSettings {
        ipam_config: ipam.map(|i| EndpointIpamConfig {
            ipv4_address: i.ipv4_address.filter(|a| !a.is_empty()),
            ipv6_address: i.ipv6_address.filter(|a| !a.is_empty()),
            link_local_ips: i.link_local_ips,
        }),
        links: endpoint.links.filter(|l| !l.is_empty()),
        aliases: (!aliases.is_empty()).then_some(aliases),
        driver_opts: endpoint.driver_opts.filter(|d| !d.is_empty()),
        gw_priority: endpoint.gw_priority,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bollard::models::{
        ContainerConfig, HostConfig, MountPoint, NetworkSettings, PortBinding, RestartPolicy,
        RestartPolicyNameEnum,
    };

    const OLD_ID: &str = "3f2a9c0b1d4e5f60718293a4b5c6d7e8f9011223344556677889900aabbccdde";

    fn s(v: &[&str]) -> Option<Vec<String>> {
        Some(v.iter().map(|x| (*x).to_owned()).collect())
    }

    fn image() -> ImageConfig {
        ImageConfig {
            user: Some("perry".into()),
            exposed_ports: s(&["8080/tcp"]),
            env: s(&["PATH=/usr/bin", "PERRY_BUILD_ID=old", "PERRY_WEB_DIR=/web"]),
            cmd: None,
            entrypoint: s(&["/usr/bin/tini", "--", "/usr/local/bin/perry-server"]),
            labels: Some(HashMap::from([(
                "org.opencontainers.image.version".to_owned(),
                "old".to_owned(),
            )])),
            healthcheck: Some(bollard::models::HealthConfig {
                test: s(&["CMD", "curl", "x"]),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn old() -> ContainerInspectResponse {
        let mut labels = image().labels.unwrap();
        labels.insert("owner".into(), "me".into());
        ContainerInspectResponse {
            id: Some(OLD_ID.into()),
            name: Some("/perry-server".into()),
            config: Some(ContainerConfig {
                hostname: Some(OLD_ID[..12].into()),
                user: Some("perry".into()),
                exposed_ports: s(&["8080/tcp"]),
                env: s(&[
                    "PATH=/usr/bin",
                    "PERRY_BUILD_ID=old",
                    "PERRY_WEB_DIR=/web",
                    "PERRY_BASE_URL=https://perry.example.org",
                    "PERRY_WORKSPACE_IMAGE=ghcr.io/x/perry-workspace:old",
                    "PERRY_AUTH_CLIENT_SECRET=s3cret",
                ]),
                cmd: None,
                entrypoint: s(&["/usr/bin/tini", "--", "/usr/local/bin/perry-server"]),
                healthcheck: image().healthcheck,
                labels: Some(labels),
                image: Some("ghcr.io/x/perry-server:old".into()),
                volumes: Some(vec!["/data".into()]),
                ..Default::default()
            }),
            host_config: Some(HostConfig {
                binds: s(&[
                    "/var/run/docker.sock:/var/run/docker.sock",
                    "perry-data:/data",
                ]),
                network_mode: Some("perry-net".into()),
                port_bindings: Some(HashMap::from([(
                    "8080/tcp".to_owned(),
                    Some(vec![PortBinding {
                        host_ip: Some("0.0.0.0".into()),
                        host_port: Some("9443".into()),
                    }]),
                )])),
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                    maximum_retry_count: None,
                }),
                ..Default::default()
            }),
            network_settings: Some(NetworkSettings {
                networks: Some(HashMap::from([
                    (
                        "perry-net".to_owned(),
                        EndpointSettings {
                            aliases: s(&["perry-server", &OLD_ID[..12]]),
                            ip_address: Some("172.20.0.2".into()),
                            mac_address: Some("02:42:ac:14:00:02".into()),
                            network_id: Some("abc".into()),
                            endpoint_id: Some("def".into()),
                            ..Default::default()
                        },
                    ),
                    (
                        "other".to_owned(),
                        EndpointSettings {
                            aliases: s(&[&OLD_ID[..12]]),
                            ipam_config: Some(EndpointIpamConfig {
                                ipv4_address: Some("10.9.0.5".into()),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    ),
                ])),
                ..Default::default()
            }),
            mounts: Some(vec![
                MountPoint {
                    typ: Some("volume".into()),
                    name: Some("perry-data".into()),
                    destination: Some("/data".into()),
                    rw: Some(true),
                    ..Default::default()
                },
                MountPoint {
                    typ: Some("bind".into()),
                    source: Some("/var/run/docker.sock".into()),
                    destination: Some("/var/run/docker.sock".into()),
                    rw: Some(true),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        }
    }

    fn replace() -> EnvReplace {
        EnvReplace {
            workspace_image: Some("ghcr.io/x/perry-workspace:new".into()),
            server_image: Some("ghcr.io/x/perry-server:new".into()),
        }
    }

    fn make() -> NewContainer {
        build(
            &old(),
            &image(),
            "ghcr.io/x/perry-server:new",
            "u1",
            &replace(),
        )
        .unwrap()
    }

    #[test]
    fn the_image_defaults_are_left_out() {
        let b = make().body;
        assert_eq!(b.image.as_deref(), Some("ghcr.io/x/perry-server:new"));
        // The env of the image is gone, the env of the user stays.
        assert_eq!(
            b.env.unwrap(),
            [
                "PERRY_BASE_URL=https://perry.example.org",
                "PERRY_WORKSPACE_IMAGE=ghcr.io/x/perry-workspace:new",
                "PERRY_AUTH_CLIENT_SECRET=s3cret",
            ]
        );
        assert_eq!(b.user, None);
        assert_eq!(b.cmd, None);
        assert_eq!(b.entrypoint, None);
        assert_eq!(b.healthcheck, None);
        assert_eq!(b.exposed_ports, None);
        assert_eq!(b.volumes, None);
        // The short ID of the old container is not the host name of the new one.
        assert_eq!(b.hostname, None);
        let labels = b.labels.unwrap();
        assert_eq!(labels.get("owner").map(String::as_str), Some("me"));
        assert!(!labels.contains_key("org.opencontainers.image.version"));
        assert_eq!(
            labels.get(LABEL_UPDATE_SERVER).map(String::as_str),
            Some("u1")
        );
    }

    #[test]
    fn a_value_that_the_user_changed_stays() {
        let mut o = old();
        let c = o.config.as_mut().unwrap();
        c.cmd = s(&["--config", "/c.toml"]);
        c.working_dir = Some("/srv".into());
        c.user = Some("1000:1000".into());
        c.hostname = Some("perry.example.org".into());
        c.env.as_mut().unwrap().push("PERRY_BUILD_ID=mine".into());
        c.healthcheck = Some(bollard::models::HealthConfig {
            test: s(&["NONE"]),
            ..Default::default()
        });
        let b = build(&o, &image(), "n", "u1", &replace()).unwrap().body;
        assert_eq!(b.cmd, s(&["--config", "/c.toml"]));
        assert_eq!(b.working_dir.as_deref(), Some("/srv"));
        assert_eq!(b.user.as_deref(), Some("1000:1000"));
        assert_eq!(b.hostname.as_deref(), Some("perry.example.org"));
        assert!(b.env.unwrap().contains(&"PERRY_BUILD_ID=mine".to_owned()));
        // The user turned the health check off (`NONE`): it stays off.
        assert_eq!(b.healthcheck.unwrap().test, s(&["NONE"]));
    }

    #[test]
    fn both_workspace_variables_and_the_server_variable_change() {
        let mut o = old();
        let env = o.config.as_mut().unwrap().env.as_mut().unwrap();
        env.push("PERRY_RUNNER_IMAGE=old-runner".into());
        env.push("PERRY_SERVER_IMAGE=ghcr.io/x/perry-server:old".into());
        let env = build(&o, &image(), "n", "u1", &replace())
            .unwrap()
            .body
            .env
            .unwrap();
        assert!(env.contains(&"PERRY_RUNNER_IMAGE=ghcr.io/x/perry-workspace:new".to_owned()));
        assert!(env.contains(&"PERRY_SERVER_IMAGE=ghcr.io/x/perry-server:new".to_owned()));
        // Without a replace value, the value stays.
        let env = build(&o, &image(), "n", "u1", &EnvReplace::default())
            .unwrap()
            .body
            .env
            .unwrap();
        assert!(env.contains(&"PERRY_RUNNER_IMAGE=old-runner".to_owned()));
    }

    #[test]
    fn the_host_config_is_kept() {
        let h = make().body.host_config.unwrap();
        assert_eq!(h.network_mode.as_deref(), Some("perry-net"));
        assert_eq!(
            h.binds.unwrap(),
            [
                "/var/run/docker.sock:/var/run/docker.sock",
                "perry-data:/data"
            ]
        );
        assert_eq!(
            h.port_bindings.unwrap()["8080/tcp"].as_ref().unwrap()[0]
                .host_port
                .as_deref(),
            Some("9443")
        );
        assert_eq!(
            h.restart_policy.unwrap().name,
            Some(RestartPolicyNameEnum::UNLESS_STOPPED)
        );
    }

    #[test]
    fn an_anonymous_volume_of_the_old_container_is_bound_by_name() {
        let mut o = old();
        o.host_config.as_mut().unwrap().binds = s(&["/var/run/docker.sock:/var/run/docker.sock"]);
        o.mounts.as_mut().unwrap()[0].name = Some("0123456789abcdef".into());
        let h = build(&o, &image(), "n", "u1", &replace())
            .unwrap()
            .body
            .host_config
            .unwrap();
        assert_eq!(
            h.binds.unwrap(),
            [
                "/var/run/docker.sock:/var/run/docker.sock",
                "0123456789abcdef:/data"
            ]
        );
    }

    #[test]
    fn the_networks_keep_aliases_and_fixed_addresses_only() {
        let n = make();
        let ep = n.body.networking_config.unwrap().endpoints_config.unwrap();
        assert_eq!(ep.len(), 1);
        let first = &ep["perry-net"];
        // The short ID alias is gone. The alias of the user stays.
        assert_eq!(first.aliases, s(&["perry-server"]));
        assert_eq!(first.ip_address, None);
        assert_eq!(first.mac_address, None);
        assert_eq!(first.network_id, None);
        assert_eq!(first.endpoint_id, None);
        assert_eq!(n.extra_networks.len(), 1);
        let (name, other) = &n.extra_networks[0];
        assert_eq!(name, "other");
        assert_eq!(other.aliases, None);
        assert_eq!(
            other.ipam_config.as_ref().unwrap().ipv4_address.as_deref(),
            Some("10.9.0.5")
        );
    }

    #[test]
    fn an_unsupported_container_is_refused() {
        let mut o = old();
        o.host_config.as_mut().unwrap().auto_remove = Some(true);
        assert!(
            build(&o, &image(), "n", "u", &replace())
                .unwrap_err()
                .contains("--rm")
        );
        let mut o = old();
        o.host_config.as_mut().unwrap().network_mode = Some("host".into());
        assert!(
            build(&o, &image(), "n", "u", &replace())
                .unwrap_err()
                .contains("host")
        );
        let mut o = old();
        o.host_config.as_mut().unwrap().network_mode = Some("container:abc".into());
        assert!(build(&o, &image(), "n", "u", &replace()).is_err());
        let mut o = old();
        o.config = None;
        assert!(build(&o, &image(), "n", "u", &replace()).is_err());
    }

    #[test]
    fn a_label_of_an_earlier_update_is_replaced() {
        let mut o = old();
        let labels = o.config.as_mut().unwrap().labels.as_mut().unwrap();
        labels.insert(LABEL_UPDATE_SERVER.into(), "u0".into());
        labels.insert(LABEL_UPDATE.into(), "u0".into());
        let labels = build(&o, &image(), "n", "u1", &replace())
            .unwrap()
            .body
            .labels
            .unwrap();
        assert_eq!(
            labels.get(LABEL_UPDATE_SERVER).map(String::as_str),
            Some("u1")
        );
        assert!(!labels.contains_key(LABEL_UPDATE));
    }
}
