//! Pages of the history for `get_entries` (WI-136).
//!
//! Pi answers `get_entries` with all entries of the session in one line. A session file of
//! 59 MB gives an answer that is larger than a frame of the runner link (16 MiB by default).
//! The server asks for one page with the key [`ENTRIES_PAGE_BYTES_KEY`] and the optional
//! `before`. The runner cuts the answer of pi to the newest entries that fit in the page size.
//! An older runner ignores both keys and sends all entries. The `paged` flag in the answer
//! tells the server which one it got.

use perry_protocol::runner::ENTRIES_PAGE_BYTES_KEY;
use serde_json::{Value, json};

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

/// Cut the response of pi to one page. A failed response stays as it is.
///
/// The page holds the newest entries before `before` (or the newest entries) whose JSON size
/// adds up to `bytes` at most. A page has at least one entry, so that the paging always
/// advances. The entries stay in the order of the file. `data.next_before` is the id of the
/// first entry of the page, or `null` when the page starts at the first entry.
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
    let end = match &request.before {
        None => all.len(),
        Some(before) => match all.iter().position(|e| e["id"].as_str() == Some(before)) {
            Some(at) => at,
            None => {
                *response = json!({
                    "type": "response",
                    "command": "get_entries",
                    "success": false,
                    "error": format!("unknown entry id: {before}"),
                });
                return;
            }
        },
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
    let page: Vec<Value> = all.into_iter().skip(start).take(end - start).collect();
    data.insert("entries".into(), Value::Array(page));
    data.insert("next_before".into(), next_before);
    data.insert("paged".into(), Value::Bool(true));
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
}
