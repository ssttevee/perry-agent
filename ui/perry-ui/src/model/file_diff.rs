//! Parse a unified diff into lines for the file tab. It does not use GPUI.
//!
//! The parser follows the line counts of the hunk headers. A line inside a hunk that starts
//! with `---` or `+++` is thus a removed or an added line and not a file header. A diff that is
//! cut (the server limit is 1 MiB) or damaged still gives lines. The parser never fails.

use crate::model::selection::Selection;

/// The kind of one line of a diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// A line before the first hunk of a file: `diff --git`, `index`, `---`, `+++`, modes.
    Header,
    /// A hunk header: `@@ -1,3 +1,4 @@`.
    Hunk,
    Context,
    Add,
    Delete,
    /// `\ No newline at end of file`.
    Meta,
}

/// One line of a diff. `text` is the whole line, with the `+`, `-` or space prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// The line number in the old file. `None` for an added line and for lines without one.
    pub old: Option<u32>,
    /// The line number in the new file. `None` for a removed line and for lines without one.
    pub new: Option<u32>,
    pub text: String,
}

/// The numbers of a hunk header: start and length of the old and new range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HunkHeader {
    old_start: u32,
    old_len: u32,
    new_start: u32,
    new_len: u32,
}

fn parse_range(part: &str, sign: char) -> Option<(u32, u32)> {
    let part = part.strip_prefix(sign)?;
    match part.split_once(',') {
        Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
        None => Some((part.parse().ok()?, 1)),
    }
}

fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let rest = line.strip_prefix("@@ ")?;
    let (old, rest) = rest.split_once(' ')?;
    let new = rest.split(' ').next()?;
    let (old_start, old_len) = parse_range(old, '-')?;
    let (new_start, new_len) = parse_range(new, '+')?;
    Some(HunkHeader {
        old_start,
        old_len,
        new_start,
        new_len,
    })
}

/// Where the parser is.
enum State {
    /// Before a hunk, or between files.
    Header,
    /// In a hunk with known counts: the next line numbers and the lines that are left.
    Hunk {
        old: u32,
        new: u32,
        old_left: u32,
        new_left: u32,
    },
    /// In a hunk whose header did not parse. It ends at the next `diff --git` line.
    Loose { old: u32, new: u32 },
}

/// Split a diff into lines with kinds and line numbers. An empty text gives no lines.
pub fn parse_diff(diff: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    let mut state = State::Header;
    let text = diff.strip_suffix('\n').unwrap_or(diff);
    if diff.is_empty() {
        return lines;
    }
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let push = |lines: &mut Vec<DiffLine>, kind, old, new| {
            lines.push(DiffLine {
                kind,
                old,
                new,
                text: raw.to_owned(),
            });
        };
        if raw.starts_with("\\ ") {
            push(&mut lines, LineKind::Meta, None, None);
            continue;
        }
        let in_hunk_body = match &state {
            State::Header => false,
            State::Hunk {
                old_left, new_left, ..
            } => *old_left > 0 || *new_left > 0,
            State::Loose { .. } => !raw.starts_with("diff --git "),
        };
        if !in_hunk_body {
            if raw.starts_with("@@") {
                match parse_hunk_header(raw) {
                    Some(h) => {
                        state = State::Hunk {
                            old: h.old_start,
                            new: h.new_start,
                            old_left: h.old_len,
                            new_left: h.new_len,
                        };
                    }
                    None => {
                        state = State::Loose { old: 1, new: 1 };
                    }
                }
                push(&mut lines, LineKind::Hunk, None, None);
            } else {
                state = State::Header;
                push(&mut lines, LineKind::Header, None, None);
            }
            continue;
        }
        // A line of a hunk body.
        let (old, new, counted) = match &mut state {
            State::Hunk {
                old,
                new,
                old_left,
                new_left,
            } => (old, new, Some((old_left, new_left))),
            State::Loose { old, new } => (old, new, None),
            State::Header => unreachable!("a header is not a hunk body"),
        };
        if raw.starts_with("@@") && counted.is_none() {
            // A new hunk of a damaged diff.
            match parse_hunk_header(raw) {
                Some(h) => {
                    state = State::Hunk {
                        old: h.old_start,
                        new: h.new_start,
                        old_left: h.old_len,
                        new_left: h.new_len,
                    };
                }
                None => state = State::Loose { old: 1, new: 1 },
            }
            push(&mut lines, LineKind::Hunk, None, None);
            continue;
        }
        match raw.as_bytes().first() {
            Some(b'+') => {
                push(&mut lines, LineKind::Add, None, Some(*new));
                *new += 1;
                if let Some((_, new_left)) = counted {
                    *new_left = new_left.saturating_sub(1);
                }
            }
            Some(b'-') => {
                push(&mut lines, LineKind::Delete, Some(*old), None);
                *old += 1;
                if let Some((old_left, _)) = counted {
                    *old_left = old_left.saturating_sub(1);
                }
            }
            _ => {
                // A space, or an empty line that an editor stripped.
                push(&mut lines, LineKind::Context, Some(*old), Some(*new));
                *old += 1;
                *new += 1;
                if let Some((old_left, new_left)) = counted {
                    *old_left = old_left.saturating_sub(1);
                    *new_left = new_left.saturating_sub(1);
                }
            }
        }
    }
    lines
}

