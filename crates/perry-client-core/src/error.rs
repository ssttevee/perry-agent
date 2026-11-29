//! Error type of the crate.

use crate::ids::ServerId;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors of the client core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request did not reach the server, or the response was cut off.
    #[error("network error: {0}")]
    Network(String),
    /// The server answered with an error status.
    #[error("server error {status} ({code}): {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },
    /// The server needs a (new) sign-in.
    #[error("not signed in, or the token was rejected")]
    Unauthorized,
    #[error("WebSocket error: {0}")]
    WebSocket(String),
    /// A message or a body did not match the protocol.
    #[error("decode error: {0}")]
    Decode(String),
    #[error("cache error: {0}")]
    Cache(String),
    #[error("credential store error: {0}")]
    Credentials(String),
    #[error("unknown server {0}")]
    UnknownServer(ServerId),
    #[error("server and client use different protocol versions (server {server}, client {client})")]
    ProtocolMismatch { server: u32, client: u32 },
    #[error("sign-in failed: {0}")]
    SignIn(String),
}

impl Error {
    /// `true` if a new sign-in can fix the error.
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Error::Unauthorized)
    }

    /// `true` if a conditional write (`If-Match`) found another revision (HTTP 412). The data
    /// was changed by someone else.
    pub fn is_precondition_failed(&self) -> bool {
        matches!(self, Error::Api { status: 412, .. })
    }
}
