//! IDs in the client. Every ID is a pair of a server and the protocol ID (design section 13.1).

use perry_protocol::{SessionId, TerminalId};
use serde::{Deserialize, Serialize};
use std::fmt;

/// ID of a server in the local registry. The client makes it. It is not known to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServerId(pub u64);

impl fmt::Display for ServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A protocol ID with the server that owns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Scoped<T> {
    pub server: ServerId,
    pub id: T,
}

impl<T> Scoped<T> {
    pub fn new(server: ServerId, id: T) -> Self {
        Self { server, id }
    }
}

/// Key of a session in the client.
pub type SessionKey = Scoped<SessionId>;

/// Key of a terminal in the client.
pub type TerminalKey = Scoped<TerminalId>;
