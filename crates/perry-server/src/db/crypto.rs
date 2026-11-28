//! Encryption of secret values at rest.
//!
//! Scheme: XChaCha20-Poly1305 with a random 24-byte nonce for each write.
//! Stored format: `version (1 byte) || nonce (24 bytes) || ciphertext+tag`.
//! The associated data binds the ciphertext to the secret ID, scope, owner and name.
//! A copied or renamed row fails to decrypt.

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use super::enums::SecretScope;
use super::error::{DbError, Result};

const VERSION: u8 = 1;
const NONCE_LEN: usize = 24;

/// The 32-byte key for secrets (config `secrets_key`). Never prints its value.
#[derive(Clone)]
pub struct SecretsKey([u8; 32]);

impl SecretsKey {
    /// Make a key from exactly 32 bytes.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let key: [u8; 32] = bytes.try_into().map_err(|_| {
            DbError::InvalidData(format!("secrets key must be 32 bytes, got {}", bytes.len()))
        })?;
        Ok(Self(key))
    }

    /// Make a key from 64 hex characters.
    pub fn from_hex(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.len() != 64 || !text.is_ascii() {
            return Err(DbError::InvalidData(
                "secrets key must be 64 hex characters".into(),
            ));
        }
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
                .map_err(|_| DbError::InvalidData("secrets key is not hex".into()))?;
        }
        Ok(Self(bytes))
    }

    pub(crate) fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&self.0).into())
    }
}

impl std::fmt::Debug for SecretsKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretsKey(<redacted>)")
    }
}

/// Build the associated data. Each field has a length prefix, so the encoding is unambiguous.
fn associated_data(id: &str, scope: SecretScope, owner_id: Option<&str>, name: &str) -> Vec<u8> {
    let mut out = vec![VERSION];
    for part in [id, scope.as_str(), owner_id.unwrap_or(""), name] {
        out.extend_from_slice(&(part.len() as u32).to_be_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    // A flag separates "no owner" from "empty owner".
    out.push(u8::from(owner_id.is_some()));
    out
}

pub(crate) fn encrypt(
    key: &SecretsKey,
    id: &str,
    scope: SecretScope,
    owner_id: Option<&str>,
    name: &str,
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let aad = associated_data(id, scope, owner_id, name);
    let ciphertext = key
        .cipher()
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| DbError::Crypto("encryption failed"))?;
    let mut out = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
    out.push(VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub(crate) fn decrypt(
    key: &SecretsKey,
    id: &str,
    scope: SecretScope,
    owner_id: Option<&str>,
    name: &str,
    stored: &[u8],
) -> Result<Vec<u8>> {
    if stored.len() < 1 + NONCE_LEN || stored[0] != VERSION {
        return Err(DbError::Crypto("unknown secret format"));
    }
    let (nonce, ciphertext) = stored[1..].split_at(NONCE_LEN);
    let aad = associated_data(id, scope, owner_id, name);
    key.cipher()
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| DbError::Crypto("decryption failed"))
}
