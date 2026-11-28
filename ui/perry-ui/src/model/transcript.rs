//! The rows of the message list, built from a [`SessionView`] of the client core.
//!
//! A tool call and its result are one row. Streaming blocks come last. Each text block has a
//! number, so a selection can span rows (see `selection`).

use super::markdown;
use perry_client_core::SessionView;
use perry_client_core::session::{Block, Message, ToolStatus};
use serde_json::Value;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Tool output longer than this (in bytes) is cut for display.
const OUTPUT_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    /// No result yet and no live execution.
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    User {
        text: String,
    },
    Assistant {
        blocks: Vec<markdown::Block>,
        /// The agent still writes this text.
        live: bool,
    },
    Thinking {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        summary: String,
        args: String,
        state: ToolState,
        output: String,
    },
    Bash {
        command: String,
        output: String,
        exit_code: Option<i64>,
    },
    Note {
        text: String,
    },
}

impl Row {
    /// The selectable text blocks of this row, in order.
    pub fn text_blocks(&self) -> Vec<&str> {
        match self {
            Row::User { text } => vec![text.as_str()],
            Row::Assistant { blocks, .. } => blocks.iter().map(|b| b.plain()).collect(),
            Row::Thinking { text } => vec![text.as_str()],
            _ => vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Transcript {
    pub rows: Vec<Row>,
    /// The number of the first text block of each row.
    pub block_start: Vec<usize>,
    /// All text blocks, in order.
    pub blocks: Vec<String>,
}

impl Transcript {
    pub fn from_rows(rows: Vec<Row>) -> Self {
        let mut block_start = Vec::with_capacity(rows.len());
        let mut blocks = Vec::new();
        for row in &rows {
            block_start.push(blocks.len());
            blocks.extend(row.text_blocks().into_iter().map(str::to_owned));
        }
        Self {
            rows,
            block_start,
            blocks,
        }
    }

    pub fn build(view: &SessionView) -> Self {
        Self::build_with(view, &mut MarkdownCache::default())
    }

    /// Build with a cache, so text that did not change is not parsed again.
    pub fn build_with(view: &SessionView, cache: &mut MarkdownCache) -> Self {
        Self::from_rows(build_rows(view, cache))
    }
}

/// Parsed markdown by text. A stream parses only the text that changed.
#[derive(Default)]
pub struct MarkdownCache {
    parsed: HashMap<u64, Vec<markdown::Block>>,
}

impl MarkdownCache {
    const LIMIT: usize = 4096;

    pub fn parse(&mut self, text: &str) -> Vec<markdown::Block> {
        let mut h = DefaultHasher::new();
        text.hash(&mut h);
        let key = h.finish();
        if let Some(blocks) = self.parsed.get(&key) {
            return blocks.clone();
        }
        if self.parsed.len() >= Self::LIMIT {
            self.parsed.clear();
        }
        let blocks = markdown::parse(text);
        self.parsed.insert(key, blocks.clone());
        blocks
    }
}

/// Text of a tool output value.
pub fn output_text(value: &Value) -> String {
    let text = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(o) => match o.get("content").and_then(Value::as_array) {
            Some(parts) => parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            None => serde_json::to_string_pretty(value).unwrap_or_default(),
        },
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    truncate(text, OUTPUT_LIMIT)
}

fn truncate(mut s: String, limit: usize) -> String {
    if s.len() > limit {
        let mut cut = limit;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n… (output cut)");
    }
    s
}

/// A one line summary of the arguments of a tool call.
pub fn args_summary(name: &str, args: &Value) -> String {
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| args.get(*k).and_then(Value::as_str))
            .map(str::to_owned)
    };
    let text = pick(&["command", "path", "file_path", "pattern", "query", "url"])
        .or_else(|| {
            args.as_object()
                .and_then(|o| o.values().find_map(|v| v.as_str().map(str::to_owned)))
        })
        .unwrap_or_else(|| name.to_owned());
    let line = text.lines().next().unwrap_or("");
    let mut out: String = line.chars().take(100).collect();
    if line.chars().count() > 100 {
        out.push('…');
    }
    out
}

fn build_rows(view: &SessionView, md: &mut MarkdownCache) -> Vec<Row> {
    // Results that arrived as messages, by tool call ID.
    let mut results: HashMap<&str, (&str, bool)> = HashMap::new();
    for m in &view.messages {
        if let Message::ToolResult {
            tool_call_id,
            text,
            is_error,
            ..
        } = m
        {
            results.insert(tool_call_id.as_str(), (text.as_str(), *is_error));
        }
    }
    let mut seen_calls: Vec<&str> = Vec::new();
    let mut rows = Vec::new();
    let tool_row = |id: &str, name: &str, args: &Value| {
        let (state, output) = match view.tools.get(id) {
            Some(t) => (
                match t.status {
                    ToolStatus::Running => ToolState::Running,
                    ToolStatus::Done => ToolState::Done,
                    ToolStatus::Failed => ToolState::Failed,
                },
                output_text(&t.output),
            ),
            None => match results.get(id) {
                Some((text, err)) => (
                    if *err {
                        ToolState::Failed
                    } else {
                        ToolState::Done
                    },
                    truncate((*text).to_owned(), OUTPUT_LIMIT),
                ),
                None => (ToolState::Pending, String::new()),
            },
        };
        // The live tool state can lag behind a result message that holds the full text.
        let output = match (output.is_empty(), results.get(id)) {
            (true, Some((text, _))) => truncate((*text).to_owned(), OUTPUT_LIMIT),
            _ => output,
        };
        Row::Tool {
            id: id.to_owned(),
            name: name.to_owned(),
            summary: args_summary(name, args),
            args: serde_json::to_string_pretty(args).unwrap_or_default(),
            state,
            output,
        }
    };
    for m in &view.messages {
        match m {
            Message::User { text, .. } => rows.push(Row::User { text: text.clone() }),
            Message::Assistant { blocks, .. } => {
                for b in blocks {
                    match b {
                        Block::Text { text } if !text.trim().is_empty() => {
                            rows.push(Row::Assistant {
                                blocks: md.parse(text),
                                live: false,
                            })
                        }
                        Block::Text { .. } => {}
                        Block::Thinking { text } if !text.trim().is_empty() => {
                            rows.push(Row::Thinking { text: text.clone() })
                        }
                        Block::Thinking { .. } => {}
                        Block::ToolCall {
                            id,
                            name,
                            arguments,
                        } => {
                            seen_calls.push(id);
                            rows.push(tool_row(id, name, arguments));
                        }
                        Block::Image { mime_type } => rows.push(Row::Note {
                            text: format!("[image: {mime_type}]"),
                        }),
                    }
                }
            }
            Message::ToolResult {
                tool_call_id,
                tool_name,
                is_error,
                text,
                ..
            } => {
                // A result with no call in the transcript gets its own row.
                if !seen_calls.contains(&tool_call_id.as_str()) {
                    rows.push(Row::Tool {
                        id: tool_call_id.clone(),
                        name: tool_name.clone(),
                        summary: tool_name.clone(),
                        args: String::new(),
                        state: if *is_error {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        },
                        output: truncate(text.clone(), OUTPUT_LIMIT),
                    });
                }
            }
            Message::Bash {
                command,
                output,
                exit_code,
                ..
            } => rows.push(Row::Bash {
                command: command.clone(),
                output: truncate(output.clone(), OUTPUT_LIMIT),
                exit_code: *exit_code,
            }),
        }
    }
    if let Some(streaming) = &view.streaming {
        for b in streaming {
            match b {
                Block::Text { text } if !text.is_empty() => rows.push(Row::Assistant {
                    blocks: md.parse(text),
                    live: true,
                }),
                Block::Thinking { text } if !text.is_empty() => {
                    rows.push(Row::Thinking { text: text.clone() })
                }
                Block::ToolCall {
                    id,
                    name,
                    arguments,
                } => rows.push(tool_row(id, name, arguments)),
                _ => {}
            }
        }
    }
    rows
}

/// What changed between two row lists: replace `removed` old rows at `start` by `inserted`
/// new rows. The common first and last rows stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowDiff {
    pub start: usize,
    pub removed: usize,
    pub inserted: usize,
}

