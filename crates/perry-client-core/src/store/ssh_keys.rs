//! The SSH key calls of the store (design-v11 section 3, WI-165). The store keeps no key list,
//! no passphrase and no private key. The caller owns the answer.

use perry_protocol::SshKeyInfo;

use super::ClientStore;
use crate::error::Result;
use crate::http::SshKeyLevel;
use crate::ids::ServerId;
use crate::settings::{SyncState, Synced};

impl ClientStore {
    pub async fn ssh_keys(&self, server: ServerId, level: SshKeyLevel) -> Result<Vec<SshKeyInfo>> {
        self.inner.require_api(server)?.ssh_keys(level).await
    }

    /// Make a key. The passphrase (if any) goes to the request and is not kept.
    pub async fn generate_ssh_key(
        &self,
        server: ServerId,
        level: SshKeyLevel,
        name: &str,
        passphrase: Option<&str>,
    ) -> Result<Synced<SshKeyInfo>> {
        let api = self.inner.require_api(server)?;
        api.generate_ssh_key(level, name, passphrase).await
    }

    /// Store a private key. The key goes to the request and is not kept.
    pub async fn import_ssh_key(
        &self,
        server: ServerId,
        level: SshKeyLevel,
        name: &str,
        private_key: &str,
    ) -> Result<Synced<SshKeyInfo>> {
        let api = self.inner.require_api(server)?;
        api.import_ssh_key(level, name, private_key).await
    }

    pub async fn delete_ssh_key(
        &self,
        server: ServerId,
        level: SshKeyLevel,
        name: &str,
    ) -> Result<SyncState> {
        let api = self.inner.require_api(server)?;
        api.delete_ssh_key(level, name).await
    }
}
