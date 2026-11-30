//! Terminal events for the UI (design-v2 section 8.3). The client core does not emulate a
//! terminal. It delivers bytes and tracks the offsets.
//!
//! The UI calls [`ClientStore::watch_terminal`](crate::ClientStore::watch_terminal). The actor
//! subscribes to `terminal:<id>`. The server sends a replay first and then live output. The
//! actor feeds these into a queue for each watched terminal, and tells the UI with
//! [`Change::Terminal`](crate::Change::Terminal). The UI then calls
//! [`ClientStore::take_terminal_events`](crate::ClientStore::take_terminal_events). It gets
//! the events in order:
//!
//! - [`TerminalEvent::Replay`]: reset the terminal, set the start size, then feed `data` and
//!   apply each resize at its position. It comes first after each subscribe, and after each
//!   new subscribe that the client core makes.
//! - [`TerminalEvent::Output`]: feed `data`.
//! - [`TerminalEvent::Resize`]: the PTY size changed. Apply it before the next output.
//! - [`TerminalEvent::Exited`]: the terminal ended. It is the last event.
//!
//! The client core tracks the byte offset of the stream. It subscribes again (and the UI gets
//! a new `Replay`) when:
//!
//! - an output chunk has an offset that is not the next one (output was lost),
//! - the server sends `terminal_gap` (the connection was too slow, or the server lost output),
//! - the UI does not take the events and the queue grows over [`QUEUE_LIMIT`] bytes,
//! - the connection to the server returns after a loss.

use std::collections::VecDeque;

use perry_protocol::TerminalExitReason;

/// The most bytes that wait for the UI for one terminal.
pub const QUEUE_LIMIT: usize = 8 * 1024 * 1024;

/// One event for a terminal view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// Reset the terminal, set the size to `start_size` (when there is one), then feed `data`.
    /// Each entry of `resizes` applies before the byte at its `at` index of `data`.
    Replay {
        data: Vec<u8>,
        start_size: Option<(u16, u16)>,
        resizes: Vec<ReplayResize>,
    },
    /// Feed `data`.
    Output { data: Vec<u8> },
    /// The PTY size changed (design-v6 section 12.2). Set the grid to this size.
    Resize { cols: u16, rows: u16 },
    /// The terminal ended. `code` is the exit status of the shell, or `None`.
    Exited {
        code: Option<i32>,
        reason: TerminalExitReason,
    },
}

/// A resize inside a replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayResize {
    /// The index in the replay `data`. The new size applies before this byte.
    pub at: usize,
    pub cols: u16,
    pub rows: u16,
}

/// What the actor must do after a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    /// Send `unsubscribe` and `subscribe` to get a new replay.
    Resubscribe,
}

/// The state of one watched terminal.
#[derive(Debug, Default)]
pub(crate) struct TerminalState {
    events: VecDeque<TerminalEvent>,
    bytes: usize,
    /// The offset of the next output byte. `None` while the client waits for a replay.
    next: Option<u64>,
    ended: bool,
}

impl TerminalState {
    /// The connection is new, or the UI starts to watch. Wait for a replay.
    pub fn restart(&mut self) {
        self.next = None;
    }

    /// A replay arrived. It replaces everything that is queued.
    pub fn on_replay(
        &mut self,
        offset: u64,
        data: Vec<u8>,
        start_size: Option<perry_protocol::terminal::TerminalSize>,
        resizes: Vec<perry_protocol::terminal::TerminalResizeAt>,
    ) {
        if self.ended {
            return;
        }
        let resizes = resizes
            .into_iter()
            .map(|r| ReplayResize {
                at: usize::try_from(r.offset.saturating_sub(offset))
                    .map_or(data.len(), |n| n.min(data.len())),
                cols: r.cols,
                rows: r.rows,
            })
            .collect();
        self.events.clear();
        self.next = Some(offset + data.len() as u64);
        self.bytes = data.len();
        self.events.push_back(TerminalEvent::Replay {
            data,
            start_size: start_size.map(|s| (s.cols, s.rows)),
            resizes,
        });
    }

