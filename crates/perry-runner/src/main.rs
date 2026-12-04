//! The `perry-runner` binary: the runner daemon.
//!
//! - `perry-runner` runs the daemon. See `DaemonConfig::from_env` for the settings.
//! - `perry-runner hello-probe` connects to the daemon, does the handshake and a ping,
//!   and exits. It needs the feature `client`. The smoke test of the runner image uses it.
//!   It reads `PERRY_RUNNER_TOKEN` and `PERRY_PROBE_URL` (default `ws://127.0.0.1:7070`).

use anyhow::Context;
use perry_runner::{Daemon, DaemonConfig};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The helper of ssh must not start the logger: it runs for each ssh call.
    if std::env::args().nth(1).as_deref() == Some("ssh-askpass") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(perry_runner::ssh::askpass_main(&args));
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "version") => {
            println!("perry-runner {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("hello-probe") => probe().await,
        Some(other) => anyhow::bail!("unknown argument: {other}"),
        None => run().await,
    }
}

async fn run() -> anyhow::Result<()> {
    let config = DaemonConfig::from_env()?;
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        listen = %config.listen,
        ws_root = %config.ws_root.display(),
        workspace = config.workspace_id.as_deref().unwrap_or("-"),
        "perry-runner starts"
    );
    let daemon = Daemon::new(config);
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        r = daemon.serve(listener) => r.context("the listener failed")?,
        _ = term.recv() => tracing::info!("SIGTERM received"),
        _ = tokio::signal::ctrl_c() => tracing::info!("SIGINT received"),
    }
    daemon.shutdown().await;
    Ok(())
}

#[cfg(feature = "client")]
async fn probe() -> anyhow::Result<()> {
    use perry_runner::client::{ClientConfig, RunnerClient};
    use std::time::Duration;

    let url = std::env::var("PERRY_PROBE_URL").unwrap_or_else(|_| "ws://127.0.0.1:7070".into());
    let token = std::env::var("PERRY_RUNNER_TOKEN").context("PERRY_RUNNER_TOKEN is required")?;
    let mut config = ClientConfig::new(url, token);
    config.connect_timeout = Duration::from_secs(5);
    let (client, _events) = RunnerClient::connect(config)
        .await
        .context("no hello_ack from the runner")?;
    client.ping().await.context("no pong from the runner")?;
    println!("hello_ack ok, ping ok, state {:?}", client.state());
    client.shutdown().await;
    Ok(())
}

#[cfg(not(feature = "client"))]
async fn probe() -> anyhow::Result<()> {
    anyhow::bail!("hello-probe needs a build with `--features client`")
}
