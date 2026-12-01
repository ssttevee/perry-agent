//! The auth service: shared state of the auth module.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, Method, header};
use chrono::Utc;
use subtle::ConstantTimeEq;
use url::Url;

use super::config::{AuthConfig, AuthMode};
use super::error::AuthError;
use super::oidc::OidcClient;
use super::state::{DesktopCode, MAX_ENTRIES, PendingLogin, Store};
use super::token::{generate_token, hash_secret, random_secret};
use crate::db::{ApiToken, Db, NewApiToken, OidcLogin, TokenKind, User, format_time};
use crate::identity::{AuthMethod, AuthenticatedUser};

/// The issuer value of users that the dev header creates.
pub const DEV_ISSUER: &str = "perry:dev";
/// `last_used_at` of a token changes at most this often.
const TOUCH_INTERVAL_SECS: i64 = 300;
/// The path of the OIDC callback.
pub(crate) const CALLBACK_PATH: &str = "/api/v1/auth/callback";

/// The auth service. Cloning is cheap. All clones share the same state.
#[derive(Clone)]
pub struct AuthService(Arc<Inner>);

struct Inner {
    cfg: AuthConfig,
    db: Db,
    base_origin: String,
    client_origins: Vec<String>,
    cookie_secure: bool,
    oidc: Option<OidcClient>,
    pending: Store<PendingLogin>,
    codes: Store<DesktopCode>,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService")
            .field("mode", &self.0.cfg.mode)
            .finish_non_exhaustive()
    }
}

impl AuthService {
    /// Check the config and build the service. In `oidc` mode it reads the provider metadata
    /// from the issuer URL, so it needs network access to the provider.
    pub async fn new(cfg: AuthConfig, base_url: &str, db: Db) -> Result<Self, AuthError> {
        Self::new_with_client_origins(cfg, base_url, db, Vec::new()).await
    }

