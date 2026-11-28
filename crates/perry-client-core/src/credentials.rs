//! Storage of bearer tokens.
//!
//! The desktop build uses the OS keychain ([`KeyringCredentials`]). Tests use
//! [`MemoryCredentials`]. The web build does not need tokens: the browser sends the cookie.

#[cfg(feature = "native")]
use crate::error::Error;
use crate::error::Result;
use crate::ids::ServerId;
use std::collections::HashMap;
use std::sync::Mutex;

/// A place to keep one token for each server.
pub trait CredentialStore: Send + Sync {
    fn get(&self, server: ServerId) -> Result<Option<String>>;
    fn set(&self, server: ServerId, token: &str) -> Result<()>;
    fn delete(&self, server: ServerId) -> Result<()>;
}

/// Tokens in memory. They are lost when the process ends.
#[derive(Debug, Default)]
pub struct MemoryCredentials {
    tokens: Mutex<HashMap<ServerId, String>>,
}

impl MemoryCredentials {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for MemoryCredentials {
    fn get(&self, server: ServerId) -> Result<Option<String>> {
        Ok(self.tokens.lock().unwrap().get(&server).cloned())
    }

    fn set(&self, server: ServerId, token: &str) -> Result<()> {
        self.tokens.lock().unwrap().insert(server, token.to_owned());
        Ok(())
    }

    fn delete(&self, server: ServerId) -> Result<()> {
        self.tokens.lock().unwrap().remove(&server);
        Ok(())
    }
}

/// Tokens in the OS keychain.
#[cfg(feature = "native")]
#[derive(Debug, Clone)]
pub struct KeyringCredentials {
    service: String,
}

#[cfg(feature = "native")]
impl KeyringCredentials {
    /// Use `service` as the keychain service name, for example `perry`.
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, server: ServerId) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, &format!("server-{server}"))
            .map_err(|e| Error::Credentials(e.to_string()))
    }
}

#[cfg(feature = "native")]
impl CredentialStore for KeyringCredentials {
    fn get(&self, server: ServerId) -> Result<Option<String>> {
        match self.entry(server)?.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Credentials(e.to_string())),
        }
    }

    fn set(&self, server: ServerId, token: &str) -> Result<()> {
        self.entry(server)?
            .set_password(token)
            .map_err(|e| Error::Credentials(e.to_string()))
    }

    fn delete(&self, server: ServerId) -> Result<()> {
        match self.entry(server)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Credentials(e.to_string())),
        }
    }
}
