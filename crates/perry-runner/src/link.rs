//! Limits of the runner link (WI-136).
//!
//! The default limits of the WebSocket library are 64 MiB for a message and 16 MiB for a
//! frame. A message over a limit closes the link, and with it all sessions of the workspace.
//! Two rules keep the link open:
//!
//! - A sender refuses a message over [`MAX_LINK_MESSAGE_BYTES`] and sends an error or a small
//!   replacement. The value is under the frame limit of an older peer.
//! - A receiver reads up to [`MAX_LINK_READ_BYTES`]. A peer that does not follow the first rule
//!   (an older runner) can send a larger message, and the receiver still reads it.

use perry_protocol::runner::MAX_LINK_MESSAGE_BYTES;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// The largest message that a receiver reads. It is a known value, not the library default.
pub const MAX_LINK_READ_BYTES: usize = 256 * 1024 * 1024;

/// The WebSocket configuration of both ends of the link.
pub fn websocket_config() -> WebSocketConfig {
    const { assert!(MAX_LINK_MESSAGE_BYTES < MAX_LINK_READ_BYTES) };
    WebSocketConfig::default()
        .max_message_size(Some(MAX_LINK_READ_BYTES))
        .max_frame_size(Some(MAX_LINK_READ_BYTES))
}
