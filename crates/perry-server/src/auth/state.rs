//! In-memory stores with a time to live for pending logins and desktop one-time codes.
//!
//! The state lives in memory because the database schema has no table for it. A server restart
//! drops the entries, so the user must start the sign-in again. Entries are removed when read,
//! which makes each one single use. One server instance must handle a whole sign-in.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use openidconnect::{Nonce, PkceCodeVerifier};
use url::Url;

use super::error::AuthError;

/// The most entries a store can hold. It limits memory use if someone floods the login route.
pub(crate) const MAX_ENTRIES: usize = 10_000;

/// A store of single-use entries.
pub(crate) struct Store<T> {
    map: Mutex<HashMap<Vec<u8>, (T, Instant)>>,
    max: usize,
}

impl<T> Store<T> {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            max,
        }
    }

    /// Add an entry. It removes expired entries first. It fails when the store is full.
    pub(crate) fn insert(&self, key: Vec<u8>, value: T, ttl: Duration) -> Result<(), AuthError> {
        let now = Instant::now();
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= self.max {
            map.retain(|_, (_, expires)| *expires > now);
            if map.len() >= self.max {
                return Err(AuthError::TooManyPending);
            }
        }
        map.insert(key, (value, now + ttl));
        Ok(())
    }

    /// Remove and return an entry. It returns `None` for a missing or expired entry.
    pub(crate) fn take(&self, key: &[u8]) -> Option<T> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (value, expires) = map.remove(key)?;
        (expires > Instant::now()).then_some(value)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// Where to send the user after a successful OIDC callback.
pub(crate) enum Target {
    /// A web login. `return_to` is a validated path on this server.
    Web { return_to: String },
    /// A desktop login. `redirect` is a validated loopback URL.
    ///
    /// `code_challenge` is set for a hosted client (PKCE, S256). The token exchange needs the
    /// matching verifier then.
    Desktop {
        redirect: Url,
        client_state: String,
        code_challenge: Option<String>,
    },
}

/// The data of a started login. The key in the store is the OIDC `state` value.
pub(crate) struct PendingLogin {
    pub verifier: PkceCodeVerifier,
    pub nonce: Nonce,
    /// A random value that is also in a cookie of the browser that started the login.
    pub binder: String,
    pub target: Target,
}

/// The data of a one-time desktop code.
pub(crate) struct DesktopCode {
    pub user_id: String,
    /// The PKCE challenge of a hosted client sign-in.
    pub code_challenge: Option<String>,
}
