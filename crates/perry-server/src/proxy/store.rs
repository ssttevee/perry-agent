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
    #[cfg(test)]
    pub(crate) fn insert(&self, value: T, ttl: Duration) -> Option<String> {
        self.insert_capped(value, ttl, usize::MAX, |_| false)
    }

    /// Like [`Store::insert`]. When `own` is true for `cap` live entries or more, it removes
    /// the oldest of them first. So one owner cannot fill the store for the others.
    pub(crate) fn insert_capped(
        &self,
        value: T,
        ttl: Duration,
        cap: usize,
        own: impl Fn(&T) -> bool,
    ) -> Option<String> {
        let now = Instant::now();
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if cap != usize::MAX {
            map.retain(|_, (_, expires)| *expires > now);
            let mut mine: Vec<(Key, Instant)> = map
                .iter()
                .filter(|(_, (v, _))| own(v))
                .map(|(k, (_, e))| (*k, *e))
                .collect();
            if mine.len() >= cap.max(1) {
                mine.sort_by_key(|(_, e)| *e);
                for (k, _) in &mine[..mine.len() + 1 - cap.max(1)] {
                    map.remove(k);
                }
            }
        }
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

    #[test]
    fn one_owner_cannot_fill_the_store() {
        let s: Store<(u8, u8)> = Store::new(100);
        let long = Duration::from_secs(60);
        let first = s.insert_capped((1, 0), long, 3, |v| v.0 == 1).unwrap();
        for i in 1..10 {
            s.insert_capped((1, i), long, 3, |v| v.0 == 1).unwrap();
        }
        // The oldest entries of owner 1 are gone. Owner 2 is not affected.
        assert_eq!(s.get(&first), None);
        let other = s.insert_capped((2, 0), long, 3, |v| v.0 == 2).unwrap();
        assert!(s.get(&other).is_some());
        let live = s
            .map
            .lock()
            .unwrap()
            .values()
            .filter(|(v, _)| v.0 == 1)
            .count();
        assert_eq!(live, 3);
    }
}
