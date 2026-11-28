//! Authentication (WI-011): OIDC, Perry tokens and the auth middleware.

use serde::Deserialize;

/// Auth settings.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuthConfig {
    /// `oidc` (default) or `dev`.
    #[serde(default)]
    pub mode: AuthMode,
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
