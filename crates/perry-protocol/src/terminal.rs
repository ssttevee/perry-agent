//! Helpers for terminal messages (design-v2 section 8.3).
//!
//! The `data` field of a terminal message is base64 text (standard alphabet, with padding).
//! A `seq` or `offset` field is the byte offset of the first byte of `data`. The first byte of
//! a terminal has offset 0.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

/// The size of a terminal grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// A PTY resize at a position of the output (design-v6 section 12.2). The new size applies
/// before the output byte at `offset`: bytes before `offset` belong to the old size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalResizeAt {
    pub offset: u64,
    pub cols: u16,
    pub rows: u16,
}

/// The sizes of a terminal next to its output ring. A runner and an executor each keep one.
///
/// It holds the size at the start of the kept output and the resizes after that point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeLog {
    start: TerminalSize,
    entries: Vec<TerminalResizeAt>,
}

impl SizeLog {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            start: TerminalSize { cols, rows },
            entries: Vec::new(),
        }
    }

    /// The size now.
    pub fn current(&self) -> TerminalSize {
        self.entries.last().map_or(self.start, |e| TerminalSize {
            cols: e.cols,
            rows: e.rows,
        })
    }

    /// Record a resize at `offset` (the end of the output now). Returns `false` and records
    /// nothing when the size does not change.
    pub fn record(&mut self, offset: u64, cols: u16, rows: u16) -> bool {
        if self.current() == (TerminalSize { cols, rows }) {
            return false;
        }
        self.entries.push(TerminalResizeAt { offset, cols, rows });
        true
    }

    /// The ring dropped all bytes before `ring_start`. Fold the resizes at or before that
    /// offset into the start size.
    pub fn trim(&mut self, ring_start: u64) {
        let n = self.entries.partition_point(|e| e.offset <= ring_start);
        if n > 0 {
            let last = self.entries[n - 1];
            self.start = TerminalSize {
                cols: last.cols,
                rows: last.rows,
            };
            self.entries.drain(..n);
        }
    }

    /// The size at the start of a replay at `offset`, and the resizes after it. `offset` is
    /// not before the ring start. A resize at `offset` is part of the start size.
    pub fn at(&self, offset: u64) -> (TerminalSize, Vec<TerminalResizeAt>) {
        let n = self.entries.partition_point(|e| e.offset <= offset);
        let start = if n == 0 {
            self.start
        } else {
            TerminalSize {
                cols: self.entries[n - 1].cols,
                rows: self.entries[n - 1].rows,
            }
        };
        (start, self.entries[n..].to_vec())
    }
}

/// Fewest columns of a terminal.
pub const MIN_COLS: u16 = 2;
/// Most columns of a terminal.
pub const MAX_COLS: u16 = 500;
/// Fewest rows of a terminal.
pub const MIN_ROWS: u16 = 1;
/// Most rows of a terminal.
pub const MAX_ROWS: u16 = 200;
/// Most bytes in one `terminal_input` message (decoded).
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// Most open terminals of one session. The server answers 409 above this.
pub const MAX_TERMINALS_PER_SESSION: usize = 8;
/// The input of one terminal that the server relays, in bytes for each second.
pub const INPUT_BYTES_PER_SECOND: u64 = 1024 * 1024;
/// The burst of the input limit, in bytes (one second of the rate).
pub const INPUT_BURST_BYTES: u64 = 1024 * 1024;

/// Check a size against the limits.
pub fn size_is_valid(cols: u16, rows: u16) -> bool {
    (MIN_COLS..=MAX_COLS).contains(&cols) && (MIN_ROWS..=MAX_ROWS).contains(&rows)
}

/// Encode bytes as the `data` text of a message.
pub fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Decode the `data` text of a message. `None` when the text is not valid base64.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_round_trips_and_bad_text_is_rejected() {
        let bytes = [0u8, 255, 10, 27, b'['];
        assert_eq!(decode(&encode(&bytes)).as_deref(), Some(&bytes[..]));
        assert!(decode("not base64!").is_none());
    }

    #[test]
    fn size_log_records_trims_and_slices() {
        let mut log = SizeLog::new(47, 20);
        assert!(!log.record(0, 47, 20));
        assert!(log.record(10, 120, 30));
        assert!(log.record(10, 100, 30));
        assert!(log.record(50, 47, 20));
        assert_eq!(log.current(), TerminalSize { cols: 47, rows: 20 });
        let (start, list) = log.at(0);
        assert_eq!(start, TerminalSize { cols: 47, rows: 20 });
        assert_eq!(list.len(), 3);
        let (start, list) = log.at(10);
        assert_eq!(
            start,
            TerminalSize {
                cols: 100,
                rows: 30
            }
        );
        assert_eq!(list.len(), 1);
        log.trim(10);
        let (start, list) = log.at(10);
        assert_eq!(
            start,
            TerminalSize {
                cols: 100,
                rows: 30
            }
        );
        assert_eq!(
            list,
            vec![TerminalResizeAt {
                offset: 50,
                cols: 47,
                rows: 20
            }]
        );
    }

    #[test]
    fn size_limits() {
        assert!(size_is_valid(2, 1));
        assert!(size_is_valid(500, 200));
        assert!(!size_is_valid(1, 10));
        assert!(!size_is_valid(501, 10));
        assert!(!size_is_valid(80, 0));
        assert!(!size_is_valid(80, 201));
    }
}
