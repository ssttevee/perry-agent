//! Pages of the history for `get_entries` (WI-136).
//!
//! Pi answers `get_entries` with all entries of the session in one line. A session file of
//! 59 MB gives an answer that is larger than a frame of the runner link (16 MiB by default).
//! The server asks for one page with the key [`ENTRIES_PAGE_BYTES_KEY`] and the optional
//! `before`. The runner cuts the answer of pi to the newest entries that fit in the page size.
//! An older runner ignores both keys and sends all entries. The `paged` flag in the answer
//! tells the server which one it got.

use perry_protocol::QueuedPrompts;
use perry_protocol::runner::ENTRIES_PAGE_BYTES_KEY;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The paging request of a `get_entries` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    pub bytes: usize,
    pub before: Option<String>,
}

/// Remove the paging keys from the command (pi must not get them) and return the request.
/// `None`: the command does not ask for a page.
pub fn take_request(command: &mut Value) -> Option<PageRequest> {
    if command.get("type").and_then(Value::as_str) != Some("get_entries") {
        return None;
    }
    let object = command.as_object_mut()?;
    let bytes = object
        .remove(ENTRIES_PAGE_BYTES_KEY)
        .and_then(|v| v.as_u64())
        .and_then(|v| usize::try_from(v).ok())?;
    let before = object
        .remove("before")
        .and_then(|v| v.as_str().map(str::to_owned));
    Some(PageRequest { bytes, before })
}

/// Where one page lies in the entries.
struct Cut {
    start: usize,
    end: usize,
    next_before: Value,
}

