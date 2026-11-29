//! The secure random source of libghostty-vt.
//!
//! The library draws random bytes from the platform. The `wasm32-unknown-unknown` target has no
//! such source, so the web build installs one that uses the Web Crypto API
//! (`crypto.getRandomValues`). The source is process-global and must exist before the first
//! terminal. [`TerminalModel::new`](crate::TerminalModel::new) calls [`ensure`].

use crate::error::Result;

/// Install the secure random source of the platform, once. On native targets the library has its
/// own source, so this does nothing.
pub fn ensure() -> Result<()> {
    imp::ensure()
}

#[cfg(not(target_family = "wasm"))]
mod imp {
    pub(super) fn ensure() -> crate::error::Result<()> {
        Ok(())
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    use crate::error::{Error, Result};
    use libghostty_vt::sys::{self, SecureRandomSource};
    use std::sync::OnceLock;

    /// `crypto.getRandomValues` allows at most 65536 bytes for each call.
    const MAX_CALL: usize = 65_536;

    struct WebCrypto;

    impl SecureRandomSource for WebCrypto {
        fn fill(&self, buf: &mut [u8]) -> bool {
            let Some(crypto) = web_sys::window().and_then(|w| w.crypto().ok()) else {
                return false;
            };
            buf.chunks_mut(MAX_CALL)
                .all(|chunk| crypto.get_random_values_with_u8_array(chunk).is_ok())
        }
    }

    static WEB_CRYPTO: WebCrypto = WebCrypto;
    static RESULT: OnceLock<std::result::Result<(), String>> = OnceLock::new();

    pub(super) fn ensure() -> Result<()> {
        RESULT
            .get_or_init(|| {
                sys::SECURE_RANDOM_SOURCE
                    .install(&WEB_CRYPTO)
                    .map_err(|e| e.to_string())
            })
            .clone()
            .map_err(Error::Random)
    }
}
