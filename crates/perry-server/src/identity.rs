//! The identity of the user of a request.
//!
//! The auth layer (WI-011, or dev mode) puts an [`AuthenticatedUser`] into the
//! request extensions. The API handlers (WI-010) read it from there. This type
//! is the only contract between the two modules.

/// A user that the auth layer has identified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedUser {
    /// The `users.id` value.
    pub user_id: String,
    /// The `users.is_admin` value at the time of the request.
    pub is_admin: bool,
    /// How the request was authenticated.
    pub method: AuthMethod,
}

/// How a request was authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    /// The dev header `X-Perry-Dev-User` (design section 6.3).
    Dev,
    /// The web session cookie.
    Cookie,
    /// A bearer token (desktop or CLI).
    Bearer,
    /// An action of an agent tool (WI-158). The user is the user of the session, not a
    /// person who sent a request.
    Agent,
}
