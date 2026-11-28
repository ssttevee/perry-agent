//! Perry token format and hashing.
//!
//! A token is `pry_` followed by 32 random bytes in unpadded base64url. The database stores
//! only the SHA-256 hash. The raw value exists only in the response that creates it.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};

/// The prefix of every Perry token. It lets secret scanners find leaked tokens.
pub const TOKEN_PREFIX: &str = "pry_";

/// Make a random URL-safe string with 256 bits of entropy.
pub(crate) fn random_secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Make a new raw token.
pub(crate) fn generate_token() -> String {
    format!("{TOKEN_PREFIX}{}", random_secret())
}

/// Hash a raw token or one-time code for storage and lookup.
pub(crate) fn hash_secret(raw: &str) -> Vec<u8> {
    Sha256::digest(raw.as_bytes()).to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique_and_prefixed() {
        let a = generate_token();
        assert!(a.starts_with(TOKEN_PREFIX));
        assert_eq!(a.len(), TOKEN_PREFIX.len() + 43);
        assert_ne!(a, generate_token());
    }

    #[test]
    fn hash_is_stable_and_not_the_input() {
        let h = hash_secret("abc");
        assert_eq!(h.len(), 32);
        assert_eq!(h, hash_secret("abc"));
        assert_ne!(h, hash_secret("abd"));
    }
}
