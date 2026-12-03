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
use perry_server::db::Db;

/// The config file of the container image. The server reads it when it exists and `--config`
/// is not given.
const DEFAULT_CONFIG_FILE: &str = "/etc/perry/perry-server.toml";

/// Perry server.
///
/// The config file is optional. Without it, the server reads its settings from the
/// environment variables `PERRY_*` (see docs/install-manual.md). A variable replaces the value
/// of the file.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// Path of the TOML config file. It must exist. Without this option the server reads
    /// /etc/perry/perry-server.toml if that file exists.
    #[arg(long, env = "PERRY_CONFIG")]
    config: Option<PathBuf>,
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
    /// Update the server container (the helper of the self-update, WI-125). The server starts
    /// it in a helper container. It does not read the config.
    UpdateContainer {
        /// The directory of the update files.
        #[arg(long)]
        dir: PathBuf,
        /// The update id.
        #[arg(long)]
        id: String,
        /// Continue an update that stopped in the middle.
        #[arg(long)]
        resume: bool,
    },
}

/// Read the config file (if there is one) and the environment.
fn load_config(cli: &Cli) -> anyhow::Result<ServerConfig> {
    let text = match &cli.config {
        Some(path) => Some(
            std::fs::read_to_string(path)
                .with_context(|| format!("cannot read {}", path.display()))?,
        ),
        None => match std::fs::read_to_string(DEFAULT_CONFIG_FILE) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!("no config file, the settings come from the environment");
                None
            }
            Err(e) => return Err(e).context(format!("cannot read {DEFAULT_CONFIG_FILE}")),
        },
    };
    let mut config =
        perry_server::config::load_config(text.as_deref(), &|name| std::env::var(name).ok())?;
    if let Some(text) = &text
        && perry_server::docker::uses_legacy_image_key(text)
        && std::env::var(perry_server::config::WORKSPACE_IMAGE_ENV)
            .ok()
            .is_none_or(|v| v.trim().is_empty())
        && std::env::var(perry_server::config::RUNNER_IMAGE_ENV)
            .ok()
            .is_none_or(|v| v.trim().is_empty())
    {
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
    Ok(config)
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
    // The key file must exist already: this command never makes a key.
    let key_path = config.secrets_key_file.clone().unwrap_or_else(|| {
        config
            .data_dir
            .join(perry_server::secrets_key::AUTO_KEY_FILE)
    });
    let key = perry_server::secrets_key::read_key(&key_path)?;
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
    // The helper of the self-update has no server config and needs none.
    if let Some(Command::UpdateContainer { dir, id, resume }) = &cli.command {
        let code = perry_server::update::container::run_helper(dir, id, *resume).await?;
        std::process::exit(code);
    }
    let config = load_config(&cli)?;

    if let Some(Command::CleanupOrphans {
        apply,
        allow_empty_database,
    }) = cli.command
    {
        return cleanup_orphans(&config, apply, allow_empty_database).await;
    }

    std::fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("cannot create {}", config.data_dir.display()))?;
    let key = perry_server::secrets_key::load_or_create(
        config.secrets_key_file.as_deref(),
        &config.data_dir,
    )
    .await?;
    let db = Db::open(config.data_dir.join("perry.db"), key)
        .await
        .context("cannot open the database")?;
    db.migrate().await.context("cannot migrate the database")?;

    let deps = AppDeps::docker(&config, db.clone()).context("cannot set up Docker")?;
    // In a container, the server joins the workspace network by itself (WI-124). This comes
    // before the app starts, because the start reaches the workspace containers by name.
    let docker = match perry_server::docker::BollardDocker::connect_local() {
        Ok(docker) => Some(std::sync::Arc::new(docker)),
        Err(err) => {
            tracing::warn!(%err, "no Docker connection for the network and the self-update");
            None
        }
    };
    let own = match &docker {
        Some(docker) => {
            let own = perry_server::docker::own_container::find(docker.as_ref()).await;
            perry_server::docker::own_container::join_network(
                docker.as_ref(),
                own.as_ref(),
                &config.docker.network,
            )
            .await;
            own
        }
        None => None,
    };
    let app = app::build(&config, db, deps)
        .await
        .context("cannot start the app")?;
    if let Some(docker) = docker {
        app.enable_self_update(docker, own, &config).await;
    }
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    if config.api.max_import_bytes != perry_protocol::import::DEFAULT_MAX_BUNDLE_BYTES {
        tracing::info!(
            max_import_bytes = config.api.max_import_bytes,
            "the size limit of an import is not the default"
        );
    }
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

    #[test]
    fn the_helper_command_needs_no_config() {
        let cli = Cli::try_parse_from([
            "perry-server",
            "update-container",
            "--dir",
            "/data/update",
            "--id",
            "u1",
            "--resume",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::UpdateContainer { resume: true, .. })
        ));
    }
}
