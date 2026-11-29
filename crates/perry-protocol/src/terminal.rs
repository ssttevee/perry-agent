//! Helpers for terminal messages (design-v2 section 8.3).
//!
//! The `data` field of a terminal message is base64 text (standard alphabet, with padding).
//! A `seq` or `offset` field is the byte offset of the first byte of `data`. The first byte of
//! a terminal has offset 0.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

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
    fn size_limits() {
        assert!(size_is_valid(2, 1));
        assert!(size_is_valid(500, 200));
        assert!(!size_is_valid(1, 10));
        assert!(!size_is_valid(501, 10));
        assert!(!size_is_valid(80, 0));
        assert!(!size_is_valid(80, 201));
    }
}
