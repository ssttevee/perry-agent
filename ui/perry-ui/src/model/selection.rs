//! Text selection across the text blocks of the transcript. A block is one selectable text
//! (a paragraph, a code block, a user message). Blocks have numbers in transcript order.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub block: usize,
    /// Byte offset in the text of the block.
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Pos,
    pub head: Pos,
}

impl Selection {
    pub fn caret(at: Pos) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The two ends in text order.
    pub fn ordered(&self) -> (Pos, Pos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// The selected byte range inside block `block`, which has `len` bytes.
    pub fn range_in_block(&self, block: usize, len: usize) -> Option<Range<usize>> {
        let (a, b) = self.ordered();
        if block < a.block || block > b.block {
            return None;
        }
        let start = if block == a.block {
            a.offset.min(len)
        } else {
            0
        };
        let end = if block == b.block {
            b.offset.min(len)
        } else {
            len
        };
        (start < end).then_some(start..end)
    }
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The text to copy. Blocks are separated by a blank line.
pub fn copy_text(selection: &Selection, blocks: &[String]) -> String {
    let mut parts = Vec::new();
    for (ix, text) in blocks.iter().enumerate() {
        if let Some(r) = selection.range_in_block(ix, text.len()) {
            let (s, e) = (floor_boundary(text, r.start), floor_boundary(text, r.end));
            if s < e {
                parts.push(&text[s..e]);
            }
        }
    }
    parts.join("\n\n")
}

/// Does the selection still cover the same text after the blocks changed? A block may grow at
/// the end (a stream). Other changes move the selection to other text.
pub fn selection_survives(old: &[String], new: &[String], selection: &Selection) -> bool {
    let (a, b) = selection.ordered();
    (a.block..=b.block).all(|ix| match (old.get(ix), new.get(ix)) {
        (Some(o), Some(n)) => n.starts_with(o.as_str()),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(block: usize, offset: usize) -> Pos {
        Pos { block, offset }
    }

    #[test]
    fn one_block_forward_and_backward() {
        let a = Selection {
            anchor: p(1, 2),
            head: p(1, 5),
        };
        let b = Selection {
            anchor: p(1, 5),
            head: p(1, 2),
        };
        assert_eq!(a.range_in_block(1, 10), Some(2..5));
        assert_eq!(b.range_in_block(1, 10), Some(2..5));
        assert_eq!(a.range_in_block(0, 10), None);
        assert_eq!(a.range_in_block(2, 10), None);
        assert!(Selection::caret(p(0, 3)).range_in_block(0, 10).is_none());
    }

    #[test]
    fn a_selection_survives_growth_but_not_a_shift() {
        let old = vec!["a".to_owned(), "b".to_owned()];
        let sel = Selection {
            anchor: p(1, 0),
            head: p(1, 1),
        };
        let grown = vec!["a".to_owned(), "bc".to_owned(), "d".to_owned()];
        assert!(selection_survives(&old, &grown, &sel));
        // A new block before the selection moves the text.
        let shifted = vec!["a".to_owned(), "x".to_owned(), "b".to_owned()];
        assert!(!selection_survives(&old, &shifted, &sel));
        // The blocks are gone.
        assert!(!selection_survives(&old, &old[..1], &sel));
    }

    #[test]
    fn several_blocks_and_clamping() {
        let s = Selection {
            anchor: p(0, 3),
            head: p(2, 4),
        };
        assert_eq!(s.range_in_block(0, 10), Some(3..10));
        assert_eq!(s.range_in_block(1, 7), Some(0..7));
        assert_eq!(s.range_in_block(2, 2), Some(0..2));
        assert_eq!(s.range_in_block(3, 5), None);
    }

    #[test]
    fn copy_joins_blocks_and_keeps_unicode_whole() {
        let blocks = vec![
            "hello world".to_owned(),
            "日本語のテキスト".to_owned(),
            "😀 end".to_owned(),
        ];
        let s = Selection {
            anchor: p(0, 6),
            head: p(2, 4),
        };
        assert_eq!(copy_text(&s, &blocks), "world\n\n日本語のテキスト\n\n😀");
        // An offset inside a character moves back to the start of it.
        let s = Selection {
            anchor: p(1, 1),
            head: p(1, 7),
        };
        assert_eq!(copy_text(&s, &blocks), "日本");
        // Offsets past the end are safe after the text shrinks.
        let s = Selection {
            anchor: p(0, 0),
            head: p(0, 99),
        };
        assert_eq!(copy_text(&s, &blocks[..1]), "hello world");
    }
}
