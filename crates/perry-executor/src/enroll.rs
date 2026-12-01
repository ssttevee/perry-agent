//! `perry-executor enroll`: make a key pair and register the public key with the server.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use perry_protocol::rest::{EnrollExecutorRequest, EnrollExecutorResponse};

use crate::caps;
use crate::config::{self, Config};
use crate::error::{Error, Result, format_error_chain};
use crate::exec::ShellSpec;
use crate::tls::{TlsOptions, read_pem_certs};
use crate::urls;

#[derive(Debug, Clone)]
pub struct EnrollOptions {
    pub url: String,
    pub token: String,
    pub name: Option<String>,
    /// The root directory. The default is the config directory.
    pub root: Option<PathBuf>,
    pub tls: TlsOptions,
    /// The shell for Windows commands (config only).
    pub shell: Option<String>,
}

/// Enroll. It writes `key` and `config.toml` in `dir`. It fails when the machine is enrolled
/// already (`key` exists). The key file is removed again when the server refuses.
pub async fn enroll(dir: &Path, opts: &EnrollOptions) -> Result<Config> {
    if config::key_path(dir).exists() {
        return Err(Error::Enroll(format!(
            "already enrolled ({} exists). Remove the config directory to enroll again.",
            config::key_path(dir).display()
        )));
    }
    let endpoint = urls::enroll_url(&opts.url)?;
    let client = http_client(&opts.tls)?;
    let key = config::generate_key(dir)?;
    match request(&client, &endpoint, &key, opts).await {
        Ok(response) => {
            let root = match &opts.root {
                Some(root) => std::path::absolute(root)?,
                None => std::path::absolute(dir)?,
            };
            let cfg = Config {
                server_url: opts.url.clone(),
                executor_id: response.executor_id,
                name: response.name,
                root,
                ca_cert: opts
                    .tls
                    .ca_cert
                    .as_deref()
                    .map(std::path::absolute)
                    .transpose()?,
                shell: opts.shell.clone(),
                env: Default::default(),
            };
            cfg.save(dir)?;
            Ok(cfg)
        }
        Err(e) => {
            let _ = std::fs::remove_file(config::key_path(dir));
            Err(e)
        }
    }
}

async fn request(
    client: &reqwest::Client,
    endpoint: &str,
    key: &ed25519_dalek::SigningKey,
    opts: &EnrollOptions,
) -> Result<EnrollExecutorResponse> {
    let shell = ShellSpec::from_config(opts.shell.as_deref());
    let body = EnrollExecutorRequest {
        token: opts.token.clone(),
        public_key: STANDARD.encode(key.verifying_key().to_bytes()),
        name: opts.name.clone(),
        capabilities: caps::detect(&shell).await,
    };
    let response = client
        .post(endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            Error::Enroll(format!(
                "cannot reach the server: {}",
                format_error_chain(&e)
            ))
        })?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(Error::Enroll(format!(
            "the server answered {status}: {text}"
        )));
    }
    response.json().await.map_err(|e| {
        Error::Enroll(format!(
            "bad answer of the server: {}",
            format_error_chain(&e)
        ))
    })
}

/// The HTTP client for the enroll call.
pub fn http_client(tls: &TlsOptions) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .use_rustls_tls()
        .timeout(Duration::from_secs(30))
        .user_agent(format!("perry-executor/{}", crate::VERSION));
    if tls.insecure {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if let Some(path) = &tls.ca_cert {
        for cert in read_pem_certs(path)? {
            let cert = reqwest::Certificate::from_der(cert.as_ref())
                .map_err(|e| Error::Config(format!("bad CA certificate: {e}")))?;
            builder = builder.add_root_certificate(cert);
        }
    }
    builder
        .build()
        .map_err(|e| Error::Config(format!("http client: {e}")))
}
