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
//! - [`TerminalEvent::Replay`]: reset the terminal, then feed `data`. It comes first after
//!   each subscribe, and after each new subscribe that the client core makes.
//! - [`TerminalEvent::Output`]: feed `data`.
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
    /// Reset the terminal, then feed `data`.
    Replay { data: Vec<u8> },
    /// Feed `data`.
    Output { data: Vec<u8> },
    /// The terminal ended. `code` is the exit status of the shell, or `None`.
    Exited {
        code: Option<i32>,
        reason: TerminalExitReason,
    },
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
    pub fn on_replay(&mut self, offset: u64, data: Vec<u8>) {
        if self.ended {
            return;
        }
        self.events.clear();
        self.next = Some(offset + data.len() as u64);
        self.bytes = data.len();
        self.events.push_back(TerminalEvent::Replay { data });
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
        t.on_replay(10, b"abc".to_vec());
        assert_eq!(t.on_output(13, b"def".to_vec()), Action::None);
        assert_eq!(t.on_output(16, b"g".to_vec()), Action::None);
        assert_eq!(
            t.take(),
            vec![
                TerminalEvent::Replay {
                    data: b"abc".to_vec()
                },
                out(b"defg")
            ]
        );
        assert!(!t.has_events());
    }

    #[test]
    fn overlap_is_trimmed_and_duplicates_are_dropped() {
        let mut t = TerminalState::default();
        t.on_replay(0, b"abcd".to_vec());
        assert_eq!(t.on_output(2, b"cdef".to_vec()), Action::None);
        assert_eq!(t.on_output(0, b"abcd".to_vec()), Action::None);
        assert_eq!(
            t.take(),
            vec![
                TerminalEvent::Replay {
                    data: b"abcd".to_vec()
                },
                out(b"ef")
            ]
        );
    }

    #[test]
    fn a_jump_in_the_offsets_asks_for_a_new_replay_and_waits_for_it() {
        let mut t = TerminalState::default();
        t.on_replay(0, b"ab".to_vec());
        assert_eq!(t.on_output(5, b"zz".to_vec()), Action::Resubscribe);
        // Until the replay comes, output is dropped.
        assert_eq!(t.on_output(7, b"yy".to_vec()), Action::None);
        t.on_replay(0, b"abcdefghi".to_vec());
        t.on_output(9, b"!".to_vec());
        let events = t.take();
        assert_eq!(
            events,
            vec![
                TerminalEvent::Replay {
                    data: b"abcdefghi".to_vec()
                },
                out(b"!")
            ],
            "the new replay replaced the queue"
        );
    }

    #[test]
    fn a_gap_message_asks_for_a_new_replay() {
        let mut t = TerminalState::default();
        t.on_replay(0, b"ab".to_vec());
        assert_eq!(t.on_gap(), Action::Resubscribe);
        assert_eq!(t.on_output(2, b"c".to_vec()), Action::None);
        assert_eq!(t.take().len(), 1, "only the first replay is queued");
    }

    #[test]
    fn a_reader_that_never_reads_cannot_grow_the_queue_without_limit() {
        let mut t = TerminalState::default();
        t.on_replay(0, Vec::new());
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
        t.on_replay(0, b"a".to_vec());
        t.on_exited(Some(0), TerminalExitReason::Exited);
        t.on_output(1, b"late".to_vec());
        t.on_replay(0, b"late".to_vec());
        assert_eq!(t.on_gap(), Action::None);
        let events = t.take();
        assert_eq!(events.len(), 2);
        assert!(matches!(
            events[1],
            TerminalEvent::Exited { code: Some(0), .. }
        ));
    }
}
