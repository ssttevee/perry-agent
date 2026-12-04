//! The SSH key calls of the REST client (design-v11 section 3.1.1, WI-165).
//!
//! The three levels have the same four routes. The server never sends a private key or a
//! passphrase. The request types of the protocol crate hide both in `Debug`. These calls do not
//! log a body, and they keep no copy of a body after the request.

use perry_protocol::rest::{GenerateSshKeyRequest, ImportSshKeyRequest};
use perry_protocol::{SshKeyInfo, WorkspaceId};
use reqwest::Method;

use super::{Api, List};
use crate::error::Result;
use crate::settings::{SyncState, Synced, encode_path};

/// The level of an SSH key list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshKeyLevel {
    /// The keys of the instance (instance admins write).
    Global,
    /// The keys of one workspace (owners write).
    Workspace(WorkspaceId),
    /// The keys of the signed-in user.
    User,
}

impl SshKeyLevel {
    /// The base path, below `/api/v1`.
    pub fn base(self) -> String {
        match self {
            Self::Global => "/config/global/ssh-keys".to_owned(),
            Self::Workspace(ws) => format!("/workspaces/{ws}/ssh-keys"),
            Self::User => "/users/me/ssh-keys".to_owned(),
        }
    }
}

impl Api {
    /// The keys of a level, ordered by name. They have the public part only.
    pub async fn ssh_keys(&self, level: SshKeyLevel) -> Result<Vec<SshKeyInfo>> {
        Ok(self.get::<List<SshKeyInfo>>(&level.base()).await?.items)
    }

    /// Make a key on the server. `passphrase` encrypts the stored key.
    pub async fn generate_ssh_key(
        &self,
        level: SshKeyLevel,
        name: &str,
        passphrase: Option<&str>,
    ) -> Result<Synced<SshKeyInfo>> {
        let body = GenerateSshKeyRequest {
            name: name.to_owned(),
            passphrase: passphrase.map(str::to_owned),
        };
        let rb = self
            .request(Method::POST, &format!("{}/generate", level.base()))
            .json(&body);
        self.send_synced(rb).await
    }

    /// Store a private key in the OpenSSH format. An encrypted key stays encrypted.
    pub async fn import_ssh_key(
        &self,
        level: SshKeyLevel,
        name: &str,
        private_key: &str,
    ) -> Result<Synced<SshKeyInfo>> {
        let body = ImportSshKeyRequest {
            name: name.to_owned(),
            private_key: private_key.to_owned(),
        };
        let rb = self
            .request(Method::POST, &format!("{}/import", level.base()))
            .json(&body);
        self.send_synced(rb).await
    }

    pub async fn delete_ssh_key(&self, level: SshKeyLevel, name: &str) -> Result<SyncState> {
        let rb = self.request(
            Method::DELETE,
            &format!("{}/{}", level.base(), encode_path(name)),
        );
        Ok(self.send_raw(rb).await?.0)
    }
}
