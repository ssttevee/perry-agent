//! Auth settings.

use std::fmt;
use std::path::PathBuf;

use serde::Deserialize;

/// Auth settings (`[auth]` in the server config).
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    /// `oidc` (default) or `dev`.
    #[serde(default)]
    pub mode: AuthMode,
    /// The OIDC issuer URL, for example `https://auth.example.com`. Needed in `oidc` mode.
    #[serde(default)]
    pub issuer: Option<String>,
    /// The issuer value that Perry stores in the user key `(issuer, sub)`. Set it when the
    /// same provider answers with another issuer URL (for example a second host name).
    /// The server still checks the real issuer of each ID token against `issuer`. Then it
    /// uses this value in the user key. The default is the issuer of the ID token.
    #[serde(default)]
    pub identity_issuer: Option<String>,
    /// The OIDC client ID. Needed in `oidc` mode.
    #[serde(default)]
    pub client_id: Option<String>,
    /// The OIDC client secret. Use this or `client_secret_file`.
    #[serde(default)]
    pub client_secret: Option<String>,
    /// A file that holds the OIDC client secret. Use this or `client_secret`.
    #[serde(default)]
    pub client_secret_file: Option<PathBuf>,
    /// A PEM file with extra CA certificates for the OIDC provider. The server trusts these
    /// certificates and the system roots. Only the OIDC client uses the file.
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    /// Scopes to request in addition to `openid`.
    #[serde(default = "default_scopes")]
    pub scopes: Vec<String>,
    /// The OIDC group that gives the instance admin flag (for example `perry-admins`).
    #[serde(default)]
    pub admin_group: Option<String>,
    /// The name of the session cookie.
    #[serde(default = "default_cookie_name")]
    pub cookie_name: String,
    /// Set the `Secure` cookie flag. The default follows the scheme of `base_url`.
    /// `false` is only valid when `base_url` points to a loopback host.
    #[serde(default)]
    pub cookie_secure: Option<bool>,
    /// Other origins that may send cookie-authenticated requests, for example a dev web server.
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    /// How long a started login can finish, in seconds.
    #[serde(default = "default_login_ttl")]
    pub login_ttl_secs: u64,
    /// How long a desktop one-time code is valid, in seconds.
    #[serde(default = "default_code_ttl")]
    pub code_ttl_secs: u64,
    /// The lifetime of a web session, in seconds.
    #[serde(default = "default_session_ttl")]
    pub session_ttl_secs: u64,
    /// The lifetime of a desktop token, in seconds. `0` means the token does not expire.
    #[serde(default = "default_desktop_ttl")]
    pub desktop_token_ttl_secs: u64,
}

fn default_scopes() -> Vec<String> {
    vec!["profile".into(), "email".into(), "groups".into()]
}
fn default_cookie_name() -> String {
    "perry_session".into()
}
fn default_login_ttl() -> u64 {
    300
}
fn default_code_ttl() -> u64 {
    60
}
fn default_session_ttl() -> u64 {
    7 * 24 * 3600
}
fn default_desktop_ttl() -> u64 {
    90 * 24 * 3600
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            mode: AuthMode::default(),
            issuer: None,
            identity_issuer: None,
            client_id: None,
            client_secret: None,
            client_secret_file: None,
            ca_file: None,
            scopes: default_scopes(),
            admin_group: None,
            cookie_name: default_cookie_name(),
            cookie_secure: None,
            allowed_origins: Vec::new(),
            login_ttl_secs: default_login_ttl(),
            code_ttl_secs: default_code_ttl(),
            session_ttl_secs: default_session_ttl(),
            desktop_token_ttl_secs: default_desktop_ttl(),
        }
    }
}

// The client secret must never appear in logs.
impl fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthConfig")
            .field("mode", &self.mode)
            .field("issuer", &self.issuer)
            .field("identity_issuer", &self.identity_issuer)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("client_secret_file", &self.client_secret_file)
            .field("ca_file", &self.ca_file)
            .field("scopes", &self.scopes)
            .field("admin_group", &self.admin_group)
            .field("cookie_name", &self.cookie_name)
            .field("cookie_secure", &self.cookie_secure)
            .field("allowed_origins", &self.allowed_origins)
            .finish_non_exhaustive()
    }
}

/// The auth mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// OIDC sign-in (design section 6.1).
    #[default]
    Oidc,
    /// The dev header `X-Perry-Dev-User` selects the user (design section 6.3).
    Dev,
}
