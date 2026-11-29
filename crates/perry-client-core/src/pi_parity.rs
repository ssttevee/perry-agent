//! The pi parity state of a session (design-v4 section 7.1).
//!
//! [`ParityView`] holds what the UI shows next to the transcript: the stats, the compaction and
//! retry status, the live output of a user bash command, the extension status entries and
//! widgets, the notices and the extension errors. [`ParityView::apply`] reads the pi events
//! that carry this state. The module also decodes the three transcript message types that
//! `pi-codes` does not know: `custom`, `compactionSummary` and `branchSummary`.

use std::collections::BTreeMap;

use perry_protocol::SessionStats;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::{Message, content_text};

/// The most notices and extension errors that a view keeps.
const KEEP_LIMIT: usize = 20;

/// Where an extension widget shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetPlacement {
    #[default]
    AboveEditor,
    BelowEditor,
}

/// A widget that an extension set (`setWidget`): lines of text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Widget {
    pub lines: Vec<String>,
    pub placement: WidgetPlacement,
}

/// The state of an automatic retry (`auto_retry_start`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryState {
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_ms: u64,
    pub error_message: String,
}

/// The output so far of a user bash command that runs now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LiveBash {
    pub id: Option<String>,
    pub output: String,
}

/// The level of a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    #[default]
    Info,
    Warning,
    Error,
}

/// A `notify` request of an extension. The UI shows it once. `seq` is the event number: the UI
/// remembers the last `seq` that it showed, because a replay brings the same notice again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub seq: u64,
    pub message: String,
    pub level: NoticeLevel,
}

/// A `set_editor_text` request: the UI puts `text` into the prompt box. `seq` works like for a
/// notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorRequest {
    pub seq: u64,
    pub text: String,
}

/// An `extension_error` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionError {
    pub seq: u64,
    pub extension_path: String,
    pub event: String,
    pub error: String,
}

/// The pi parity state of one session.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ParityView {
    /// The stats after the last settled turn. `None` until the first one.
    #[serde(default)]
    pub stats: Option<SessionStats>,
    /// The reason of a compaction that runs now (`manual`, `threshold`, `overflow`).
    #[serde(default)]
    pub compacting: Option<String>,
    /// An automatic retry that waits or runs now.
    #[serde(default)]
    pub retry: Option<RetryState>,
    /// A user bash command that runs now.
    #[serde(default)]
    pub bash: Option<LiveBash>,
    /// The ID of the last user bash command that ended. A late update event of it is ignored,
    /// so that it does not start a live row that never ends.
    #[serde(default)]
    pub bash_done_id: Option<String>,
    /// The last user bash command ended, and no new one started. An update event without an ID
    /// is late then, and is ignored.
    #[serde(default)]
    pub bash_closed: bool,
    /// How many bash messages came as events. The store compares it before and after a bash
    /// request, to know whether pi sent the message.
    #[serde(default)]
    pub bash_events: u64,
    /// The status entries of the extensions (`setStatus`), by key.
    #[serde(default)]
    pub statuses: BTreeMap<String, String>,
    /// The widgets of the extensions (`setWidget`), by key.
    #[serde(default)]
    pub widgets: BTreeMap<String, Widget>,
    #[serde(default)]
    pub notices: Vec<Notice>,
    #[serde(default)]
    pub editor_request: Option<EditorRequest>,
    #[serde(default)]
    pub errors: Vec<ExtensionError>,
    /// The name that pi gave the session (`session_info_changed`).
    #[serde(default)]
    pub session_name: Option<String>,
    /// The title that an extension set (`setTitle`). The UI can ignore it.
    #[serde(default)]
    pub extension_title: Option<String>,
}

/// What [`ParityView::apply`] found.
#[derive(Debug, Default)]
pub struct Applied {
    /// The event is a parity event. `false`: the caller keeps it as an unknown event.
    pub handled: bool,
    /// A transcript message that the event adds (the summary of a compaction).
    pub message: Option<Message>,
}

