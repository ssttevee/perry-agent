//! The `perry-executor` program: `install`, `uninstall`, `doctor`, `enroll`, `run` and `prune`.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use perry_executor::config::{self, Config};
use perry_executor::doctor;
use perry_executor::enroll::{EnrollOptions, enroll};
use perry_executor::exec::ShellSpec;
use perry_executor::install::{self, InstallOptions};
use perry_executor::prune::{RunLock, prune};
use perry_executor::pty_check;
use perry_executor::release;
use perry_executor::runtime::Runtime;
use perry_executor::service::ServiceKind;
use perry_executor::tls::TlsOptions;
use perry_executor::upgrade;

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
    /// Enroll (when a token is given) and install a service that runs the executor at login or boot.
    Install {
        /// The server URL, for example https://perry.example.
        #[arg(long, env = "PERRY_EXECUTOR_URL")]
        url: String,
        /// The one-time enrollment token. Needed for the first install, or to enroll again.
        #[arg(long, env = "PERRY_EXECUTOR_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// The name of the runner. It replaces the name of the enrollment.
        #[arg(long, env = "PERRY_EXECUTOR_NAME")]
        name: Option<String>,
        /// The root directory of the checkouts. The default is the config directory.
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// The shell for commands on Windows, for example `pwsh -NoProfile -Command`.
        #[arg(long)]
        shell: Option<String>,
        /// A URL to download the server CA file from. It saves the file and trusts it.
        #[arg(long, value_name = "URL", conflicts_with = "ca_cert")]
        ca_url: Option<String>,
        /// A PEM file with extra CA certificates to trust.
        #[arg(long, value_name = "FILE")]
        ca_cert: Option<PathBuf>,
        /// The kind of service. The default fits the OS.
        #[arg(long, value_enum)]
        service_kind: Option<ServiceKind>,
        /// The name of the service (the launchd label, the unit or the task name).
        #[arg(long, value_name = "NAME")]
        service_name: Option<String>,
        /// Enroll only. Do not install a service.
        #[arg(long)]
        no_service: bool,
        /// Keep the fixed PATH of the service. By default, install writes the PATH of this
        /// shell into the service (launchd and systemd).
        #[arg(long)]
        no_capture_path: bool,
    },
    /// Remove the service. With --purge, also delete the key, the config and the checkouts.
    Uninstall {
        #[arg(long)]
        purge: bool,
    },
    /// Replace this program with a new one. A running executor swaps when no command runs.
    Upgrade {
        /// A new program to install. It must print `perry-executor <version>` for `--version`.
        #[arg(
            long,
            value_name = "PATH",
            conflicts_with = "release",
            required_unless_present = "release"
        )]
        binary: Option<PathBuf>,
        /// Download this version from the GitHub release (for example `0.0.2`).
        #[arg(
            long,
            value_name = "VERSION",
            conflicts_with = "binary",
            required_unless_present = "binary"
        )]
        release: Option<String>,
        /// The installed program to replace. The default is the program of the running
        /// executor, or this program when no executor runs.
        #[arg(long, value_name = "PATH")]
        target: Option<PathBuf>,
        /// The place of the release files. The default is the GitHub release URL.
        #[arg(long, value_name = "URL", env = release::RELEASE_URL_ENV, hide = true)]
        release_url: Option<String>,
    },
    /// Check git, the shell, the directories, the key, TLS and the connection.
    Doctor {
        /// Also check the tools for the Perry checks: rustup, the toolchains, Zig, Node and
        /// (Windows) Git Bash.
        #[arg(long)]
        dev: bool,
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
        let config = dir.and_then(|d| Config::load(&d).ok());
        let shell = ShellSpec::from_full_config(config.as_ref());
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
        Command::Install {
            url,
            token,
            name,
            root,
            shell,
            ca_url,
            ca_cert,
            service_kind,
            service_name,
            no_service,
            no_capture_path,
        } => {
            install::install(
                &dir,
                &InstallOptions {
                    url,
                    token,
                    name,
                    root,
                    shell,
                    ca_url,
                    ca_cert,
                    kind: service_kind,
                    service_name,
                    no_service,
                    no_capture_path,
                },
                &install::real_system(),
            )
            .await?;
        }
        Command::Uninstall { purge } => {
            install::uninstall(&dir, purge, &install::real_system())?;
        }
        Command::Upgrade {
            binary,
            release: version,
            target,
            release_url,
        } => {
            let cfg = Config::load(&dir)?;
            let source = match (binary, version) {
                (Some(path), _) => upgrade::Source::Binary(path),
                (None, Some(version)) => upgrade::Source::Release {
                    version,
                    base_url: release_url.unwrap_or_else(|| release::DEFAULT_RELEASE_URL.into()),
                    target: release::current_target()?.to_owned(),
                },
                (None, None) => unreachable!("clap needs one of them"),
            };
            match upgrade::upgrade(&cfg.root, target.as_deref(), source).await? {
                upgrade::Outcome::Swapped { version } => {
                    println!("Upgraded to {version}. No executor runs, so start it again.");
                }
                upgrade::Outcome::Requested { version } => {
                    println!(
                        "The new program ({version}) works. The running executor swaps to it \
                         when no command runs, and then it connects again."
                    );
                }
            }
        }
        Command::Doctor { dev } => {
            let mut checks = doctor::run(&dir).await;
            if dev {
                checks.extend(doctor::run_dev(&dir).await);
            }
            for check in &checks {
                println!("{}", check.line());
            }
            if checks.iter().any(|c| !c.is_ok()) {
                std::process::exit(1);
            }
        }
        Command::Run { tls } => {
            let cfg = Config::load(&dir)?;
            let key = config::load_key(&dir)?;
            let mut tls: TlsOptions = tls.into();
            if tls.ca_cert.is_none() {
                tls.ca_cert = cfg.ca_cert.clone();
            }
            // After an upgrade on Windows, the old process can hold the lock for a moment.
            let lock = if std::env::var_os(upgrade::UPGRADE_ENV).is_some() {
                RunLock::acquire_wait(&cfg.root, Duration::from_secs(30))?
            } else {
                RunLock::acquire(&cfg.root)?
            };
            let self_exe = std::env::current_exe().context("cannot find the program path")?;
            upgrade::cleanup_old(&self_exe);
            upgrade::record_exe(&cfg.root, &self_exe)?;
            let root = cfg.root.clone();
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
                request = upgrade::wait_for_request(&root, &self_exe, &rt.gate) => {
                    tracing::info!("upgrading to {}", request.version);
                    let args: Vec<_> = std::env::args_os().skip(1).collect();
                    // It does not return when it works. A failure ends the process, and the
                    // service manager starts it again.
                    let error = match upgrade::apply(&root, &request, args, lock) {
                        Ok(never) => match never {},
                        Err(e) => e,
                    };
                    return Err(error.into());
                }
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
