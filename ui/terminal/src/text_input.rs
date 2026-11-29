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

    /// Replace the marked text. Empty text ends the composition (an input method does this
    /// when the user deletes the last character of the preedit).
    pub fn mark(&mut self, text: &str) {
        self.preedit = (!text.is_empty()).then(|| text.to_owned());
    }

    /// The marked range in UTF-16 units, as the platform input method expects it.
    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.preedit
            .as_deref()
            .map(|t| 0..t.encode_utf16().count())
    }

    /// The text of a UTF-16 range of the marked text. The terminal has no other text that an
    /// input method can read.
    pub fn text_for_range(&self, range: Range<usize>) -> String {
        let units: Vec<u16> = self
            .preedit
            .as_deref()
            .unwrap_or_default()
            .encode_utf16()
            .collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        String::from_utf16_lossy(&units[start..end])
    }

    /// End the composition. The marked text is not sent.
    pub fn unmark(&mut self) {
        self.preedit = None;
    }

    /// Commit text. It ends the composition and gives the bytes for the program.
    pub fn commit(&mut self, text: &str) -> Vec<u8> {
        self.preedit = None;
        text.as_bytes().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preedit_is_not_output() {
        let mut t = TextInput::new();
        t.mark("に");
        t.mark("にほ");
        assert_eq!(t.preedit(), Some("にほ"));
        assert!(t.is_composing());
        assert_eq!(t.marked_range(), Some(0..2));
    }

    #[test]
    fn commit_gives_utf8_and_ends_the_composition() {
        let mut t = TextInput::new();
        t.mark("にほんご");
        let bytes = t.commit("日本語");
        assert_eq!(bytes, "日本語".as_bytes());
        assert!(!t.is_composing());
        assert_eq!(t.marked_range(), None);
    }

    #[test]
    fn unmark_sends_nothing() {
        let mut t = TextInput::new();
        t.mark("abc");
        t.unmark();
        assert_eq!(t.preedit(), None);
    }

    #[test]
    fn empty_mark_ends_the_composition() {
        let mut t = TextInput::new();
        t.mark("a");
        t.mark("");
        assert!(!t.is_composing());
    }

    #[test]
    fn range_counts_utf16_units() {
        let mut t = TextInput::new();
        t.mark("a😀b");
        assert_eq!(t.marked_range(), Some(0..4));
        assert_eq!(t.text_for_range(1..3), "😀");
        assert_eq!(t.text_for_range(3..99), "b");
        assert_eq!(t.text_for_range(9..99), "");
    }

    #[test]
    fn dead_key_commit() {
        // A dead key marks the accent, then the next key commits the composed character.
        let mut t = TextInput::new();
        t.mark("´");
        assert_eq!(t.commit("é"), "é".as_bytes());
        // A dead key followed by a key that does not combine commits both characters.
        t.mark("´");
        assert_eq!(t.commit("´x"), "´x".as_bytes());
    }
}
