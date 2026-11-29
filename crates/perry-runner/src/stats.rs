//! The `stats` session event (design-v4 section 7.1).
//!
//! After each settled turn the supervisor sends `get_session_stats` to pi. [`stats_event`]
//! turns the answer into the Perry event `{"type": "stats", ...}` ([`SessionStats`]).

use perry_protocol::{SessionStats, TokenStats};
use serde_json::Value;

/// The type of the event.
pub const STATS_EVENT: &str = "stats";

fn count(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// Build the event from the `data` of a `get_session_stats` response.
///
/// `contextUsage.percent` and `contextUsage.tokens` can be null (for example after a
/// compaction). Then the event has no `context_percent`.
pub fn stats_event(data: &Value) -> Option<Value> {
    if !data.is_object() {
        return None;
    }
    let tokens = data.get("tokens").unwrap_or(&Value::Null);
    let usage = data.get("contextUsage").unwrap_or(&Value::Null);
    let stats = SessionStats {
        tokens: TokenStats {
            input: count(tokens, "input"),
            output: count(tokens, "output"),
            cache_read: count(tokens, "cacheRead"),
            cache_write: count(tokens, "cacheWrite"),
            total: count(tokens, "total"),
        },
        cost: data.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
        context_percent: usage.get("percent").and_then(Value::as_f64),
        context_tokens: usage.get("tokens").and_then(Value::as_u64),
        context_window: usage.get("contextWindow").and_then(Value::as_u64),
        user_messages: count(data, "userMessages"),
        assistant_messages: count(data, "assistantMessages"),
        tool_calls: count(data, "toolCalls"),
        total_messages: count(data, "totalMessages"),
    };
    let mut event = serde_json::to_value(stats).ok()?;
    event["type"] = Value::String(STATS_EVENT.to_owned());
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_the_pi_fields() {
        let data = json!({
            "sessionId": "s", "userMessages": 2, "assistantMessages": 2, "toolCalls": 1,
            "toolResults": 1, "totalMessages": 6,
            "tokens": {"input": 10, "output": 5, "cacheRead": 3, "cacheWrite": 1, "total": 19},
            "cost": 0.25,
            "contextUsage": {"tokens": 1000, "contextWindow": 8000, "percent": 12.5}
        });
        assert_eq!(
            stats_event(&data).unwrap(),
            json!({"type": "stats",
                "tokens": {"input": 10, "output": 5, "cache_read": 3, "cache_write": 1, "total": 19},
                "cost": 0.25, "context_percent": 12.5, "context_tokens": 1000,
                "context_window": 8000, "user_messages": 2, "assistant_messages": 2,
                "tool_calls": 1, "total_messages": 6})
        );
    }

    #[test]
    fn a_null_percent_gives_no_percent() {
        let data = json!({"tokens": {"total": 1},
            "contextUsage": {"tokens": null, "contextWindow": 8000, "percent": null}});
        let event = stats_event(&data).unwrap();
        assert!(event.get("context_percent").is_none());
        assert!(event.get("context_tokens").is_none());
        assert_eq!(event["context_window"], 8000);
    }

    #[test]
    fn no_object_gives_no_event() {
        assert!(stats_event(&Value::Null).is_none());
    }
}