fn text_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn push_capped<T>(list: &mut Vec<T>, item: T) {
    if list.len() >= KEEP_LIMIT {
        list.remove(0);
    }
    list.push(item);
}

impl ParityView {
    /// The process of the session stopped or restarted. The extension state belongs to the
    /// process, so it is gone.
    /// The user bash command ended (the answer of the request or the final message).
    pub fn end_bash(&mut self) {
        if let Some(id) = self.bash.take().and_then(|b| b.id) {
            self.bash_done_id = Some(id);
        }
        self.bash_closed = true;
    }

    /// A new user bash command starts (the request goes out).
    pub fn begin_bash(&mut self) {
        self.bash_closed = false;
        self.bash_done_id = None;
    }

    pub fn process_ended(&mut self) {
        self.statuses.clear();
        self.widgets.clear();
        self.compacting = None;
        self.retry = None;
        self.bash = None;
    }

    /// Read one raw pi event. `seq` is its sequence number.
    pub fn apply(&mut self, seq: u64, raw: &Value) -> Applied {
        let mut applied = Applied {
            handled: true,
            message: None,
        };
        match text_of(raw, "type").unwrap_or_default() {
            "stats" => match serde_json::from_value::<SessionStats>(raw.clone()) {
                Ok(stats) => self.stats = Some(stats),
                Err(_) => applied.handled = false,
            },
            "compaction_start" => {
                self.compacting = Some(text_of(raw, "reason").unwrap_or("manual").to_owned());
            }
            "compaction_end" => {
                self.compacting = None;
                applied.message = compaction_message(raw);
            }
            "auto_retry_start" => {
                let n = |k: &str| raw.get(k).and_then(Value::as_u64).unwrap_or(0);
                self.retry = Some(RetryState {
                    attempt: u32::try_from(n("attempt")).unwrap_or(u32::MAX),
                    max_attempts: u32::try_from(n("maxAttempts")).unwrap_or(u32::MAX),
                    delay_ms: n("delayMs"),
                    error_message: text_of(raw, "errorMessage").unwrap_or_default().to_owned(),
                });
            }
            "auto_retry_end" => self.retry = None,
            "bash_execution_update" => {
                let delta = text_of(raw, "delta").unwrap_or_default();
                let id = text_of(raw, "id").map(str::to_owned);
                // A late update of a command that ended does not start a live row again.
                if self.bash_closed && (id.is_none() || id == self.bash_done_id) {
                    return applied;
                }
                self.bash_closed = false;
                let live = self.bash.get_or_insert_with(LiveBash::default);
                if live.id.is_some() && id.is_some() && live.id != id {
                    // Another command started.
                    *live = LiveBash::default();
                }
                if id.is_some() {
                    live.id = id;
                }
                live.output.push_str(delta);
            }
            "extension_error" => push_capped(
                &mut self.errors,
                ExtensionError {
                    seq,
                    extension_path: text_of(raw, "extensionPath").unwrap_or_default().to_owned(),
                    event: text_of(raw, "event").unwrap_or_default().to_owned(),
                    error: text_of(raw, "error").unwrap_or_default().to_owned(),
                },
            ),
            "session_info_changed" => {
                self.session_name = text_of(raw, "name").map(str::to_owned);
            }
            "perry_session_stopped" | "perry_session_reloaded" => self.process_ended(),
            "extension_ui_request" => applied.handled = self.apply_ui_request(seq, raw),
            _ => applied.handled = false,
        }
        applied
    }

