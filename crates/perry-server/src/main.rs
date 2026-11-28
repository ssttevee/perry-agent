//! The `perry-server` binary: `perry-server --config <path>`.
//!
//! The orchestrator wires the auth layer (WI-011) and the real runner client (WI-012, WI-013)
//! here. Until then the server uses [`UnavailableRunner`] and has no auth layer, so every
//! path except `/api/v1/version` answers 401.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::Parser;
use perry_server::api::{self, AppState, UnavailableRunner};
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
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

    let state = AppState::new(db, Arc::new(UnavailableRunner::default()), &config.api);
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    tracing::info!(listen = %config.listen, "perry-server started");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .context("server error")?;
    Ok(())
}
