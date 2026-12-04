//! The search of session transcripts (WI-146, design-v9 section 9.2).
//!
//! The search works on the items that the read tool shows ([`crate::side_chat::items_of`]), so
//! the position of a hit is the position that `read_thread` accepts. This module has no I/O.
//!
//! # Query rules
//!
//! - A query is a list of words and phrases. A word is a run of characters without white space.
//!   A phrase is text in double quotes.
//! - An item matches when it holds every word and every phrase (a word can be part of a longer
//!   word).
//! - The match ignores case and accents: both sides go through the same fold (decompose,
//!   remove the combining marks, make lower case, collapse white space).
//! - There are no regular expressions. A `*` is a normal character.
//!
//! # What is searched
//!
//! User messages, assistant text, tool calls (name and arguments) and tool results. A tool
//! result counts with its first [`RESULT_SEARCH_CHARS`] characters only. Thinking blocks and
//! images are not in the items, so they are not searched.

use perry_protocol::SessionId;
use perry_protocol::runner::ThreadFileHit;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::side_chat::{Item, items_of};

/// The most characters of a tool result that the search reads.
pub const RESULT_SEARCH_CHARS: usize = 20_000;
/// The most characters of a snippet.
pub const SNIPPET_MAX_CHARS: usize = 300;
/// The most characters of a query.
pub const QUERY_MAX_CHARS: usize = 500;
/// The most terms of a query.
pub const QUERY_MAX_TERMS: usize = 16;

/// A parsed query: the folded terms. Each term must be in an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    terms: Vec<String>,
}

/// Fold a text for the match. Returns the folded text and, for each character of it, the index
/// of the character of the original text that it came from.
pub fn fold(text: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    for (index, c) in text.chars().enumerate() {
        for d in std::iter::once(c).nfd() {
            if is_combining_mark(d) {
                continue;
            }
            for l in d.to_lowercase() {
                if l.is_whitespace() {
                    if !out.ends_with(' ') {
                        out.push(' ');
                        map.push(index);
                    }
                } else {
                    out.push(l);
                    map.push(index);
                }
            }
        }
    }
    (out, map)
}

/// Parse a query. An empty query, an open quote and too many terms are errors.
pub fn parse_query(raw: &str) -> Result<Query, String> {
    if raw.chars().count() > QUERY_MAX_CHARS {
        return Err(format!(
            "the query is longer than {QUERY_MAX_CHARS} characters"
        ));
    }
    let mut terms = Vec::new();
    let mut chars = raw.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut phrase = String::new();
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '"' {
                    closed = true;
                    break;
                }
                phrase.push(c);
            }
            if !closed {
                return Err("the query has a double quote that is not closed".to_owned());
            }
            terms.push(phrase);
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == '"' {
                    break;
                }
                word.push(c);
                chars.next();
            }
            terms.push(word);
        }
    }
    let terms: Vec<String> = terms
        .iter()
        .map(|t| fold(t).0.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() {
        return Err("the query is empty".to_owned());
    }
    if terms.len() > QUERY_MAX_TERMS {
        return Err(format!("the query has more than {QUERY_MAX_TERMS} terms"));
    }
    Ok(Query { terms })
}

impl Query {
    /// The index (in characters of `text`) of the first match, or `None` when `text` does not
    /// hold all terms. The first match is the earliest place of any term.
    pub fn find(&self, text: &str) -> Option<usize> {
        let (folded, map) = fold(text);
        let mut first: Option<usize> = None;
        for term in &self.terms {
            let byte = folded.find(term.as_str())?;
            first = Some(first.map_or(byte, |f| f.min(byte)));
        }
        let char_index = folded[..first?].chars().count();
        map.get(char_index).copied()
    }
}

/// Up to [`SNIPPET_MAX_CHARS`] characters of `text` around the character `at`. White space is
/// collapsed. A cut side has `...`.
pub fn snippet(text: &str, at: usize) -> String {
    const MARK: &str = "...";
    let window = SNIPPET_MAX_CHARS - 2 * MARK.len();
    let total = text.chars().count();
    let start = at.saturating_sub(window / 3);
    let end = (start + window).min(total);
    let start = end.saturating_sub(window).min(start);
    let body: String = text.chars().skip(start).take(end - start).collect();
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    if start > 0 {
        out.push_str(MARK);
    }
    out.push_str(&body);
    if end < total {
        out.push_str(MARK);
    }
    out
}

/// The text of an item that the search reads.
fn searchable(item: &Item) -> std::borrow::Cow<'_, str> {
    if item.role == "tool_result" && item.text.chars().count() > RESULT_SEARCH_CHARS {
        std::borrow::Cow::Owned(item.text.chars().take(RESULT_SEARCH_CHARS).collect())
    } else {
        std::borrow::Cow::Borrowed(&item.text)
    }
}