    /// A live resize arrived. It applies before the byte at `offset`.
    pub fn on_resize(&mut self, offset: u64, cols: u16, rows: u16) -> Action {
        let Some(next) = self.next.filter(|_| !self.ended) else {
            return Action::None;
        };
        if offset < next {
            return Action::None; // The replay or an earlier chunk holds this resize.
        }
        if offset > next {
            self.next = None;
            return Action::Resubscribe;
        }
        self.events.push_back(TerminalEvent::Resize { cols, rows });
        Action::None
    }

    /// Output arrived.
    pub fn on_output(&mut self, offset: u64, data: Vec<u8>) -> Action {
        let Some(next) = self.next.filter(|_| !self.ended) else {
            // Waiting for a replay. These bytes are in it, or the replay comes with a hole
            // that the next check finds.
            return Action::None;
        };
        let end = offset + data.len() as u64;
        if end <= next {
            return Action::None; // The replay or an earlier chunk holds these bytes.
        }
        if offset > next {
            self.next = None;
            return Action::Resubscribe;
        }
        let data = if offset < next {
            data[(next - offset) as usize..].to_vec()
        } else {
            data
        };
        self.next = Some(end);
        self.bytes += data.len();
        if self.bytes > QUEUE_LIMIT {
            // The UI does not read. Keep memory bounded: drop the queue, get a new replay.
            self.events.clear();
            self.bytes = 0;
            self.next = None;
            return Action::Resubscribe;
        }
        // Join with a queued chunk, so a slow UI gets fewer events.
        if let Some(TerminalEvent::Output { data: last }) = self.events.back_mut() {
            last.extend_from_slice(&data);
        } else {
            self.events.push_back(TerminalEvent::Output { data });
        }
        Action::None
    }

    /// The server dropped output for this connection.
    pub fn on_gap(&mut self) -> Action {
        if self.ended {
            return Action::None;
        }
        self.next = None;
        Action::Resubscribe
    }

    pub fn on_exited(&mut self, code: Option<i32>, reason: TerminalExitReason) {
        if self.ended {
            return;
        }
        self.ended = true;
        self.next = None;
        self.events
            .push_back(TerminalEvent::Exited { code, reason });
    }

    /// Take the queued events.
    pub fn take(&mut self) -> Vec<TerminalEvent> {
        self.bytes = 0;
        self.events.drain(..).collect()
    }

    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(data: &[u8]) -> TerminalEvent {
        TerminalEvent::Output {
            data: data.to_vec(),
        }
    }

    #[test]
    fn replay_then_live_output_in_order_and_joined() {
        let mut t = TerminalState::default();
        assert_eq!(
            t.on_output(0, b"early".to_vec()),
            Action::None,
            "no replay yet"
        );
        t.on_replay(10, b"abc".to_vec(), None, Vec::new());
        assert_eq!(t.on_output(13, b"def".to_vec()), Action::None);
        assert_eq!(t.on_output(16, b"g".to_vec()), Action::None);
        assert_eq!(
            t.take(),
            vec![
                TerminalEvent::Replay {
                    data: b"abc".to_vec(),
                    start_size: None,
                    resizes: Vec::new(),
                },
                out(b"defg")
            ]
        );
        assert!(!t.has_events());
    }

    #[test]
    fn overlap_is_trimmed_and_duplicates_are_dropped() {
        let mut t = TerminalState::default();
        t.on_replay(0, b"abcd".to_vec(), None, Vec::new());
        assert_eq!(t.on_output(2, b"cdef".to_vec()), Action::None);
        assert_eq!(t.on_output(0, b"abcd".to_vec()), Action::None);
        assert_eq!(
            t.take(),
            vec![
                TerminalEvent::Replay {
                    data: b"abcd".to_vec(),
                    start_size: None,
                    resizes: Vec::new(),
                },
                out(b"ef")
            ]
        );
    }