/// Count the added and removed lines of a parsed diff.
pub fn count_changes(lines: &[DiffLine]) -> (u32, u32) {
    let add = lines.iter().filter(|l| l.kind == LineKind::Add).count() as u32;
    let del = lines.iter().filter(|l| l.kind == LineKind::Delete).count() as u32;
    (add, del)
}

/// Split the text of a file into lines. A final line break does not make an extra line.
pub fn text_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect()
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The text to copy for a selection over lines. The lines are the blocks of the selection, and
/// a line break joins them (the transcript joins blocks with a blank line).
pub fn copy_lines(selection: &Selection, lines: &[String]) -> String {
    let mut parts = Vec::new();
    for (ix, text) in lines.iter().enumerate() {
        let (a, b) = selection.ordered();
        if ix < a.block {
            continue;
        }
        if ix > b.block {
            break;
        }
        // An empty line in the middle of a selection is still a line.
        let start = if ix == a.block {
            floor_boundary(text, a.offset)
        } else {
            0
        };
        let end = if ix == b.block {
            floor_boundary(text, b.offset)
        } else {
            text.len()
        };
        if start <= end && (ix != a.block || ix != b.block || start < end) {
            parts.push(&text[start..end]);
        }
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::selection::Pos;

    const DIFF: &str = "diff --git a/src/main.rs b/src/main.rs\n\
index 1111111..2222222 100644\n\
--- a/src/main.rs\n\
+++ b/src/main.rs\n\
@@ -1,3 +1,4 @@\n\
 fn main() {\n\
-    println!(\"hello\");\n\
+    println!(\"hello, perry\");\n\
+    println!(\"changed\");\n\
 }\n";

    fn kinds(lines: &[DiffLine]) -> Vec<LineKind> {
        lines.iter().map(|l| l.kind).collect()
    }

    #[test]
    fn a_diff_gets_kinds_and_line_numbers() {
        use LineKind::*;
        let lines = parse_diff(DIFF);
        assert_eq!(
            kinds(&lines),
            [
                Header, Header, Header, Header, Hunk, Context, Delete, Add, Add, Context
            ]
        );
        assert_eq!((lines[5].old, lines[5].new), (Some(1), Some(1)));
        assert_eq!((lines[6].old, lines[6].new), (Some(2), None));
        assert_eq!((lines[7].old, lines[7].new), (None, Some(2)));
        assert_eq!((lines[8].old, lines[8].new), (None, Some(3)));
        assert_eq!((lines[9].old, lines[9].new), (Some(3), Some(4)));
        assert_eq!(lines[6].text, "-    println!(\"hello\");");
        assert_eq!(count_changes(&lines), (2, 1));
    }

    #[test]
    fn two_hunks_restart_the_numbers() {
        let diff = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n@@ -10 +10 @@\n-x\n+y\n";
        let lines = parse_diff(diff);
        let hunks: Vec<_> = lines.iter().filter(|l| l.kind == LineKind::Hunk).collect();
        assert_eq!(hunks.len(), 2);
        let last = &lines[lines.len() - 1];
        assert_eq!((last.kind, last.new), (LineKind::Add, Some(10)));
        assert_eq!(lines[lines.len() - 2].old, Some(10));
    }

    #[test]
    fn a_removed_line_that_starts_with_dashes_is_not_a_header() {
        let diff = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n--- a title\n+++ a title\n keep\n";
        let lines = parse_diff(diff);
        assert_eq!(lines[4].kind, LineKind::Delete);
        assert_eq!(lines[5].kind, LineKind::Add);
        assert_eq!(lines[6].kind, LineKind::Context);
    }

    #[test]
    fn a_second_file_starts_with_headers_again() {
        let diff = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/c b/c\nnew file mode 100644\n--- /dev/null\n+++ b/c\n@@ -0,0 +1 @@\n+z\n";
        let lines = parse_diff(diff);
        assert_eq!(lines[6].kind, LineKind::Header);
        assert_eq!(lines[7].kind, LineKind::Header);
        assert_eq!(lines.last().unwrap().kind, LineKind::Add);
        assert_eq!(lines.last().unwrap().new, Some(1));
    }

    #[test]
    fn the_no_newline_marker_is_meta() {
        let diff =
            "@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+b\n\\ No newline at end of file\n";
        let lines = parse_diff(diff);
        assert_eq!(
            kinds(&lines),
            [
                LineKind::Hunk,
                LineKind::Delete,
                LineKind::Meta,
                LineKind::Add,
                LineKind::Meta
            ]
        );
    }

    #[test]
    fn binary_and_empty_diffs() {
        assert!(parse_diff("").is_empty());
        let lines =
            parse_diff("diff --git a/x.png b/x.png\nBinary files a/x.png and b/x.png differ\n");
        assert_eq!(kinds(&lines), [LineKind::Header, LineKind::Header]);
    }

    #[test]
    fn a_cut_or_damaged_diff_gives_lines() {
        // Cut in the middle of a hunk.
        let lines = parse_diff("@@ -1,5 +1,5 @@\n a\n-b");
        assert_eq!(
            kinds(&lines),
            [LineKind::Hunk, LineKind::Context, LineKind::Delete]
        );
        // A hunk header without numbers: lines are numbered from 1.
        let lines = parse_diff("@@ nonsense @@\n a\n+b\n");
        assert_eq!(lines[1].kind, LineKind::Context);
        assert_eq!((lines[2].kind, lines[2].new), (LineKind::Add, Some(2)));
        // An empty line in a hunk is context. Windows line ends are removed.
        let lines = parse_diff("@@ -1,2 +1,2 @@\n\r\n x\r\n");
        assert_eq!(lines[1].kind, LineKind::Context);
        assert_eq!(lines[2].text, " x");
    }

    #[test]
    fn text_lines_drop_one_final_line_break() {
        assert!(text_lines("").is_empty());
        assert_eq!(text_lines("a\nb\n"), ["a", "b"]);
        assert_eq!(text_lines("a\n\n"), ["a", ""]);
        assert_eq!(text_lines("a\r\nb"), ["a", "b"]);
        assert_eq!(text_lines("\n"), [""]);
    }

    #[test]
    fn copy_joins_lines_with_a_line_break() {
        let lines: Vec<String> = ["alpha", "", "gamma", "日本語"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let sel = |a, ao, b, bo| Selection {
            anchor: Pos {
                block: a,
                offset: ao,
            },
            head: Pos {
                block: b,
                offset: bo,
            },
        };
        assert_eq!(copy_lines(&sel(0, 2, 2, 3), &lines), "pha\n\ngam");
        assert_eq!(copy_lines(&sel(2, 3, 0, 2), &lines), "pha\n\ngam");
        assert_eq!(copy_lines(&sel(0, 1, 0, 3), &lines), "lp");
        assert_eq!(
            copy_lines(
                &Selection::caret(Pos {
                    block: 0,
                    offset: 1
                }),
                &lines
            ),
            ""
        );
        // An offset inside a character moves back.
        assert_eq!(copy_lines(&sel(3, 0, 3, 4), &lines), "日");
        // A selection that ends in an empty line keeps the line break.
        assert_eq!(copy_lines(&sel(0, 3, 1, 0), &lines), "ha\n");
    }
}