    /// The fire-and-forget requests. A dialog request is not handled here.
    fn apply_ui_request(&mut self, seq: u64, raw: &Value) -> bool {
        match text_of(raw, "method").unwrap_or_default() {
            "notify" => {
                let level = match text_of(raw, "notifyType") {
                    Some("warning") => NoticeLevel::Warning,
                    Some("error") => NoticeLevel::Error,
                    _ => NoticeLevel::Info,
                };
                push_capped(
                    &mut self.notices,
                    Notice {
                        seq,
                        message: text_of(raw, "message").unwrap_or_default().to_owned(),
                        level,
                    },
                );
            }
            "setStatus" => {
                let Some(key) = text_of(raw, "statusKey") else {
                    return true;
                };
                match text_of(raw, "statusText") {
                    Some(text) => {
                        self.statuses.insert(key.to_owned(), text.to_owned());
                    }
                    None => {
                        self.statuses.remove(key);
                    }
                }
            }
            "setWidget" => {
                let Some(key) = text_of(raw, "widgetKey") else {
                    return true;
                };
                match raw.get("widgetLines").and_then(Value::as_array) {
                    Some(lines) => {
                        let placement = match text_of(raw, "widgetPlacement") {
                            Some("belowEditor") => WidgetPlacement::BelowEditor,
                            _ => WidgetPlacement::AboveEditor,
                        };
                        self.widgets.insert(
                            key.to_owned(),
                            Widget {
                                lines: lines
                                    .iter()
                                    .filter_map(|l| l.as_str().map(str::to_owned))
                                    .collect(),
                                placement,
                            },
                        );
                    }
                    None => {
                        self.widgets.remove(key);
                    }
                }
            }
            "setTitle" => {
                self.extension_title = text_of(raw, "title").map(str::to_owned);
            }
            "set_editor_text" => {
                self.editor_request = Some(EditorRequest {
                    seq,
                    text: text_of(raw, "text").unwrap_or_default().to_owned(),
                });
            }
            _ => return false,
        }
        true
    }
}

/// The summary message of a `compaction_end` event. An aborted compaction has none.
fn compaction_message(raw: &Value) -> Option<Message> {
    if raw.get("aborted").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let result = raw.get("result")?;
    Some(Message::CompactionSummary {
        summary: text_of(result, "summary")?.to_owned(),
        tokens_before: result
            .get("tokensBefore")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        timestamp: 0.0,
    })
}