/// Find the page for `request` in `all`. `None`: `before` is not an entry id.
///
/// The page holds the newest entries before `before` (or the newest entries) whose JSON size
/// adds up to `request.bytes` at most. A page has at least one entry, so that the paging always
/// advances. The entries stay in the order of the file. `next_before` is the id of the first
/// entry of the page, or `null` when the page starts at the first entry.
fn cut(all: &[Value], request: &PageRequest) -> Option<Cut> {
    let end = match &request.before {
        None => all.len(),
        Some(before) => all.iter().position(|e| e["id"].as_str() == Some(before))?,
    };
    let mut start = end;
    let mut size = 0usize;
    while start > 0 {
        // The comma between two entries counts too.
        let next = serde_json::to_vec(&all[start - 1]).map_or(0, |v| v.len()) + 1;
        if start < end && size + next > request.bytes {
            break;
        }
        size += next;
        start -= 1;
    }
    // The boundary needs an id for the cursor. Pi gives each entry an id, but do not drop the
    // older history if one has none: take more entries until the first one has an id.
    while start > 0 && all[start].get("id").and_then(Value::as_str).is_none() {
        start -= 1;
    }
    let next_before = if start > 0 {
        all[start].get("id").cloned().unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Some(Cut {
        start,
        end,
        next_before,
    })
}

fn unknown_before(before: &str) -> Value {
    json!({
        "type": "response",
        "command": "get_entries",
        "success": false,
        "error": format!("unknown entry id: {before}"),
    })
}

/// Cut the response of pi to one page. A failed response stays as it is.
pub fn apply(response: &mut Value, request: &PageRequest) {
    if response.get("success").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(data) = response.get_mut("data").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(Value::Array(all)) = data.get_mut("entries").map(Value::take) else {
        return;
    };
    let Some(found) = cut(&all, request) else {
        *response = unknown_before(request.before.as_deref().unwrap_or_default());
        return;
    };
    let page: Vec<Value> = all
        .into_iter()
        .skip(found.start)
        .take(found.end - found.start)
        .collect();
    data.insert("entries".into(), Value::Array(page));
    data.insert("next_before".into(), found.next_before);
    data.insert("paged".into(), Value::Bool(true));
}

/// Make the answer for one page from a whole answer of pi, and copy only the page. `None`: the
/// answer has no entries, or `before` is not in it. The caller then asks pi.
pub fn page_of(whole: &Value, request: &PageRequest) -> Option<Value> {
    let data = whole.get("data")?.as_object()?;
    let all = data.get("entries")?.as_array()?;
    let found = cut(all, request)?;
    let mut out = serde_json::Map::new();
    for (key, value) in whole.as_object()? {
        if key != "data" {
            out.insert(key.clone(), value.clone());
        }
    }
    let mut page = serde_json::Map::new();
    for (key, value) in data {
        if key != "entries" {
            page.insert(key.clone(), value.clone());
        }
    }
    page.insert(
        "entries".into(),
        Value::Array(all[found.start..found.end].to_vec()),
    );
    page.insert("next_before".into(), found.next_before);
    page.insert("paged".into(), Value::Bool(true));
    out.insert("data".into(), Value::Object(page));
    Some(Value::Object(out))
}

/// How long a cached answer of pi lives. A client reads all pages in a few seconds.
pub const CACHE_TTL: Duration = Duration::from_secs(30);
/// The cache holds at most this many bytes (the size of the JSON) over all sessions. A larger
/// answer is not cached. The parsed value takes more memory than this size.
pub const CACHE_MAX_BYTES: usize = 128 << 20;

/// The position of the event stream when pi built an answer: the epoch, the `last_seq`
/// and the queue.
pub type Mark = (String, u64, QueuedPrompts);

/// One cached answer of pi to `get_entries`.
pub struct Snapshot {
    /// The whole answer, with all entries.
    pub response: Value,
    /// The mark that the runner read just before it asked pi.
    pub mark: Mark,
    bytes: usize,
    at: Instant,
    /// The number of the last use. The least recently used answer goes first.
    used: AtomicU64,
}

/// The cache of the answers of pi to `get_entries` (WI-137). A client that reads the history
/// in pages makes one request for each page, and pi builds the whole answer for each request.
/// The first page (no `before`) always asks pi and fills the cache. The older pages use the
/// cache while it is fresh and no event came since. The memory is bounded: one answer for each
/// session, [`CACHE_MAX_BYTES`] in total (the least recently used answer goes first) and
/// [`CACHE_TTL`] of life.
pub struct EntriesCache {
    ttl: Duration,
    max_bytes: usize,
    inner: Mutex<CacheInner>,
}

#[derive(Default)]
struct CacheInner {
    map: HashMap<String, Arc<Snapshot>>,
    /// Counts the drops of the answer of each session. A read that started before a drop must
    /// not fill the cache after it.
    drops: HashMap<String, u64>,
    clock: u64,
}

/// A writer that only counts.
struct Counter(usize);

impl std::io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Default for EntriesCache {
    fn default() -> Self {
        Self::new(CACHE_TTL, CACHE_MAX_BYTES)
    }
}

impl EntriesCache {
    pub fn new(ttl: Duration, max_bytes: usize) -> Self {
        Self {
            ttl,
            max_bytes,
            inner: Mutex::new(CacheInner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CacheInner> {
        self.inner.lock().expect("entries cache lock")
    }

    /// The cached answer of a session. It must be fresh, and the event stream must be at the
    /// position of the answer (`current` is the mark that the runner reads now). An answer that
    /// does not fit is dropped.
    pub fn get(&self, key: &str, now: Instant, current: &Mark) -> Option<Arc<Snapshot>> {
        let mut inner = self.lock();
        let snap = inner.map.get(key)?;
        let fresh = now.saturating_duration_since(snap.at) < self.ttl
            && snap.mark.0 == current.0
            && snap.mark.1 == current.1;
        if !fresh {
            inner.map.remove(key);
            return None;
        }
        inner.clock += 1;
        let snap = inner.map.get(key)?;
        snap.used.store(inner.clock, Ordering::Relaxed);
        Some(snap.clone())
    }

    /// The number of drops of the session so far. Read it before the read of pi starts, and
    /// give it to [`EntriesCache::put`].
    pub fn drops(&self, key: &str) -> u64 {
        self.lock().drops.get(key).copied().unwrap_or(0)
    }

    /// Keep the answer. It gives the answer back when it is larger than the whole cache, or when
    /// the session dropped its answer after `drops` was read (a command that can change the
    /// history ran while pi built this answer).
    pub fn put(
        &self,
        key: &str,
        response: Value,
        mark: Mark,
        drops: u64,
        now: Instant,
    ) -> Result<Arc<Snapshot>, Value> {
        let mut counter = Counter(0);
        let _ = serde_json::to_writer(&mut counter, &response);
        let bytes = counter.0;
        if bytes > self.max_bytes {
            self.invalidate(key);
            return Err(response);
        }
        let mut inner = self.lock();
        if inner.drops.get(key).copied().unwrap_or(0) != drops {
            return Err(response);
        }
        inner.map.remove(key);
        // Drop the expired answers, then the least recently used, until this one fits.
        let ttl = self.ttl;
        inner
            .map
            .retain(|_, s| now.saturating_duration_since(s.at) < ttl);
        let mut total: usize = inner.map.values().map(|s| s.bytes).sum();
        while total + bytes > self.max_bytes {
            let Some(oldest) = inner
                .map
                .iter()
                .min_by_key(|(_, s)| s.used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(s) = inner.map.remove(&oldest) {
                total -= s.bytes;
            }
        }
        inner.clock += 1;
        let snap = Arc::new(Snapshot {
            response,
            mark,
            bytes,
            at: now,
            used: AtomicU64::new(inner.clock),
        });
        inner.map.insert(key.to_owned(), snap.clone());
        Ok(snap)
    }

    /// Drop the answer of a session (it changed, or it is gone).
    pub fn invalidate(&self, key: &str) {
        let mut inner = self.lock();
        inner.map.remove(key);
        *inner.drops.entry(key.to_owned()).or_default() += 1;
    }

    /// Drop the expired answers. The daemon calls it when an answer has expired, so that an
    /// idle cache does not keep a large answer in memory.
    pub fn sweep(&self, now: Instant) {
        let ttl = self.ttl;
        self.lock()
            .map
            .retain(|_, s| now.saturating_duration_since(s.at) < ttl);
    }

    /// How long an answer lives.
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().map.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(count: usize, text: &str) -> Value {
        let entries: Vec<Value> = (0..count)
            .map(|i| json!({"id": format!("e{i}"), "text": text}))
            .collect();
        json!({"type": "response", "success": true, "data": {"entries": entries}})
    }

    fn ids(response: &Value) -> Vec<String> {
        response["data"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn take_request_removes_the_keys() {
        let mut command = json!({"type": "get_entries", "perry_page_bytes": 100, "before": "e5"});
        let request = take_request(&mut command).unwrap();
        assert_eq!(request.bytes, 100);
        assert_eq!(request.before.as_deref(), Some("e5"));
        assert_eq!(command, json!({"type": "get_entries"}));
        let mut plain = json!({"type": "get_entries", "since": "e1"});
        assert_eq!(take_request(&mut plain), None);
        let mut other = json!({"type": "prompt", "perry_page_bytes": 100});
        assert_eq!(take_request(&mut other), None);
    }

    #[test]
    fn pages_walk_back_without_gaps() {
        let full = response(25, &"x".repeat(100));
        let mut seen: Vec<String> = Vec::new();
        let mut before = None;
        let mut pages = 0;
        loop {
            let mut r = full.clone();
            apply(
                &mut r,
                &PageRequest {
                    bytes: 1000,
                    before: before.clone(),
                },
            );
            assert_eq!(r["data"]["paged"], true);
            let mut page = ids(&r);
            assert!(!page.is_empty() && page.len() < 25);
            page.extend(seen);
            seen = page;
            pages += 1;
            match r["data"]["next_before"].as_str() {
                Some(id) => before = Some(id.to_owned()),
                None => break,
            }
        }
        assert!(pages > 2);
        let all: Vec<String> = (0..25).map(|i| format!("e{i}")).collect();
        assert_eq!(seen, all);
    }

    #[test]
    fn a_small_history_is_one_page() {
        let mut r = response(3, "a");
        apply(
            &mut r,
            &PageRequest {
                bytes: 4 << 20,
                before: None,
            },
        );
        assert_eq!(ids(&r).len(), 3);
        assert_eq!(r["data"]["next_before"], Value::Null);
        let mut empty = response(0, "a");
        apply(
            &mut empty,
            &PageRequest {
                bytes: 10,
                before: None,
            },
        );
        assert_eq!(empty["data"]["paged"], true);
        assert_eq!(empty["data"]["next_before"], Value::Null);
    }

    #[test]
    fn one_large_entry_is_a_page_alone() {
        let mut r = response(3, &"x".repeat(5000));
        apply(
            &mut r,
            &PageRequest {
                bytes: 100,
                before: None,
            },
        );
        assert_eq!(ids(&r), vec!["e2"]);
        assert_eq!(r["data"]["next_before"], "e2");
    }

    #[test]
    fn a_boundary_without_an_id_moves_back() {
        let mut full = response(6, "a");
        // The entry that would start the page has no id.
        full["data"]["entries"][3] = json!({"text": "no id"});
        let mut r = full.clone();
        apply(
            &mut r,
            &PageRequest {
                bytes: 65,
                before: None,
            },
        );
        let page = r["data"]["entries"].as_array().unwrap();
        assert!(page[0]["id"].is_string(), "{page:?}");
        assert!(page.len() >= 3, "{page:?}");
        assert_eq!(r["data"]["next_before"], page[0]["id"]);
        // All entries without an id: the page grows to the start and the history ends.
        let mut none =
            json!({"success": true, "data": {"entries": [{"a": 1}, {"a": 2}, {"a": 3}]}});
        apply(
            &mut none,
            &PageRequest {
                bytes: 1,
                before: None,
            },
        );
        assert_eq!(none["data"]["entries"].as_array().unwrap().len(), 3);
        assert_eq!(none["data"]["next_before"], Value::Null);
    }

    #[test]
    fn an_unknown_before_is_an_error() {
        let mut r = response(3, "a");
        apply(
            &mut r,
            &PageRequest {
                bytes: 100,
                before: Some("nope".into()),
            },
        );
        assert_eq!(r["success"], false);
    }

    #[test]
    fn a_failed_response_stays() {
        let mut r = json!({"type": "response", "success": false, "error": "x"});
        let before = r.clone();
        apply(
            &mut r,
            &PageRequest {
                bytes: 100,
                before: None,
            },
        );
        assert_eq!(r, before);
    }

    fn mark(seq: u64) -> Mark {
        ("epoch".to_owned(), seq, QueuedPrompts::default())
    }

    #[test]
    fn page_of_gives_the_same_pages_as_apply() {
        let full = response(25, &"x".repeat(100));
        let mut before = None;
        loop {
            let request = PageRequest {
                bytes: 1000,
                before: before.clone(),
            };
            let mut applied = full.clone();
            apply(&mut applied, &request);
            assert_eq!(page_of(&full, &request).unwrap(), applied);
            match applied["data"]["next_before"].as_str() {
                Some(id) => before = Some(id.to_owned()),
                None => break,
            }
        }
        let unknown = PageRequest {
            bytes: 10,
            before: Some("nope".into()),
        };
        assert_eq!(page_of(&full, &unknown), None);
        assert_eq!(page_of(&json!({"success": false}), &unknown), None);
    }

    #[test]
    fn the_cache_serves_a_fresh_answer_at_the_same_mark() {
        let cache = EntriesCache::new(Duration::from_secs(10), 1 << 20);
        let now = Instant::now();
        cache
            .put("a", response(3, "x"), mark(5), 0, now)
            .unwrap_or_else(|_| panic!("fits"));
        assert!(cache.get("a", now, &mark(5)).is_some());
        // An event came: the answer is stale and gone.
        assert!(cache.get("a", now, &mark(6)).is_none());
        assert_eq!(cache.len(), 0);
        // The life ends after the TTL.
        cache
            .put("a", response(3, "x"), mark(5), 0, now)
            .ok()
            .unwrap();
        let later = now + Duration::from_secs(10);
        assert!(cache.get("a", later, &mark(5)).is_none());
        // A new epoch is stale too.
        cache
            .put("a", response(3, "x"), mark(5), 0, now)
            .ok()
            .unwrap();
        let mut other = mark(5);
        other.0 = "new".into();
        assert!(cache.get("a", now, &other).is_none());
    }

    #[test]
    fn a_read_that_started_before_a_drop_does_not_fill_the_cache() {
        let cache = EntriesCache::new(Duration::from_secs(10), 1 << 20);
        let now = Instant::now();
        let started = cache.drops("a");
        // A command that can change the history runs while pi builds the answer.
        cache.invalidate("a");
        assert!(
            cache
                .put("a", response(3, "x"), mark(5), started, now)
                .is_err()
        );
        assert_eq!(cache.len(), 0);
        // A read that starts after the drop fills it.
        let started = cache.drops("a");
        assert!(
            cache
                .put("a", response(3, "x"), mark(5), started, now)
                .is_ok()
        );
        // An idle cache lets go of an expired answer.
        cache.sweep(now + Duration::from_secs(11));
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn the_cache_has_a_byte_limit() {
        let one = response(1, &"x".repeat(1000));
        let size = serde_json::to_vec(&one).unwrap().len();
        let cache = EntriesCache::new(Duration::from_secs(10), size * 2 + size / 2);
        let now = Instant::now();
        cache.put("a", one.clone(), mark(1), 0, now).ok().unwrap();
        cache.put("b", one.clone(), mark(1), 0, now).ok().unwrap();
        // "a" was used last: "b" is the oldest and goes first.
        assert!(cache.get("a", now, &mark(1)).is_some());
        cache.put("c", one.clone(), mark(1), 0, now).ok().unwrap();
        assert!(cache.get("b", now, &mark(1)).is_none());
        assert!(cache.get("a", now, &mark(1)).is_some());
        assert!(cache.get("c", now, &mark(1)).is_some());
        assert_eq!(cache.len(), 2);
        // An answer over the whole limit is not kept, and the old answer of the session goes.
        let huge = response(1, &"x".repeat(size * 3));
        let back = cache.put("a", huge.clone(), mark(1), 0, now);
        assert_eq!(back.err(), Some(huge));
        assert!(cache.get("a", now, &mark(1)).is_none());
        cache.invalidate("c");
        assert_eq!(cache.len(), 0);
    }
}
