//! The web storage of the server list, the tokens and the pending sign-in: `localStorage`.
//!
//! The server list and the tokens are of the origin of the page. The hosted client keeps the
//! tokens here (design-v7 section 7: hardening is not part of this release).

use perry_client_core::{Error, KeyValue, Result};

/// The key of the sign-in that waits for its callback.
const PENDING_KEY: &str = "perry.pending-signin";

pub struct LocalStorage;

/// The storage, or `None` if the browser does not give it. Reading the property can throw.
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

impl KeyValue for LocalStorage {
    fn get(&self, key: &str) -> Option<String> {
        storage()?.get_item(key).ok().flatten()
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        storage()
            .ok_or_else(|| Error::Cache("The browser blocks local storage.".to_owned()))?
            .set_item(key, value)
            .map_err(|e| Error::Cache(format!("Cannot write local storage: {e:?}")))
    }

    fn remove(&self, key: &str) -> Result<()> {
        // Without storage nothing is kept, so there is nothing to remove. A refused removal
        // is an error: a token that stays would sign the user in again after a reload.
        match storage() {
            Some(storage) => storage
                .remove_item(key)
                .map_err(|e| Error::Cache(format!("Cannot delete from local storage: {e:?}"))),
            None => Ok(()),
        }
    }
}

/// Keep the pending sign-in. It lives while the page is away at the server.
pub(crate) fn save_pending(pending: &perry_client_core::pkce::PendingSignIn) -> Result<()> {
    let text = serde_json::to_string(pending).map_err(|e| Error::SignIn(e.to_string()))?;
    LocalStorage
        .set(PENDING_KEY, &text)
        .map_err(|e| Error::SignIn(format!("cannot keep the sign-in: {e}")))
}

/// Read and delete the pending sign-in. A sign-in finishes once.
pub(crate) fn take_pending() -> Option<perry_client_core::pkce::PendingSignIn> {
    let text = LocalStorage.get(PENDING_KEY)?;
    let _ = LocalStorage.remove(PENDING_KEY);
    serde_json::from_str(&text).ok()
}
