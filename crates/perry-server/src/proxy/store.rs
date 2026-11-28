//! In-memory stores for grants and proxy sessions. A server restart drops them.
//! Keys are SHA-256 hashes of random tokens, so a memory dump has no usable token.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};

type Key = [u8; 32];

/// A random token with 256 bits of entropy, as unpadded base64url.
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn key(token: &str) -> Key {
    Sha256::digest(token.as_bytes()).into()
}

/// A store of entries with a time to live and a size limit.
pub(crate) struct Store<T> {
    map: Mutex<HashMap<Key, (T, Instant)>>,
    max: usize,
}

impl<T: Clone> Store<T> {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            max,
        }
    }

    /// Add an entry and return its new token. It returns `None` when the store is full.
    pub(crate) fn insert(&self, value: T, ttl: Duration) -> Option<String> {
        let now = Instant::now();
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= self.max {
            map.retain(|_, (_, expires)| *expires > now);
            if map.len() >= self.max {
                return None;
            }
        }
        let token = random_token();
        map.insert(key(&token), (value, now + ttl));
        Some(token)
    }

    /// Remove and return an entry. Each entry can be taken once.
    pub(crate) fn take(&self, token: &str) -> Option<T> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (value, expires) = map.remove(&key(token))?;
        (expires > Instant::now()).then_some(value)
    }

    /// Get a copy of an entry and its time left.
    pub(crate) fn get(&self, token: &str) -> Option<(T, Duration)> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let k = key(token);
        let now = Instant::now();
        match map.get(&k) {
            Some((value, expires)) if *expires > now => Some((value.clone(), *expires - now)),
            Some(_) => {
                map.remove(&k);
                None
            }
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_use_and_expiry() {
        let s: Store<u8> = Store::new(2);
        let t = s.insert(1, Duration::from_secs(60)).unwrap();
        assert_eq!(s.get(&t).map(|x| x.0), Some(1));
        assert_eq!(s.take(&t), Some(1));
        assert_eq!(s.take(&t), None);
        let t = s.insert(2, Duration::from_millis(1)).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(s.get(&t), None);
        assert_eq!(s.take("unknown"), None);
    }

    #[test]
    fn size_limit() {
        let s: Store<u8> = Store::new(2);
        s.insert(1, Duration::from_secs(60)).unwrap();
        s.insert(2, Duration::from_millis(1)).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        // The expired entry makes room.
        assert!(s.insert(3, Duration::from_secs(60)).is_some());
        assert!(s.insert(4, Duration::from_secs(60)).is_none());
    }
}
