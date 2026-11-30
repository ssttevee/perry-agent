//! The `perry-executor` program: `enroll`, `run` and `prune`.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use perry_executor::config::{self, Config};
use perry_executor::enroll::{EnrollOptions, enroll};
use perry_executor::exec::ShellSpec;
use perry_executor::prune::{RunLock, prune};
use perry_executor::pty_check;
use perry_executor::runtime::Runtime;
use perry_executor::tls::TlsOptions;

#[derive(Parser)]
#[command(
    name = "perry-executor",
    version,
    about = "Runs commands for Perry sessions."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args, Clone)]
struct TlsArgs {
    /// A PEM file with extra CA certificates to trust (for a server with a private CA).
    #[arg(long, env = "PERRY_EXECUTOR_CA_CERT", value_name = "FILE")]
    ca_cert: Option<PathBuf>,
    /// Do not check the server certificate. Only for tests.
    #[arg(long, hide = true)]
    insecure: bool,
}

impl From<TlsArgs> for TlsOptions {
    fn from(a: TlsArgs) -> Self {
        Self {
            ca_cert: a.ca_cert,
            insecure: a.insecure,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Make a key pair and register it with the server.
    Enroll {
        /// The server URL, for example https://perry.example.
        url: String,
        /// The one-time enrollment token of the server.
        #[arg(long, env = "PERRY_EXECUTOR_TOKEN", hide_env_values = true)]
        token: String,
        /// The name of the runner. It replaces the name of the enrollment.
        #[arg(long, env = "PERRY_EXECUTOR_NAME")]
        name: Option<String>,
        /// The root directory of the checkouts. The default is the config directory.
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// The shell for commands on Windows, for example `pwsh -NoProfile -Command`.
        #[arg(long)]
        shell: Option<String>,
        #[command(flatten)]
        tls: TlsArgs,
    },
    /// Connect to the server and run commands.
    Run {
        #[command(flatten)]
        tls: TlsArgs,
    },
    /// Start the terminal shell here and show its output. For a problem with terminals.
    #[command(hide = true)]
    PtyCheck {
        /// How many seconds the check runs.
        #[arg(long, default_value_t = 5)]
        seconds: u64,
    },
    /// Remove old checkouts. Stop `run` first.
    Prune {
        /// Remove the checkouts that nobody used for this many days.
        #[arg(long, default_value_t = 14)]
        older_than_days: u64,
        /// Remove all checkouts.
        #[arg(long)]
        all: bool,
        /// Show what would go, and remove nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    if let Command::PtyCheck { seconds } = cli.command {
        // No config and no server: use the shell of the config if there is one.
        let dir = config::config_dir().ok();
        let configured = dir
            .and_then(|d| Config::load(&d).ok())
            .and_then(|c| c.shell);
        let shell = ShellSpec::from_config(configured.as_deref());
        let cwd = std::env::current_dir()?;
        pty_check::run(&shell, &cwd, seconds)?;
        return Ok(());
    }
    let dir = config::config_dir()?;
    match cli.command {
        Command::PtyCheck { .. } => unreachable!("handled above"),
        Command::Enroll {
            url,
            token,
            name,
            root,
            shell,
            tls,
        } => {
            let cfg = enroll(
                &dir,
                &EnrollOptions {
                    url,
                    token,
                    name,
                    root,
                    tls: tls.into(),
                    shell,
                },
            )
            .await?;
            println!("Enrolled as {} ({}).", cfg.name, cfg.executor_id);
            println!("Config: {}", config::config_path(&dir).display());
            println!("Run `perry-executor run` to connect.");
        }
        Command::Run { tls } => {
            let cfg = Config::load(&dir)?;
            let key = config::load_key(&dir)?;
            let mut tls: TlsOptions = tls.into();
            if tls.ca_cert.is_none() {
                tls.ca_cert = cfg.ca_cert.clone();
            }
            let _lock = RunLock::acquire(&cfg.root)?;
            tracing::info!(
                "perry-executor {} runs as {} with root {}",
                perry_executor::VERSION,
                cfg.name,
                cfg.root.display()
            );
            let rt = Runtime::new(cfg, key, tls);
            tokio::select! {
                () = rt.run_forever() => {}
                () = shutdown_signal() => tracing::info!("stopping"),
            }
        }
        Command::Prune {
            older_than_days,
            all,
            dry_run,
        } => {
            let cfg = Config::load(&dir)?;
            let list = prune(
                &cfg.root,
                Duration::from_secs(older_than_days * 24 * 3600),
                all,
                dry_run,
            )
            .context("prune failed")?;
            for item in &list {
                let verb = if item.removed {
                    "removed"
                } else {
                    "would remove"
                };
                println!("{verb} {}", item.path.display());
            }
            println!("{} checkout(s).", list.len());
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