/// Search the entries of one session. Returns the hits in the order of the transcript (the
/// oldest first). `position` is the index of the item, as `read_page` counts it.
pub fn search_entries(
    thread_id: SessionId,
    title: Option<&str>,
    entries: &[Value],
    query: &Query,
) -> Vec<ThreadFileHit> {
    let items = items_of(entries);
    let mut hits = Vec::new();
    for (position, item) in items.iter().enumerate() {
        let text = searchable(item);
        let Some(at) = query.find(&text) else {
            continue;
        };
        hits.push(ThreadFileHit {
            thread_id,
            title: title.map(str::to_owned),
            position,
            role: item.role.to_owned(),
            timestamp: item.timestamp.clone(),
            snippet: snippet(&text, at),
        });
    }
    hits
}

/// Sort hits newest first (a hit without a timestamp comes last; ties go by thread and then by
/// the later position) and keep `limit`.
pub fn newest_first(hits: &mut Vec<ThreadFileHit>, limit: usize) {
    hits.sort_by(|a, b| {
        b.timestamp
            .is_some()
            .cmp(&a.timestamp.is_some())
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(|| a.thread_id.to_string().cmp(&b.thread_id.to_string()))
            .then_with(|| b.position.cmp(&a.position))
    });
    hits.truncate(limit);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_chat::{ReadQuery, read_page};
    use serde_json::json;

    fn user(id: &str, text: &str, ts: &str) -> Value {
        json!({"type": "message", "id": id, "timestamp": ts,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
    }

    fn assistant(id: &str, blocks: Value, ts: &str) -> Value {
        json!({"type": "message", "id": id, "timestamp": ts,
            "message": {"role": "assistant", "content": blocks}})
    }

    fn result(id: &str, text: &str, ts: &str) -> Value {
        json!({"type": "message", "id": id, "timestamp": ts,
            "message": {"role": "toolResult", "toolName": "bash",
                "content": [{"type": "text", "text": text}]}})
    }

    fn search(entries: &[Value], q: &str) -> Vec<ThreadFileHit> {
        search_entries(
            SessionId::new(),
            Some("T"),
            entries,
            &parse_query(q).unwrap(),
        )
    }

    #[test]
    fn words_must_all_be_in_the_item() {
        let entries = [
            user(
                "a",
                "the button has a rounded corner",
                "2026-12-01T10:00:00Z",
            ),
            user("b", "the button is red", "2026-12-01T10:01:00Z"),
        ];
        assert_eq!(search(&entries, "button rounded").len(), 1);
        assert_eq!(search(&entries, "button").len(), 2);
        assert_eq!(search(&entries, "button blue").len(), 0);
        // A word can be part of a longer word.
        assert_eq!(search(&entries, "round").len(), 1);
    }

    #[test]
    fn a_phrase_in_quotes_must_be_in_order() {
        let entries = [user(
            "a",
            "make the corner  rounded\nnow",
            "2026-12-01T10:00:00Z",
        )];
        assert_eq!(search(&entries, "\"corner rounded\"").len(), 1);
        assert_eq!(search(&entries, "\"rounded corner\"").len(), 0);
        assert_eq!(search(&entries, "\"rounded now\" corner").len(), 1);
    }

    #[test]
    fn case_and_accents_do_not_matter() {
        let entries = [user("a", "Café Crème BRÛLÉE", "2026-12-01T10:00:00Z")];
        assert_eq!(search(&entries, "cafe creme").len(), 1);
        assert_eq!(search(&entries, "BRULEE").len(), 1);
        assert_eq!(search(&entries, "café").len(), 1);
        let plain = [user("a", "cafe", "2026-12-01T10:00:00Z")];
        assert_eq!(search(&plain, "CAFÉ").len(), 1);
    }

    #[test]
    fn a_query_is_checked() {
        assert!(parse_query("").is_err());
        assert!(parse_query("   ").is_err());
        assert!(parse_query("\"\"").is_err());
        assert!(parse_query("\"open").is_err());
        assert!(parse_query(&"a ".repeat(QUERY_MAX_TERMS + 1)).is_err());
        assert!(parse_query(&"a".repeat(QUERY_MAX_CHARS + 1)).is_err());
        // No regular expressions: a star is a character.
        let entries = [user("a", "a.*b", "2026-12-01T10:00:00Z")];
        assert_eq!(search(&entries, "\"a.*b\"").len(), 1);
        assert_eq!(search(&entries, "a.*c").len(), 0);
    }

    #[test]
    fn the_position_is_the_position_of_the_read_tool() {
        let entries = vec![
            json!({"type": "model_change", "id": "m0"}),
            user("u1", "first", "2026-12-01T10:00:00Z"),
            json!({"type": "custom_message", "id": "c1", "customType": "x", "content": "needle"}),
            assistant(
                "a1",
                json!([{"type": "text", "text": "ok"},
                    {"type": "toolCall", "name": "bash", "arguments": {"command": "grep needle"}}]),
                "2026-12-01T10:01:00Z",
            ),
            result("r1", "found a needle here", "2026-12-01T10:02:00Z"),
            user("u2", "needle again", "2026-12-01T10:03:00Z"),
        ];
        let hits = search(&entries, "needle");
        let positions: Vec<usize> = hits.iter().map(|h| h.position).collect();
        // The custom message is not an item, so the hits are the items 1, 2 and 3.
        assert_eq!(positions, vec![1, 2, 3]);
        assert_eq!(hits[0].role, "assistant");
        assert_eq!(hits[1].role, "tool_result");
        // Read around each hit: the item at the position of the hit is the item of the hit.
        for hit in &hits {
            let page = read_page(
                &entries,
                &ReadQuery {
                    before: Some(hit.position + 1),
                    limit: Some(1),
                    max_chars_per_item: None,
                },
                "idle",
                false,
            );
            let item = &page["items"][0];
            assert_eq!(item["position"], json!(hit.position));
            assert_eq!(item["role"], json!(hit.role));
            assert!(
                item["text"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("needle")
            );
        }
    }

    #[test]
    fn what_is_searched_and_what_is_not() {
        let entries = vec![
            assistant(
                "a1",
                json!([{"type": "thinking", "thinking": "secretthought"},
                    {"type": "text", "text": "visible"},
                    {"type": "toolCall", "name": "write", "arguments": {"path": "src/lib.rs"}}]),
                "2026-12-01T10:00:00Z",
            ),
            json!({"type": "message", "id": "u1", "timestamp": "2026-12-01T10:01:00Z",
                "message": {"role": "user", "content": [
                    {"type": "image", "data": "imagedatapayload", "mimeType": "image/png"},
                    {"type": "text", "text": "look"}]}}),
        ];
        assert_eq!(search(&entries, "secretthought").len(), 0);
        assert_eq!(search(&entries, "imagedatapayload").len(), 0);
        assert_eq!(search(&entries, "visible").len(), 1);
        assert_eq!(search(&entries, "src/lib.rs").len(), 1);
        assert_eq!(search(&entries, "write").len(), 1);
        assert_eq!(search(&entries, "look").len(), 1);
    }

    #[test]
    fn a_tool_result_is_read_to_20000_characters() {
        let text = format!("{}tail-marker", "x ".repeat(RESULT_SEARCH_CHARS));
        let entries = [
            result("r1", &text, "2026-12-01T10:00:00Z"),
            result("r2", &format!("head-marker {text}"), "2026-12-01T10:01:00Z"),
        ];
        assert_eq!(search(&entries, "tail-marker").len(), 0);
        assert_eq!(search(&entries, "head-marker").len(), 1);
        // Text of a user message has no cut.
        let long_user = [user("u1", &text, "2026-12-01T10:00:00Z")];
        assert_eq!(search(&long_user, "tail-marker").len(), 1);
    }

    #[test]
    fn a_snippet_is_short_and_has_the_match() {
        let text = format!("{} NEEDLE {}", "before ".repeat(200), "after ".repeat(200));
        let entries = [user("u1", &text, "2026-12-01T10:00:00Z")];
        let hit = &search(&entries, "needle")[0];
        assert!(
            hit.snippet.chars().count() <= SNIPPET_MAX_CHARS,
            "{}",
            hit.snippet
        );
        assert!(hit.snippet.contains("NEEDLE"));
        assert!(hit.snippet.starts_with("...") && hit.snippet.ends_with("..."));
        let short = [user(
            "u1",
            "a needle\nin   a haystack",
            "2026-12-01T10:00:00Z",
        )];
        assert_eq!(
            search(&short, "needle")[0].snippet,
            "a needle in a haystack"
        );
    }

    #[test]
    fn a_snippet_of_text_with_accents_shows_the_original() {
        let entries = [user("u1", "über Café-Ärger", "2026-12-01T10:00:00Z")];
        assert_eq!(search(&entries, "cafe")[0].snippet, "über Café-Ärger");
    }

    #[test]
    fn hits_are_newest_first_with_a_limit() {
        let a = SessionId::new();
        let hit = |ts: Option<&str>, position| ThreadFileHit {
            thread_id: a,
            title: None,
            position,
            role: "user".into(),
            timestamp: ts.map(str::to_owned),
            snippet: String::new(),
        };
        let mut hits = vec![
            hit(None, 9),
            hit(Some("2026-12-01T10:00:00Z"), 1),
            hit(Some("2026-12-03T10:00:00Z"), 2),
            hit(Some("2026-12-03T10:00:00Z"), 5),
        ];
        newest_first(&mut hits, 3);
        let positions: Vec<usize> = hits.iter().map(|h| h.position).collect();
        assert_eq!(positions, vec![5, 2, 1]);
    }
}
