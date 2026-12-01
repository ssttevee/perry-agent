//! The executor runtime: connect, keep the connection, connect again with backoff.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::SigningKey;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

use crate::caps;
use crate::checkouts::Checkouts;
use crate::config::Config;
use crate::conn;
use crate::error::{Error, Result, format_error_chain};
use crate::exec::ShellSpec;
use crate::tls::{TlsOptions, client_config};
use crate::upgrade::Gate;
use crate::urls;

const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Runtime {
    pub config: Config,
    pub key: SigningKey,
    pub shell: ShellSpec,
    pub checkouts: Arc<Checkouts>,
    pub tls: TlsOptions,
    /// Counts the running execs. An upgrade closes it. See [`crate::upgrade`].
    pub gate: Arc<Gate>,
}

impl Runtime {
    pub fn new(config: Config, key: SigningKey, tls: TlsOptions) -> Arc<Self> {
        let shell = ShellSpec::from_config(config.shell.as_deref());
        Self::with_shell(config, key, tls, shell)
    }

    /// Like [`Runtime::new`], with the shell given. Tests use it for a fixed shell.
    pub fn with_shell(
        config: Config,
        key: SigningKey,
        tls: TlsOptions,
        shell: ShellSpec,
    ) -> Arc<Self> {
        let checkouts = Arc::new(Checkouts::new(config.checkouts_dir()));
        Arc::new(Self {
            config,
            key,
            shell,
            checkouts,
            tls,
            gate: Gate::new(),
        })
    }

    /// The directory for bundle files in transit.
    pub fn tmp_dir(&self) -> PathBuf {
        self.config.root.join("tmp")
    }

    /// Connect once, do the handshake and serve until the connection ends.
    pub async fn connect_once(self: &Arc<Self>) -> Result<()> {
        let url = urls::connect_url(&self.config.server_url)?;
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|e| Error::Connection(format!("bad URL {url}: {e}")))?;
        request.headers_mut().insert(
            "user-agent",
            format!("perry-executor/{}", crate::VERSION)
                .parse()
                .map_err(|_| Error::Connection("bad user agent".into()))?,
        );
        let connector = Connector::Rustls(client_config(&self.tls)?);
        let (mut ws, _) = tokio::time::timeout(
            CONNECT_TIMEOUT,
            connect_async_tls_with_config(request, None, false, Some(connector)),
        )
        .await
        .map_err(|_| Error::Connection("timeout while connecting".into()))?
        .map_err(|e| {
            Error::Connection(format!(
                "cannot connect to {url}: {}",
                format_error_chain(&e)
            ))
        })?;
        let capabilities = caps::detect(&self.shell).await;
        conn::handshake(self, &mut ws, capabilities).await?;
        conn::serve(Arc::clone(self), ws).await
    }

    /// Stay connected. It returns only when the process stops.
    pub async fn run_forever(self: &Arc<Self>) {
        let mut backoff = BACKOFF_START;
        loop {
            let started = std::time::Instant::now();
            match self.connect_once().await {
                Ok(()) => tracing::warn!("the connection closed"),
                Err(e) => tracing::warn!("{e}"),
            }
            // A connection that lasted a while resets the backoff.
            if started.elapsed() > Duration::from_secs(60) {
                backoff = BACKOFF_START;
            }
            let wait = jitter(backoff);
            tracing::info!("connecting again in {:.1} s", wait.as_secs_f32());
            tokio::time::sleep(wait).await;
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }
}

/// `base` plus up to 25% of random extra time.
fn jitter(base: Duration) -> Duration {
    let mut byte = [0u8; 1];
    let _ = getrandom::fill(&mut byte);
    base + base.mul_f32(f32::from(byte[0]) / 255.0 * 0.25)
}
