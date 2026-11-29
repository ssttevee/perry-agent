//! The text input state of the terminal: the composition (preedit) of an input method.
//!
//! This module has no GPUI. The view calls it from `EntityInputHandler`. Its rules:
//!
//! - Marked (preedit) text is only shown. It never goes to the program.
//! - A commit gives the final text as UTF-8 and ends the composition.
//! - A commit, a key and a paste all give bytes in the call order. The view sends them at once
//!   through one path, so the order that the user typed is the order that the program gets.

use std::ops::Range;

/// The composition state of the terminal.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TextInput {
    preedit: Option<String>,
    /// The caret or selection inside the marked text, in UTF-16 units.
    selection: Option<Range<usize>>,
}

/// The byte index of a UTF-16 offset. An offset inside a surrogate pair moves back to the
/// start of the pair when `up` is false, and forward to its end when `up` is true.
fn byte_index(text: &str, unit: usize, up: bool) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        let next = units + c.len_utf16();
        if unit <= units {
            return i;
        }
        if unit < next {
            return if up { i + c.len_utf8() } else { i };
        }
        units = next;
    }
    text.len()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

impl TextInput {
    /// Make a state without a composition.
    pub fn new() -> Self {
        Self::default()
    }

    /// The marked text, when a composition runs.
    pub fn preedit(&self) -> Option<&str> {
        self.preedit.as_deref()
    }

    /// Does a composition run?
    pub fn is_composing(&self) -> bool {
        self.preedit.is_some()
    }

    /// Replace the marked text, or a UTF-16 range of it. Empty marked text ends the
    /// composition (an input method does this when the user deletes the last character).
    /// `selection` is the caret inside the new text, in UTF-16 units of the new text.
    pub fn mark(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
    ) {
        let old = self.preedit.take().unwrap_or_default();
        let (start, end) = match range {
            Some(r) => (
                byte_index(&old, r.start, false),
                byte_index(&old, r.end, true).max(byte_index(&old, r.start, false)),
            ),
            None => (0, old.len()),
        };
        let mut new = String::with_capacity(old.len() + text.len());
        new.push_str(&old[..start]);
        new.push_str(text);
        new.push_str(&old[end..]);
        let base = utf16_len(&old[..start]);
        let total = utf16_len(&new);
        self.selection = Some(match selection {
            Some(s) => (base + s.start).min(total)..(base + s.end).min(total),
            None => base + utf16_len(text)..base + utf16_len(text),
        });
        self.preedit = (!new.is_empty()).then_some(new);
        if self.preedit.is_none() {
            self.selection = None;
        }
    }

    /// The marked range in UTF-16 units, as the platform input method expects it.
    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.preedit.as_deref().map(|t| 0..utf16_len(t))
    }

    /// The selection inside the marked text. With no composition, it is an empty range at 0.
    pub fn selection(&self) -> Range<usize> {
        self.selection.clone().unwrap_or(0..0)
    }

    /// Move a UTF-16 range of the marked text to character boundaries. The range is clamped
    /// to the marked text.
    pub fn snap(&self, range: Range<usize>) -> Range<usize> {
        let text = self.preedit.as_deref().unwrap_or_default();
        let start = byte_index(text, range.start, false);
        let end = byte_index(text, range.end, true).max(start);
        utf16_len(&text[..start])..utf16_len(&text[..end])
    }

    /// The text of a UTF-16 range of the marked text. The terminal has no other text that an
    /// input method can read. The range snaps to character boundaries (see [`Self::snap`]).
    pub fn text_for_range(&self, range: Range<usize>) -> String {
        let text = self.preedit.as_deref().unwrap_or_default();
        let start = byte_index(text, range.start, false);
        let end = byte_index(text, range.end, true).max(start);
        text[start..end].to_owned()
    }

    /// End the composition and keep the marked text as committed text. It gives the bytes for
    /// the program. A platform calls this when it accepts the preedit as it is.
    pub fn unmark(&mut self) -> Vec<u8> {
        self.selection = None;
        self.preedit
            .take()
            .map(String::into_bytes)
            .unwrap_or_default()
    }

    /// Commit text. It ends the composition and gives the bytes for the program.
    pub fn commit(&mut self, text: &str) -> Vec<u8> {
        self.preedit = None;
        self.selection = None;
        text.as_bytes().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preedit_is_not_output() {
        let mut t = TextInput::new();
        t.mark(None, "に", None);
        t.mark(None, "にほ", None);
        assert_eq!(t.preedit(), Some("にほ"));
        assert!(t.is_composing());
        assert_eq!(t.marked_range(), Some(0..2));
        assert_eq!(t.selection(), 2..2);
    }

    #[test]
    fn commit_gives_utf8_and_ends_the_composition() {
        let mut t = TextInput::new();
        t.mark(None, "にほんご", None);
        let bytes = t.commit("日本語");
        assert_eq!(bytes, "日本語".as_bytes());
        assert!(!t.is_composing());
        assert_eq!(t.marked_range(), None);
        assert_eq!(t.selection(), 0..0);
    }

    #[test]
    fn unmark_keeps_the_marked_text() {
        let mut t = TextInput::new();
        t.mark(None, "abc", None);
        assert_eq!(t.unmark(), b"abc");
        assert_eq!(t.preedit(), None);
        assert!(t.unmark().is_empty());
    }

    #[test]
    fn empty_mark_ends_the_composition() {
        let mut t = TextInput::new();
        t.mark(None, "a", None);
        t.mark(None, "", None);
        assert!(!t.is_composing());
        assert_eq!(t.selection(), 0..0);
    }

    #[test]
    fn a_range_replaces_a_part_of_the_marked_text() {
        let mut t = TextInput::new();
        t.mark(None, "abcd", None);
        t.mark(Some(1..3), "XY!", None);
        assert_eq!(t.preedit(), Some("aXY!d"));
        assert_eq!(t.selection(), 4..4);
        // A range after the end appends.
        t.mark(Some(9..9), "z", None);
        assert_eq!(t.preedit(), Some("aXY!dz"));
    }

    #[test]
    fn the_selection_follows_the_input_method() {
        let mut t = TextInput::new();
        t.mark(None, "かんじ", Some(1..2));
        assert_eq!(t.selection(), 1..2);
        t.mark(Some(0..1), "X", Some(0..1));
        assert_eq!(t.selection(), 0..1);
    }

    #[test]
    fn range_counts_utf16_units_and_keeps_pairs_whole() {
        let mut t = TextInput::new();
        t.mark(None, "a😀b", None);
        assert_eq!(t.marked_range(), Some(0..4));
        assert_eq!(t.text_for_range(1..3), "😀");
        // A range inside the pair covers the whole pair.
        assert_eq!(t.text_for_range(2..3), "😀");
        assert_eq!(t.snap(2..3), 1..3);
        assert_eq!(t.text_for_range(3..99), "b");
        assert_eq!(t.text_for_range(9..99), "");
        // A replacement range inside a pair covers the whole pair.
        t.mark(Some(2..3), "x", None);
        assert_eq!(t.preedit(), Some("axb"));
    }

    #[test]
    fn dead_key_commit() {
        // A dead key marks the accent, then the next key commits the composed character.
        let mut t = TextInput::new();
        t.mark(None, "´", None);
        assert_eq!(t.commit("é"), "é".as_bytes());
        // A dead key followed by a key that does not combine commits both characters.
        t.mark(None, "´", None);
        assert_eq!(t.commit("´x"), "´x".as_bytes());
    }
}