    /// Like [`AuthService::new`], with the origins of the trusted hosted clients
    /// (`[web] trusted_client_origins`). Each one must be a canonical origin.
    pub async fn new_with_client_origins(
        cfg: AuthConfig,
        base_url: &str,
        db: Db,
        client_origins: Vec<String>,
    ) -> Result<Self, AuthError> {
        for origin in &client_origins {
            let ok = Url::parse(origin).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.origin().ascii_serialization() == *origin
            });
            if !ok {
                return Err(AuthError::Config(format!(
                    "web.trusted_client_origins: `{origin}` is not an origin (scheme://host[:port])"
                )));
            }
        }
        let base = Url::parse(base_url).map_err(|e| AuthError::Config(format!("base_url: {e}")))?;
        if !matches!(base.scheme(), "http" | "https") || base.host().is_none() {
            return Err(AuthError::Config(
                "base_url must be an http or https URL".into(),
            ));
        }
        let base_origin = base.origin().ascii_serialization();
        let loopback = match base.host() {
            Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        let cookie_secure = cfg.cookie_secure.unwrap_or(base.scheme() == "https");
        if !cookie_secure && !loopback {
            return Err(AuthError::Config(
                "cookie_secure = false is only allowed when base_url is a loopback host".into(),
            ));
        }
        if cfg.cookie_name.is_empty()
            || !cfg
                .cookie_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(AuthError::Config("cookie_name is not valid".into()));
        }
        for origin in &cfg.allowed_origins {
            let ok = Url::parse(origin).is_ok_and(|u| u.origin().ascii_serialization() == *origin);
            if !ok {
                return Err(AuthError::Config(format!(
                    "allowed_origins: `{origin}` is not an origin (scheme://host[:port])"
                )));
            }
        }

        let oidc = match cfg.mode {
            AuthMode::Dev => None,
            AuthMode::Oidc => {
                if cfg.issuer.is_none() || cfg.client_id.is_none() {
                    return Err(AuthError::Config(
                        "auth.issuer and auth.client_id are required in oidc mode".into(),
                    ));
                }
                let secret = match (&cfg.client_secret, &cfg.client_secret_file) {
                    (Some(_), Some(_)) => {
                        return Err(AuthError::Config(
                            "set only one of client_secret and client_secret_file".into(),
                        ));
                    }
                    (Some(s), None) => s.clone(),
                    (None, Some(path)) => std::fs::read_to_string(path)
                        .map_err(|e| {
                            AuthError::Config(format!("client_secret_file {}: {e}", path.display()))
                        })?
                        .trim()
                        .to_owned(),
                    (None, None) => {
                        return Err(AuthError::Config(
                            "auth.client_secret or auth.client_secret_file is required".into(),
                        ));
                    }
                };
                let redirect_url = format!("{}{CALLBACK_PATH}", base_url.trim_end_matches('/'));
                Some(OidcClient::discover(&cfg, &redirect_url, secret).await?)
            }
        };
        Ok(Self(Arc::new(Inner {
            cfg,
            db,
            base_origin,
            client_origins,
            cookie_secure,
            oidc,
            pending: Store::new(MAX_ENTRIES),
            codes: Store::new(MAX_ENTRIES),
        })))
    }

    pub(super) fn db(&self) -> &Db {
        &self.0.db
    }
    pub(super) fn is_dev(&self) -> bool {
        self.0.cfg.mode == AuthMode::Dev
    }
    pub(super) fn cookie_name(&self) -> &str {
        &self.0.cfg.cookie_name
    }
    pub(super) fn cookie_secure(&self) -> bool {
        self.0.cookie_secure
    }
    #[cfg(test)]
    pub(super) fn pending_len(&self) -> usize {
        self.0.pending.len()
    }
    /// True when the web login route works (the `oidc` mode).
    pub(super) fn login_enabled(&self) -> bool {
        self.0.oidc.is_some()
    }
    pub(super) fn oidc(&self) -> Result<&OidcClient, AuthError> {
        self.0
            .oidc
            .as_ref()
            .ok_or(AuthError::NotFound("OIDC sign-in is not enabled"))
    }
    pub(super) fn pending(&self) -> &Store<PendingLogin> {
        &self.0.pending
    }
    pub(super) fn codes(&self) -> &Store<DesktopCode> {
        &self.0.codes
    }
    pub(super) fn login_ttl(&self) -> Duration {
        Duration::from_secs(self.0.cfg.login_ttl_secs)
    }
    pub(super) fn code_ttl(&self) -> Duration {
        Duration::from_secs(self.0.cfg.code_ttl_secs)
    }
    pub(super) fn session_ttl_secs(&self) -> u64 {
        self.0.cfg.session_ttl_secs
    }

    /// Create a token for a user and store its hash. It returns the raw token and the row.
    /// The raw token is not stored. `ttl_secs == 0` means no expiry.
    pub async fn issue_token(
        &self,
        user_id: &str,
        kind: TokenKind,
        name: Option<String>,
        ttl_secs: u64,
    ) -> Result<(String, ApiToken), AuthError> {
        let raw = generate_token();
        let expires_at = (ttl_secs > 0).then(|| {
            let secs = i64::try_from(ttl_secs)
                .unwrap_or(i64::MAX / 1000)
                .min(i64::MAX / 1000);
            format_time(Utc::now() + chrono::Duration::seconds(secs))
        });
        let row = self
            .db()
            .create_api_token(NewApiToken {
                user_id: user_id.to_owned(),
                kind,
                token_hash: hash_secret(&raw),
                name,
                expires_at,
            })
            .await?;
        Ok((raw, row))
    }

    /// Issue the lifetime that the config sets for a kind of token.
    pub(super) fn ttl_for(&self, kind: TokenKind) -> u64 {
        match kind {
            TokenKind::WebSession => self.0.cfg.session_ttl_secs,
            TokenKind::Desktop | TokenKind::Cli => self.0.cfg.desktop_token_ttl_secs,
        }
    }

    /// Find the user of a raw token. The token must have one of `kinds` and must not be expired.
    /// Every failure gives the same error, so a client cannot tell why a token failed.
    pub(super) async fn validate_token(
        &self,
        raw: &str,
        kinds: &[TokenKind],
    ) -> Result<(User, ApiToken), AuthError> {
        const FAIL: AuthError = AuthError::Unauthorized("the credential is not valid");
        let row = self
            .db()
            .get_api_token_by_hash(&hash_secret(raw))
            .await?
            .ok_or(FAIL)?;
        if !kinds.contains(&row.kind) {
            return Err(FAIL);
        }
        let now = Utc::now();
        if let Some(expires) = &row.expires_at {
            let expires = chrono::DateTime::parse_from_rfc3339(expires)
                .map_err(|e| AuthError::Internal(format!("bad expires_at: {e}")))?;
            if expires <= now {
                return Err(FAIL);
            }
        }
        let user = self.db().get_user(&row.user_id).await?.ok_or(FAIL)?;
        let stale = match &row.last_used_at {
            None => true,
            Some(t) => chrono::DateTime::parse_from_rfc3339(t)
                .map(|t| (now - t.with_timezone(&Utc)).num_seconds() >= TOUCH_INTERVAL_SECS)
                .unwrap_or(true),
        };
        if stale {
            if let Err(e) = self.db().touch_api_token(&row.id).await {
                tracing::warn!(error = %e, "could not update last_used_at");
            }
            if let Err(e) = self.db().touch_user(&user.id).await {
                tracing::warn!(error = %e, "could not update last_seen_at");
            }
        }
        Ok((user, row))
    }

    /// Delete a token. It is the revoke and logout operation.
    pub async fn revoke_token(&self, token_id: &str) -> Result<(), AuthError> {
        match self.db().delete_api_token(token_id).await {
            Ok(()) | Err(crate::db::DbError::NotFound) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Create or update a user from a verified OIDC login.
    pub(super) async fn upsert_user(&self, login: OidcLogin) -> Result<User, AuthError> {
        Ok(self.db().upsert_user_from_oidc(login).await?)
    }

    /// Get or create the user of the dev header (design section 6.3).
    pub(super) async fn dev_user(&self, name: &str) -> Result<AuthenticatedUser, AuthError> {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'));
        if !valid {
            return Err(AuthError::Unauthorized("the dev user name is not valid"));
        }
        let existing = self.db().get_user_by_oidc(DEV_ISSUER, name).await?;
        let user = match existing {
            Some(u) => u,
            None => {
                self.db()
                    .upsert_user_from_oidc(OidcLogin {
                        issuer: DEV_ISSUER.to_owned(),
                        sub: name.to_owned(),
                        email: None,
                        display_name: Some(name.to_owned()),
                        is_admin: false,
                    })
                    .await?
            }
        };
        Ok(AuthenticatedUser {
            user_id: user.id,
            is_admin: user.is_admin,
            method: AuthMethod::Dev,
        })
    }

    /// The origin check for cookie-authenticated requests (CSRF defence).
    ///
    /// An `Origin` header must be the origin of `base_url` or one of `allowed_origins`.
    /// An unsafe method (not GET, HEAD or OPTIONS) also needs `Origin` or, as a fall back,
    /// a `Referer` from an allowed origin.
    pub(super) fn check_origin(
        &self,
        method: &Method,
        headers: &HeaderMap,
    ) -> Result<(), AuthError> {
        const FAIL: AuthError = AuthError::Forbidden("the request origin is not allowed");
        let allowed = |origin: &str| {
            origin == self.0.base_origin || self.0.cfg.allowed_origins.iter().any(|o| o == origin)
        };
        let safe = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
        if let Some(origin) = headers.get(header::ORIGIN) {
            let origin = origin.to_str().map_err(|_| FAIL)?;
            return if allowed(origin) { Ok(()) } else { Err(FAIL) };
        }
        if safe {
            return Ok(());
        }
        let referer = headers
            .get(header::REFERER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| Url::parse(v).ok())
            .ok_or(FAIL)?;
        if allowed(&referer.origin().ascii_serialization()) {
            Ok(())
        } else {
            Err(FAIL)
        }
    }

    /// True when `origin` is the origin of `base_url` or a trusted hosted client origin.
    /// The API answers these origins with CORS headers, and hosted sign-in accepts them.
    pub fn is_trusted_client_origin(&self, origin: &str) -> bool {
        origin == self.0.base_origin || self.0.client_origins.iter().any(|o| o == origin)
    }

    /// True when a WebSocket upgrade may come from `origin`: a trusted client origin or one
    /// of `auth.allowed_origins`.
    pub fn is_upgrade_origin_allowed(&self, origin: &str) -> bool {
        self.is_trusted_client_origin(origin)
            || self.0.cfg.allowed_origins.iter().any(|o| o == origin)
    }

    /// Compare two secrets in constant time.
    pub(super) fn secrets_equal(a: &str, b: &str) -> bool {
        a.as_bytes().ct_eq(b.as_bytes()).into()
    }

    pub(super) fn new_secret() -> String {
        random_secret()
    }
}
