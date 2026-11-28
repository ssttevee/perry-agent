//! The `perry-server` binary: `perry-server --config <path>`.
//!
//! This file reads the config, opens the database, builds the app (`perry_server::app`),
//! serves it and handles the stop signals. The wiring is in the `app` module.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Parser;
use perry_server::app::{self, AppDeps};
use perry_server::config::ServerConfig;
use perry_server::db::{Db, SecretsKey};

/// Perry server.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// Path of the TOML config file.
    #[arg(long)]
    config: PathBuf,
}

/// Read the secrets key: 64 hex characters, or exactly 32 raw bytes.
fn read_key(path: &std::path::Path) -> anyhow::Result<SecretsKey> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    if let Ok(text) = std::str::from_utf8(&bytes)
        && let Ok(key) = SecretsKey::from_hex(text.trim())
    {
        return Ok(key);
    }
    match SecretsKey::from_slice(&bytes) {
        Ok(key) => Ok(key),
        Err(_) => bail!("the secrets key file must have 64 hex characters or 32 raw bytes"),
    }
}

/// Wait for Ctrl-C or SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let cli = Cli::parse();
    let text = std::fs::read_to_string(&cli.config)
        .with_context(|| format!("cannot read {}", cli.config.display()))?;
    let config: ServerConfig = toml::from_str(&text).context("invalid config file")?;

    std::fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("cannot create {}", config.data_dir.display()))?;
    let key = read_key(&config.secrets_key_file)?;
    let db = Db::open(config.data_dir.join("perry.db"), key)
        .await
        .context("cannot open the database")?;
    db.migrate().await.context("cannot migrate the database")?;

    let deps = AppDeps::docker(&config, db.clone()).context("cannot set up Docker")?;
    let app = app::build(&config, db, deps)
        .await
        .context("cannot start the app")?;
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    tracing::info!(listen = %config.listen, "perry-server started");
    // Open WebSocket connections keep a graceful shutdown open. Give them a short time.
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    // Connect info gives the peer address to the proxy (`X-Forwarded-For`).
    let make_service = app
        .router
        .clone()
        .into_make_service_with_connect_info::<std::net::SocketAddr>();
    let server = axum::serve(listener, make_service).with_graceful_shutdown(async {
        let _ = stop_rx.await;
    });
    let server = std::future::IntoFuture::into_future(server);
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => result.context("server error")?,
        () = shutdown_signal() => {
            let _ = stop_tx.send(());
            match tokio::time::timeout(Duration::from_secs(10), &mut server).await {
                Ok(result) => result.context("server error")?,
                Err(_) => tracing::warn!("open connections did not close in 10 s"),
            }
        }
    }
    tracing::info!("perry-server stops");
    app.shutdown().await;
    Ok(())
}
