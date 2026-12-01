//! A live test against the local Docker. Run it with:
//!
//! ```text
//! cargo test -p perry-server docker::live_tests -- --ignored --nocapture
//! ```
//!
//! It needs the workspace image (`perry-workspace:dev`, or `PERRY_WORKSPACE_IMAGE`). It uses its own
//! network, container and volumes. It removes all of them at the end, also after a failure.
//! The workspace image can be the stub, so a fake health check replaces the TCP check.

use std::sync::Arc;

use async_trait::async_trait;
use bollard::Docker;

use super::*;
use crate::db::{Db, NewWorkspace, OidcLogin, SecretsKey};

struct AlwaysHealthy;

#[async_trait]
impl RunnerHealth for AlwaysHealthy {
    async fn check(&self, _host: &str, _port: u16) -> Result<(), String> {
        Ok(())
    }
}

async fn scenario(rt: &WorkspaceRuntime, docker: &Docker, id: &str) -> Result<(), String> {
    let name = container_name(id);
    let ep = rt.ensure_running(id).await.map_err(|e| e.to_string())?;
    assert_eq!(ep.url, format!("ws://{name}:7070"));

    let c = docker
        .inspect_container(&name, None)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(c.state.as_ref().and_then(|s| s.running), Some(true));
    let host = c.host_config.as_ref().unwrap();
    assert_eq!(host.privileged, Some(true));
    let config = c.config.as_ref().unwrap();
    let labels = config.labels.as_ref().unwrap();
    assert_eq!(labels["perry.workspace"], id);
    assert_eq!(labels["perry.kind"], "runner");
    let env = config.env.as_ref().unwrap();
    assert!(env.contains(&format!("PERRY_RUNNER_TOKEN={}", ep.token)));
    let mounts = c.mounts.as_ref().unwrap();
    let has = |vol: String, dest: &str| {
        mounts
            .iter()
            .any(|m| m.name.as_deref() == Some(&vol) && m.destination.as_deref() == Some(dest))
    };
    assert!(has(data_volume_name(id), "/ws"));
    assert!(has(docker_volume_name(id), "/var/lib/docker"));
    let stop_timeout = config.stop_timeout;
    assert_eq!(stop_timeout, Some(45));

    // Stop keeps the volumes. Start again with the same token.
    rt.stop(id).await.map_err(|e| e.to_string())?;
    let c = docker
        .inspect_container(&name, None)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(c.state.and_then(|s| s.running), Some(false));
    docker
        .inspect_volume(&data_volume_name(id))
        .await
        .map_err(|e| e.to_string())?;
    let again = rt.ensure_running(id).await.map_err(|e| e.to_string())?;
    assert_eq!(again, ep);

    // Reconcile keeps the running container.
    let report = rt.reconcile().await.map_err(|e| e.to_string())?;
    assert!(report.running.contains(&id.to_owned()), "{report:?}");
    Ok(())
}

#[tokio::test]
#[ignore = "needs the local Docker and the runner image"]
async fn live_create_stop_start_and_remove() {
    let docker = Docker::connect_with_local_defaults().expect("connect to docker");
    docker.ping().await.expect("docker is not reachable");

    let db = Db::open_memory(SecretsKey::from_slice(&[9u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let user = db
        .upsert_user_from_oidc(OidcLogin {
            issuer: "live".into(),
            sub: "live".into(),
            email: None,
            display_name: None,
            is_admin: false,
        })
        .await
        .unwrap();
    let ws = db
        .create_workspace(NewWorkspace {
            slug: "live".into(),
            name: "live".into(),
            owner_id: user.id,
            runner_image: None,
        })
        .await
        .unwrap();

    let network = format!("perry-net-live-{}", &ws.id[ws.id.len() - 8..]);
    let config = DockerConfig {
        workspace_image: std::env::var("PERRY_WORKSPACE_IMAGE")
            .or_else(|_| std::env::var("PERRY_RUNNER_IMAGE"))
            .unwrap_or_else(|_| "perry-workspace:dev".to_owned()),
        network: network.clone(),
        ..Default::default()
    };
    let rt = WorkspaceRuntime::new(
        db.clone(),
        Arc::new(BollardDocker::connect_local().unwrap()),
        Arc::new(AlwaysHealthy),
        config,
    )
    .unwrap();

    let result = scenario(&rt, &docker, &ws.id).await;

    // Clean up in all cases.
    let removed = rt.remove(&ws.id).await;
    let net = docker.remove_network(&network).await;
    result.expect("scenario failed");
    removed.expect("remove failed");
    net.expect("remove network failed");

    assert!(
        docker
            .inspect_container(&container_name(&ws.id), None)
            .await
            .is_err()
    );
    assert!(
        docker
            .inspect_volume(&data_volume_name(&ws.id))
            .await
            .is_err()
    );
    assert!(
        docker
            .inspect_volume(&docker_volume_name(&ws.id))
            .await
            .is_err()
    );
}