impl RowDiff {
    pub fn is_empty(&self) -> bool {
        self.removed == 0 && self.inserted == 0
    }
}

pub fn diff(old: &[Row], new: &[Row]) -> RowDiff {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    RowDiff {
        start: prefix,
        removed: old.len() - prefix - suffix,
        inserted: new.len() - prefix - suffix,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_client_core::session::ToolExecution;
    use serde_json::json;

    fn user(t: &str) -> Message {
        Message::User {
            text: t.into(),
            timestamp: 1.0,
        }
    }

    fn assistant(blocks: Vec<Block>) -> Message {
        Message::Assistant {
            blocks,
            model: "m".into(),
            stop_reason: "stop".into(),
            timestamp: 2.0,
        }
    }

    fn call(id: &str) -> Block {
        Block::ToolCall {
            id: id.into(),
            name: "bash".into(),
            arguments: json!({"command": "ls -la\nmore"}),
        }
    }

    #[test]
    fn tool_call_and_result_make_one_row() {
        let view = SessionView {
            messages: vec![
                user("hi"),
                assistant(vec![
                    Block::Text {
                        text: "Let me look.".into(),
                    },
                    call("c1"),
                ]),
                Message::ToolResult {
                    tool_call_id: "c1".into(),
                    tool_name: "bash".into(),
                    text: "file.txt".into(),
                    is_error: false,
                    timestamp: 3.0,
                },
            ],
            ..Default::default()
        };
        let t = Transcript::build(&view);
        assert_eq!(t.rows.len(), 3);
        let Row::Tool {
            summary,
            state,
            output,
            ..
        } = &t.rows[2]
        else {
            panic!()
        };
        assert_eq!(summary, "ls -la");
        assert_eq!(*state, ToolState::Done);
        assert_eq!(output, "file.txt");
    }

    #[test]
    fn live_tool_state_wins_and_streaming_comes_last() {
        let mut view = SessionView {
            messages: vec![assistant(vec![call("c1")])],
            streaming: Some(vec![Block::Text {
                text: "partial `co".into(),
            }]),
            ..Default::default()
        };
        view.tools.insert(
            "c1".into(),
            ToolExecution {
                name: "bash".into(),
                args: json!({}),
                status: ToolStatus::Running,
                output: json!("so far"),
                parent: None,
            },
        );
        let t = Transcript::build(&view);
        assert!(
            matches!(&t.rows[0], Row::Tool { state: ToolState::Running, output, .. } if output == "so far")
        );
        assert!(matches!(&t.rows[1], Row::Assistant { live: true, .. }));
        // Text blocks are numbered in order.
        assert_eq!(t.blocks, vec!["partial `co".to_owned()]);
        assert_eq!(t.block_start, vec![0, 0]);
    }

    #[test]
    fn an_orphan_result_gets_a_row_and_a_call_without_result_is_pending() {
        let view = SessionView {
            messages: vec![
                Message::ToolResult {
                    tool_call_id: "x".into(),
                    tool_name: "read".into(),
                    text: "t".into(),
                    is_error: true,
                    timestamp: 0.0,
                },
                assistant(vec![call("c9")]),
            ],
            ..Default::default()
        };
        let t = Transcript::build(&view);
        assert!(matches!(
            &t.rows[0],
            Row::Tool {
                state: ToolState::Failed,
                ..
            }
        ));
        assert!(matches!(
            &t.rows[1],
            Row::Tool {
                state: ToolState::Pending,
                ..
            }
        ));
    }

    #[test]
    fn long_output_is_cut_at_a_char_boundary() {
        let s = output_text(&json!("é".repeat(OUTPUT_LIMIT)));
        assert!(s.ends_with("(output cut)"));
        assert!(s.len() < OUTPUT_LIMIT + 40);
        assert_eq!(
            output_text(
                &json!({"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]})
            ),
            "a\nb"
        );
    }

    #[test]
    fn diff_finds_the_changed_middle() {
        let r = |t: &str| Row::Note { text: t.into() };
        let old = vec![r("a"), r("b"), r("c")];
        assert!(diff(&old, &old).is_empty());
        assert_eq!(
            diff(&old, &[r("a"), r("b"), r("c"), r("d")]),
            RowDiff {
                start: 3,
                removed: 0,
                inserted: 1
            }
        );
        assert_eq!(
            diff(&old, &[r("a"), r("B"), r("c")]),
            RowDiff {
                start: 1,
                removed: 1,
                inserted: 1
            }
        );
        assert_eq!(
            diff(&old, &[]),
            RowDiff {
                start: 0,
                removed: 3,
                inserted: 0
            }
        );
        assert_eq!(
            diff(&[], &old),
            RowDiff {
                start: 0,
                removed: 0,
                inserted: 3
            }
        );
        assert_eq!(
            diff(&[r("a"), r("a")], &[r("a")]),
            RowDiff {
                start: 1,
                removed: 1,
                inserted: 0
            }
        );
    }

    #[test]
    fn selection_blocks_follow_row_order() {
        let t = Transcript::from_rows(vec![
            Row::User { text: "q".into() },
            Row::Note { text: "n".into() },
            Row::Assistant {
                blocks: markdown::parse("p1\n\n```\ncode\n```"),
                live: false,
            },
        ]);
        assert_eq!(t.blocks, vec!["q", "p1", "code"]);
        assert_eq!(t.block_start, vec![0, 1, 1]);
    }
}
