//! Authentication (WI-011): OIDC, Perry tokens and the auth middleware.
//!
//! - [`AuthService`] holds the state (database, OIDC client, pending logins, one-time codes).
//! - [`router`] serves `/api/v1/auth/{login,callback,token,logout}` and `/api/v1/me`.
//! - [`authenticate`] is the middleware. It sets [`crate::identity::AuthenticatedUser`] and
//!   [`AuthSession`] in the request extensions. Wrap every protected route with it:
//!   `axum::middleware::from_fn_with_state(service.clone(), auth::authenticate)`.
//!
//! See `docs/authelia.md` for the setup of the provider.

mod config;
mod cookie;
mod cors;
mod error;
mod middleware;
mod oidc;
mod redirect;
mod routes;
mod service;
mod state;
mod token;

#[cfg(test)]
mod mock_oidc;
#[cfg(test)]
mod tests;

pub use config::{AuthConfig, AuthMode};
pub use cors::cors;
pub use error::AuthError;
pub use middleware::{AuthSession, DEV_USER_HEADER, WS_PROTOCOL, authenticate};
pub use routes::{protocol_user, router};
pub use service::{AuthService, DEV_ISSUER};
pub use token::TOKEN_PREFIX;