    #[test]
    fn a_jump_in_the_offsets_asks_for_a_new_replay_and_waits_for_it() {
        let mut t = TerminalState::default();
        t.on_replay(0, b"ab".to_vec(), None, Vec::new());
        assert_eq!(t.on_output(5, b"zz".to_vec()), Action::Resubscribe);
        // Until the replay comes, output is dropped.
        assert_eq!(t.on_output(7, b"yy".to_vec()), Action::None);
        t.on_replay(0, b"abcdefghi".to_vec(), None, Vec::new());
        t.on_output(9, b"!".to_vec());
        let events = t.take();
        assert_eq!(
            events,
            vec![
                TerminalEvent::Replay {
                    data: b"abcdefghi".to_vec(),
                    start_size: None,
                    resizes: Vec::new(),
                },
                out(b"!")
            ],
            "the new replay replaced the queue"
        );
    }

    #[test]
    fn replay_resizes_use_data_indexes_and_live_resizes_keep_order() {
        use perry_protocol::terminal::{TerminalResizeAt, TerminalSize};
        let mut t = TerminalState::default();
        t.on_replay(
            100,
            b"abcd".to_vec(),
            Some(TerminalSize { cols: 47, rows: 20 }),
            vec![TerminalResizeAt {
                offset: 102,
                cols: 30,
                rows: 10,
            }],
        );
        assert_eq!(t.on_resize(90, 5, 5), Action::None, "older than the replay");
        assert_eq!(t.on_resize(104, 20, 10), Action::None);
        assert_eq!(t.on_output(104, b"ef".to_vec()), Action::None);
        assert_eq!(t.on_resize(110, 9, 9), Action::Resubscribe, "a hole");
        let events = t.take();
        assert_eq!(
            events,
            vec![
                TerminalEvent::Replay {
                    data: b"abcd".to_vec(),
                    start_size: Some((47, 20)),
                    resizes: vec![ReplayResize {
                        at: 2,
                        cols: 30,
                        rows: 10
                    }],
                },
                TerminalEvent::Resize { cols: 20, rows: 10 },
                out(b"ef"),
            ]
        );
    }

    #[test]
    fn a_gap_message_asks_for_a_new_replay() {
        let mut t = TerminalState::default();
        t.on_replay(0, b"ab".to_vec(), None, Vec::new());
        assert_eq!(t.on_gap(), Action::Resubscribe);
        assert_eq!(t.on_output(2, b"c".to_vec()), Action::None);
        assert_eq!(t.take().len(), 1, "only the first replay is queued");
    }

    #[test]
    fn a_reader_that_never_reads_cannot_grow_the_queue_without_limit() {
        let mut t = TerminalState::default();
        t.on_replay(0, Vec::new(), None, Vec::new());
        let chunk = vec![b'x'; 1024 * 1024];
        let mut offset = 0u64;
        let mut action = Action::None;
        for _ in 0..9 {
            action = t.on_output(offset, chunk.clone());
            offset += chunk.len() as u64;
            if action == Action::Resubscribe {
                break;
            }
        }
        assert_eq!(action, Action::Resubscribe);
        assert!(!t.has_events());
    }

    #[test]
    fn exit_is_the_last_event() {
        let mut t = TerminalState::default();
        t.on_replay(0, b"a".to_vec(), None, Vec::new());
        t.on_exited(Some(0), TerminalExitReason::Exited);
        t.on_output(1, b"late".to_vec());
        t.on_replay(0, b"late".to_vec(), None, Vec::new());
        assert_eq!(t.on_gap(), Action::None);
        let events = t.take();
        assert_eq!(events.len(), 2);
        assert!(matches!(
            events[1],
            TerminalEvent::Exited { code: Some(0), .. }
        ));
    }
}