/// The `timestamp` of a message (a number in ms) or of an entry (RFC 3339 text), in ms.
fn timestamp_of(v: &Value) -> f64 {
    match v.get("timestamp") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => parse_rfc3339_ms(s).unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Parse `YYYY-MM-DDTHH:MM:SS[.fff]Z` (or a `+00:00` end) to ms since the epoch.
fn parse_rfc3339_ms(text: &str) -> Option<f64> {
    let text = text
        .strip_suffix('Z')
        .or_else(|| text.strip_suffix("+00:00"))?;
    let (date, time) = text.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let (clock, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = clock.split(':');
    let (h, mi, s): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    let ms: i64 = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().take(3).collect();
        let value: i64 = digits.parse().ok()?;
        value * 10_i64.pow(3 - u32::try_from(digits.len()).ok()?)
    };
    // Days from the civil date (the algorithm of Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86_400 + h * 3_600 + mi * 60 + s) * 1_000 + ms) as f64)
}

fn custom_message(v: &Value) -> Message {
    Message::Custom {
        custom_type: text_of(v, "customType").unwrap_or_default().to_owned(),
        text: v.get("content").map(content_text).unwrap_or_default(),
        display: v.get("display").and_then(Value::as_bool).unwrap_or(true),
        details: v.get("details").filter(|d| !d.is_null()).cloned(),
        timestamp: timestamp_of(v),
    }
}

fn compaction_summary(v: &Value) -> Option<Message> {
    Some(Message::CompactionSummary {
        summary: text_of(v, "summary")?.to_owned(),
        tokens_before: v.get("tokensBefore").and_then(Value::as_u64).unwrap_or(0),
        timestamp: timestamp_of(v),
    })
}

fn branch_summary(v: &Value) -> Option<Message> {
    Some(Message::BranchSummary {
        summary: text_of(v, "summary")?.to_owned(),
        from_id: text_of(v, "fromId").map(str::to_owned),
        timestamp: timestamp_of(v),
    })
}

/// Decode a raw pi message with the role `custom`, `compactionSummary` or `branchSummary`.
/// Other roles give `None`: `pi-codes` decodes them.
pub fn message_from_raw(raw: &Value) -> Option<Message> {
    match text_of(raw, "role")? {
        "custom" => Some(custom_message(raw)),
        "compactionSummary" => compaction_summary(raw),
        "branchSummary" => branch_summary(raw),
        _ => None,
    }
}

/// Decode a raw session entry of the type `custom_message`, `compaction` or `branch_summary`.
/// An entry of the type `message` with one of the three roles also works. Other entries give
/// `None`.
pub fn message_from_entry(entry: &Value) -> Option<Message> {
    match text_of(entry, "type")? {
        "custom_message" => Some(custom_message(entry)),
        "compaction" => compaction_summary(entry),
        "branch_summary" => branch_summary(entry),
        "message" => entry.get("message").and_then(message_from_raw),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rfc3339_to_ms() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(
            parse_rfc3339_ms("2024-12-03T14:10:00.000Z"),
            Some(1_733_235_000_000.0)
        );
        assert_eq!(
            parse_rfc3339_ms("2024-12-03T14:10:00.5Z"),
            Some(1_733_235_000_500.0)
        );
        assert_eq!(parse_rfc3339_ms("nope"), None);
    }

    #[test]
    fn decodes_the_three_roles() {
        let custom = json!({"role": "custom", "customType": "note", "content": "hi",
            "display": false, "details": {"a": 1}, "timestamp": 5.0});
        assert_eq!(
            message_from_raw(&custom),
            Some(Message::Custom {
                custom_type: "note".into(),
                text: "hi".into(),
                display: false,
                details: Some(json!({"a": 1})),
                timestamp: 5.0,
            })
        );
        let compaction = json!({"role": "compactionSummary", "summary": "s", "tokensBefore": 9,
            "timestamp": 6.0});
        assert_eq!(
            message_from_raw(&compaction),
            Some(Message::CompactionSummary {
                summary: "s".into(),
                tokens_before: 9,
                timestamp: 6.0
            })
        );
        let branch = json!({"role": "branchSummary", "summary": "b", "fromId": null,
            "timestamp": 7.0});
        assert_eq!(
            message_from_raw(&branch),
            Some(Message::BranchSummary {
                summary: "b".into(),
                from_id: None,
                timestamp: 7.0
            })
        );
        assert_eq!(message_from_raw(&json!({"role": "user"})), None);
    }

    #[test]
    fn display_defaults_to_true_and_blocks_join() {
        let raw = json!({"role": "custom", "customType": "x",
            "content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]});
        let Some(Message::Custom { text, display, .. }) = message_from_raw(&raw) else {
            panic!()
        };
        assert_eq!(text, "a\nb");
        assert!(display);
    }

    #[test]
    fn decodes_the_entry_types() {
        let entry = json!({"type": "custom_message", "customType": "x", "content": "c",
            "display": true, "timestamp": "2024-12-03T14:10:00.000Z"});
        assert!(matches!(
            message_from_entry(&entry),
            Some(Message::Custom { timestamp, .. }) if timestamp == 1_733_235_000_000.0
        ));
        let entry = json!({"type": "compaction", "summary": "s", "tokensBefore": 3,
            "firstKeptEntryId": "e"});
        assert!(matches!(
            message_from_entry(&entry),
            Some(Message::CompactionSummary {
                tokens_before: 3,
                ..
            })
        ));
        let entry = json!({"type": "branch_summary", "summary": "s", "fromId": "f"});
        assert!(matches!(
            message_from_entry(&entry),
            Some(Message::BranchSummary {
                from_id: Some(_),
                ..
            })
        ));
        assert_eq!(message_from_entry(&json!({"type": "label"})), None);
    }
}
