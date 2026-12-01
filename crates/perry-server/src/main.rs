//! The `perry-server` binary: `perry-server --config <path>`.
//!
//! This file reads the config, opens the database, builds the app (`perry_server::app`),
//! serves it and handles the stop signals. The wiring is in the `app` module.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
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
    /// Without a command, the server starts.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List the Docker containers and volumes of Perry that have no workspace in the
    /// database. Remove them with `--apply`. Stop the server first.
    CleanupOrphans {
        /// Remove the orphans. Without this flag the command only lists them.
        #[arg(long)]
        apply: bool,
        /// Remove the orphans even if the database has no workspace at all. Use it only if
        /// you are sure that the config file belongs to the server that made the resources.
        #[arg(long)]
        allow_empty_database: bool,
    },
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

/// The `cleanup-orphans` command.
async fn cleanup_orphans(
    config: &ServerConfig,
    apply: bool,
    allow_empty_database: bool,
) -> anyhow::Result<()> {
    use perry_server::docker::{BollardDocker, CleanupOutcome, ResourceKind};

    // An empty new database would make every resource look like an orphan. So the database
    // must exist already.
    let db_path = config.data_dir.join("perry.db");
    if !db_path.is_file() {
        bail!(
            "{} does not exist. Use the config file of the server that made the resources.",
            db_path.display()
        );
    }
    let key = read_key(&config.secrets_key_file)?;
    let db = Db::open(db_path, key)
        .await
        .context("cannot open the database")?;
    let docker = BollardDocker::connect_local().context("cannot set up Docker")?;
    let report = perry_server::docker::cleanup_orphans(&db, &docker, apply, allow_empty_database)
        .await
        .context("clean-up failed")?;
    if report.items.is_empty() {
        println!("No orphan resources.");
        return Ok(());
    }
    for item in &report.items {
        let kind = match item.kind {
            ResourceKind::Container => "container",
            ResourceKind::Volume => "volume",
        };
        let state = match &item.outcome {
            CleanupOutcome::Found => "orphan".to_owned(),
            CleanupOutcome::Removed => "removed".to_owned(),
            CleanupOutcome::Skipped(why) => format!("skipped ({why})"),
            CleanupOutcome::Failed(why) => format!("FAILED ({why})"),
        };
        println!("{kind:9} {} {state}", item.name);
    }
    if !apply && !report.with(|o| *o == CleanupOutcome::Found).is_empty() {
        println!("This was a dry run. Use --apply to remove the orphans.");
    }
    if report.has_failures() {
        bail!("some resources were not removed");
    }
    Ok(())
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
    let mut config: ServerConfig = toml::from_str(&text).context("invalid config file")?;
    if perry_server::docker::uses_legacy_image_key(&text) {
        tracing::warn!(
            "[docker] runner_image is a deprecated name; use workspace_image in the config"
        );
    }
    config.web.apply_env_dir(
        std::env::var(perry_server::web::WEB_DIR_ENV)
            .ok()
            .as_deref(),
    );

    config.docker.apply_env_dev_registry(
        std::env::var(perry_server::docker::DEV_REGISTRY_ENV)
            .ok()
            .as_deref(),
    );

    if let Some(Command::CleanupOrphans {
        apply,
        allow_empty_database,
    }) = cli.command
    {
        return cleanup_orphans(&config, apply, allow_empty_database).await;
    }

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
    match perry_server::docker::BollardDocker::connect_local() {
        Ok(docker) => {
            app.enable_self_update(std::sync::Arc::new(docker), &config)
                .await
        }
        Err(err) => tracing::warn!(%err, "no Docker connection for the self-update"),
    }
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    tracing::info!(listen = %config.listen, "perry-server started");
    // The private listener serves only the executor connect path (design-v6 section 4.3).
    let executor_listen = config
        .executor
        .effective_listen(
            std::env::var(perry_server::config::EXECUTOR_LISTEN_ENV)
                .ok()
                .as_deref(),
        )
        .map_err(anyhow::Error::msg)?;
    let executor_server = match executor_listen {
        Some(addr) => {
            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .with_context(|| format!("cannot listen on {addr} for executors"))?;
            tracing::info!(listen = %addr, "executor listener started");
            let router = perry_server::api::executor_router(app.state.clone())
                .into_make_service_with_connect_info::<std::net::SocketAddr>();
            Some(tokio::spawn(async move {
                if let Err(err) = axum::serve(listener, router).await {
                    tracing::error!(%err, "the executor listener stopped");
                }
            }))
        }
        None => None,
    };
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
    if let Some(task) = executor_server {
        // Its WebSocket connections would keep a graceful stop open.
        task.abort();
    }
    tracing::info!("perry-server stops");
    app.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_starts_without_a_command() {
        let cli = Cli::try_parse_from(["perry-server", "--config", "c.toml"]).unwrap();
        assert!(cli.command.is_none());
    }

    #[test]
    fn cleanup_is_a_dry_run_by_default() {
        let cli =
            Cli::try_parse_from(["perry-server", "--config", "c.toml", "cleanup-orphans"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::CleanupOrphans {
                apply: false,
                allow_empty_database: false
            })
        ));
        let cli = Cli::try_parse_from([
            "perry-server",
            "--config",
            "c.toml",
            "cleanup-orphans",
            "--apply",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::CleanupOrphans {
                apply: true,
                allow_empty_database: false
            })
        ));
    }
}
