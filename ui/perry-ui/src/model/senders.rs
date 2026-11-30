//! The sender of each user message (design v3 section 7).
//!
//! The transcript of pi has no sender. The server keeps one row for each prompt that a user
//! sent (`GET /sessions/{s}/prompts`). This module matches the rows to the user messages of the
//! transcript by text and order. A match must be sure. If the number of messages and the number
//! of prompts with the same text differ (a message from before Perry kept prompts, a prompt that
//! pi did not take), no message with that text gets a sender.

use perry_protocol::rest::SessionPromptItem;
use std::collections::HashMap;

/// For each user message (in order) the index of its prompt, or `None` if there is no sure match.
pub fn match_senders(messages: &[&str], prompts: &[SessionPromptItem]) -> Vec<Option<usize>> {
    let norm = |s: &str| s.trim().to_owned();
    let mut by_text: HashMap<String, Vec<usize>> = HashMap::new();
    for (j, p) in prompts.iter().enumerate() {
        by_text.entry(norm(&p.text)).or_default().push(j);
    }
    let mut count: HashMap<String, usize> = HashMap::new();
    for m in messages {
        *count.entry(norm(m)).or_default() += 1;
    }
    let mut used: HashMap<String, usize> = HashMap::new();
    messages
        .iter()
        .map(|m| {
            let text = norm(m);
            let list = by_text.get(&text)?;
            if list.len() != count[&text] {
                return None;
            }
            let n = used.entry(text).or_default();
            let found = list.get(*n).copied();
            *n += 1;
            found
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::id;
    use perry_protocol::PromptBehavior;

    fn prompt(user: u64, text: &str) -> SessionPromptItem {
        SessionPromptItem {
            user_id: id(user).parse().unwrap(),
            display_name: Some(format!("user{user}")),
            kind: PromptBehavior::Prompt,
            sent_at: "2026-01-01T00:00:00Z".into(),
            text: text.into(),
            attachments: vec![],
        }
    }

    #[test]
    fn messages_match_prompts_by_text_and_order() {
        let prompts = [prompt(1, "a"), prompt(2, "b"), prompt(1, "a")];
        // A message that has no prompt (an old one) stays without a sender.
        let got = match_senders(&["old", "a", "b", "a "], &prompts);
        assert_eq!(got, [None, Some(0), Some(1), Some(2)]);
    }

    #[test]
    fn an_unsure_match_gives_no_sender() {
        // One message, two prompts with the same text: it is not sure which one it is.
        assert_eq!(
            match_senders(&["ok"], &[prompt(1, "ok"), prompt(2, "ok")]),
            [None]
        );
        // Two messages, one prompt.
        assert_eq!(
            match_senders(&["ok", "ok"], &[prompt(1, "ok")]),
            [None, None]
        );
        // Nothing to match.
        assert_eq!(match_senders(&["x"], &[]), [None]);
        assert!(match_senders(&[], &[prompt(1, "x")]).is_empty());
    }
}
