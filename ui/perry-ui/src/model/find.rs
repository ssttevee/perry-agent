//! Find in a transcript (WI-076, design-v5 section 9). The search runs on the text that the
//! view shows now.
//!
//! Rule for collapsed rows: a match in a collapsed row is **not** counted. A work log, a tool
//! row, a thinking row or a side chat row counts only when the user has opened it. The view
//! computes the matches again when the user opens or closes a row. So "3 of 12" always counts
//! what the user can see. The search never opens a row by itself.

use super::transcript::{Row, ToolRow, Transcript, WorkItem};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// The text that holds a match.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    /// A selectable text block of the transcript (`Transcript::blocks`).
    Block(usize),
    /// The arguments of the tool row with this id.
    ToolArgs(String),
    /// The output of the tool row with this id.
    ToolOutput(String),
    /// One line of the diff of the tool row with this id.
    ToolDiff(String, usize),
    /// The text of the thinking row with this id.
    Thinking(String),
}

/// One match: the row, the text and the byte range in that text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub row: usize,
    pub target: Target,
    pub range: Range<usize>,
}

/// The ranges of `query` in `text`, with no case rules. Ranges are byte ranges in `text` and do
/// not overlap. An empty query gives none.
pub fn find_in_text(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = fold(query);
    if needle.is_empty() {
        return Vec::new();
    }
    // `folded` is the lower case text. `owner[i]` is the start of the original character
    // that made byte `i` of `folded`.
    let mut folded = String::with_capacity(text.len());
    let mut owner: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (start, c) in text.char_indices() {
        let end = start + c.len_utf8();
        for l in c.to_lowercase() {
            let before = folded.len();
            folded.push(l);
            owner.extend(std::iter::repeat_n((start, end), folded.len() - before));
        }
    }
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut from = 0;
    while let Some(found) = folded[from..].find(&needle) {
        let at = from + found;
        let end = at + needle.len();
        let range = owner[at].0..owner[end - 1].1;
        // A fold can make two matches map to one character. Keep the first.
        if out.last().is_none_or(|last| last.end <= range.start) {
            out.push(range);
        }
        from = end;
    }
    out
}

fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// All matches of `query`, in transcript order. `expanded` is the set of open rows
/// (`SessionPane::expanded`).
///
/// `user_len` maps a user row to the length (in bytes) of the part of its text that the view
/// shows. A user message with files has a block at its end that the view cuts. Other rows show
/// all text.
pub fn find_matches(
    transcript: &Transcript,
    expanded: &HashSet<String>,
    user_len: &HashMap<usize, usize>,
    query: &str,
) -> Vec<Match> {
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    for (ix, row) in transcript.rows.iter().enumerate() {
        let first = transcript.block_start.get(ix).copied().unwrap_or(0);
        let blocks = |count: usize, out: &mut Vec<Match>| {
            for b in first..first + count {
                let Some(text) = transcript.blocks.get(b) else {
                    break;
                };
                for range in find_in_text(text, query) {
                    out.push(Match {
                        row: ix,
                        target: Target::Block(b),
                        range,
                    });
                }
            }
        };
        match row {
            Row::User { .. } => {
                blocks(1, &mut out);
                if let Some(len) = user_len.get(&ix) {
                    out.retain(|m| m.row != ix || m.range.end <= *len);
                }
            }
            Row::Assistant { .. } => blocks(row.text_blocks().len(), &mut out),
            Row::Custom {
                id, custom_type, ..
            } => {
                let shown = match custom_type.as_str() {
                    // This row shows chips, not text.
                    "perry-thread-links" => false,
                    // These rows show their text only when they are open.
                    "perry-side-chat-context" | "perry-merge-back" => expanded.contains(id),
                    _ => true,
                };
                if shown {
                    blocks(row.text_blocks().len(), &mut out);
                }
            }
            Row::Work { id, items, .. } if expanded.contains(id) => {
                for item in items {
                    match item {
                        WorkItem::Thinking { id, text } if expanded.contains(id) => {
                            push(&mut out, ix, Target::Thinking(id.clone()), text, query);
                        }
                        WorkItem::Tool(tool) if expanded.contains(&tool.id) => {
                            tool_matches(&mut out, ix, tool, query);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn push(out: &mut Vec<Match>, row: usize, target: Target, text: &str, query: &str) {
    for range in find_in_text(text, query) {
        out.push(Match {
            row,
            target: target.clone(),
            range,
        });
    }
}

/// The matches in the open body of a tool row. The view draws the arguments only when the tool
/// has no diff and the arguments are not empty, and the output only when it has no diff.
fn tool_matches(out: &mut Vec<Match>, row: usize, tool: &ToolRow, query: &str) {
    if let Some(diff) = &tool.diff {
        for (n, line) in diff.iter().enumerate() {
            push(
                out,
                row,
                Target::ToolDiff(tool.id.clone(), n),
                &line.text,
                query,
            );
        }
        return;
    }
    if !tool.args.is_empty() && tool.args != "{}" {
        push(
            out,
            row,
            Target::ToolArgs(tool.id.clone()),
            &tool.args,
            query,
        );
    }
    push(
        out,
        row,
        Target::ToolOutput(tool.id.clone()),
        &tool.output,
        query,
    );
}

/// The index after `current`, or before it with `backwards`. It wraps at both ends. `None`
/// when there is no match.
pub fn step(current: Option<usize>, count: usize, backwards: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match (current, backwards) {
        (None, false) => 0,
        (None, true) => count - 1,
        (Some(c), false) => (c + 1) % count,
        (Some(c), true) => (c + count - 1) % count,
    })
}

/// "3 of 12", or "0 of 0".
pub fn counter(current: Option<usize>, count: usize) -> String {
    format!("{} of {count}", current.map_or(0, |c| c + 1).min(count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::transcript::{Row, ToolState, WorkKind};

    fn user(text: &str) -> Row {
        Row::User {
            text: text.to_owned(),
            images: vec![],
            time: None,
            entry_id: None,
        }
    }

    fn tool(id: &str, args: &str, output: &str) -> ToolRow {
        ToolRow {
            id: id.to_owned(),
            name: "bash".to_owned(),
            summary: String::new(),
            args: args.to_owned(),
            state: ToolState::Done,
            output: output.to_owned(),
            diff: None,
            delegate: None,
            run_on: None,
        }
    }

    fn work(id: &str, items: Vec<WorkItem>) -> Row {
        Row::Work {
            id: id.to_owned(),
            kind: WorkKind::Fold,
            label: "Worked".to_owned(),
            running: false,
            items,
        }
    }

    #[test]
    fn the_search_ignores_case() {
        assert_eq!(
            find_in_text("Hello hello HELLO", "HeLLo"),
            vec![0..5, 6..11, 12..17]
        );
    }

    #[test]
    fn an_empty_query_finds_nothing() {
        assert!(find_in_text("abc", "").is_empty());
        assert!(
            find_matches(
                &Transcript::from_rows(vec![user("abc")]),
                &HashSet::new(),
                &HashMap::new(),
                ""
            )
            .is_empty()
        );
    }

    #[test]
    fn text_that_the_view_cuts_is_not_searched() {
        let t = Transcript::from_rows(vec![user("see ab\n\nAttached files:\n- ab.txt")]);
        let all = find_matches(&t, &HashSet::new(), &HashMap::new(), "ab");
        assert_eq!(all.len(), 2);
        let shown = HashMap::from([(0, 6)]);
        assert_eq!(find_matches(&t, &HashSet::new(), &shown, "ab").len(), 1);
    }

    #[test]
    fn matches_do_not_overlap() {
        assert_eq!(find_in_text("aaaa", "aa"), vec![0..2, 2..4]);
    }

    #[test]
    fn ranges_are_byte_ranges_after_multibyte_text() {
        let text = "é日 ab";
        let r = find_in_text(text, "AB");
        assert_eq!(&text[r[0].clone()], "ab");
    }

    #[test]
    fn a_character_that_changes_length_when_it_folds_maps_back() {
        // "İ" lower cases to two characters.
        let text = "xİy";
        let r = find_in_text(text, "y");
        assert_eq!(&text[r[0].clone()], "y");
        let r = find_in_text(text, "İ");
        assert_eq!(&text[r[0].clone()], "İ");
    }

    #[test]
    fn one_message_can_have_many_matches() {
        let t = Transcript::from_rows(vec![user("ab ab ab"), user("none"), user("AB")]);
        let m = find_matches(&t, &HashSet::new(), &HashMap::new(), "ab");
        assert_eq!(m.len(), 4);
        assert_eq!(
            m.iter().map(|m| m.row).collect::<Vec<_>>(),
            vec![0, 0, 0, 2]
        );
        assert_eq!(m[3].target, Target::Block(2));
    }

    #[test]
    fn matches_in_a_collapsed_tool_row_are_not_counted_until_it_opens() {
        let t = Transcript::from_rows(vec![work(
            "turn:1",
            vec![WorkItem::Tool(tool(
                "t1",
                "{\"cmd\":\"ls\"}",
                "needle here",
            ))],
        )]);
        let mut open = HashSet::new();
        assert!(find_matches(&t, &open, &HashMap::new(), "needle").is_empty());
        // The work log is open, the tool row is not.
        open.insert("turn:1".to_owned());
        assert!(find_matches(&t, &open, &HashMap::new(), "needle").is_empty());
        open.insert("t1".to_owned());
        let m = find_matches(&t, &open, &HashMap::new(), "needle");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].target, Target::ToolOutput("t1".to_owned()));
        assert_eq!(
            find_matches(&t, &open, &HashMap::new(), "cmd")[0].target,
            Target::ToolArgs("t1".to_owned())
        );
    }

    #[test]
    fn the_lines_of_an_open_diff_are_searched() {
        use crate::model::transcript::{DiffKind, DiffLine};
        let mut edit = tool("t1", "{}", "");
        edit.diff = Some(vec![
            DiffLine {
                kind: DiffKind::Removed,
                text: "-let old = 1;".to_owned(),
            },
            DiffLine {
                kind: DiffKind::Added,
                text: "+let new = 1;".to_owned(),
            },
        ]);
        let t = Transcript::from_rows(vec![work("turn:1", vec![WorkItem::Tool(edit)])]);
        let open: HashSet<String> = ["turn:1".to_owned(), "t1".to_owned()].into();
        let m = find_matches(&t, &open, &HashMap::new(), "let");
        assert_eq!(m.len(), 2);
        assert_eq!(m[1].target, Target::ToolDiff("t1".to_owned(), 1));
    }

    #[test]
    fn an_open_thinking_row_is_searched() {
        let t = Transcript::from_rows(vec![work(
            "turn:1",
            vec![WorkItem::Thinking {
                id: "th1".to_owned(),
                text: "deep thought".to_owned(),
            }],
        )]);
        let mut open: HashSet<String> = ["turn:1".to_owned()].into();
        assert!(find_matches(&t, &open, &HashMap::new(), "thought").is_empty());
        open.insert("th1".to_owned());
        assert_eq!(find_matches(&t, &open, &HashMap::new(), "thought").len(), 1);
    }

    #[test]
    fn the_links_row_has_no_text_matches() {
        let t = Transcript::from_rows(vec![Row::Custom {
            id: "c".to_owned(),
            custom_type: "perry-thread-links".to_owned(),
            blocks: crate::model::markdown::parse("The user linked these threads."),
            details: None,
        }]);
        assert!(find_matches(&t, &HashSet::new(), &HashMap::new(), "linked").is_empty());
    }

    #[test]
    fn step_wraps_and_counts() {
        assert_eq!(step(None, 0, false), None);
        assert_eq!(step(None, 3, false), Some(0));
        assert_eq!(step(None, 3, true), Some(2));
        assert_eq!(step(Some(2), 3, false), Some(0));
        assert_eq!(step(Some(0), 3, true), Some(2));
        assert_eq!(counter(Some(2), 12), "3 of 12");
        assert_eq!(counter(None, 0), "0 of 0");
    }
}
