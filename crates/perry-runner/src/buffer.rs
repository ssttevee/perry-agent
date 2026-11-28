//! Per-session event ring buffer with a monotonic sequence number.

use std::collections::VecDeque;

use serde::Serialize;
use serde_json::Value;

use crate::error::Gap;

/// One raw agent event with its session sequence number.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeqEvent {
    /// Starts at 1. Grows by 1 for each event. Never resets for a session.
    pub seq: u64,
    /// The raw event JSON.
    pub event: Value,
}

/// A bounded buffer of the most recent events.
#[derive(Debug)]
pub struct EventBuffer {
    capacity: usize,
    last_seq: u64,
    events: VecDeque<SeqEvent>,
}

impl EventBuffer {
    /// Create a buffer. A capacity of 0 is raised to 1.
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            last_seq: 0,
            events: VecDeque::with_capacity(capacity.min(1024)),
        }
    }

    /// Add an event. Drops the oldest event when the buffer is full.
    pub fn push(&mut self, event: Value) -> SeqEvent {
        self.last_seq += 1;
        let item = SeqEvent {
            seq: self.last_seq,
            event,
        };
        if self.events.len() == self.capacity {
            self.events.pop_front();
        }
        self.events.push_back(item.clone());
        item
    }

    /// The `seq` of the newest event, or 0 when no event exists yet.
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// The `seq` of the oldest buffered event, or 0 when the buffer is empty.
    pub fn oldest_seq(&self) -> u64 {
        self.events.front().map_or(0, |e| e.seq)
    }

    /// Return all events with `seq > since`, in order.
    ///
    /// Returns [`Gap`] when the buffer evicted an event that the caller
    /// has not seen, or when `since` is newer than any event (for example
    /// after the runner lost its state).
    pub fn events_since(&self, since: u64) -> Result<Vec<SeqEvent>, Gap> {
        let gap = Gap {
            requested: since,
            oldest: self.oldest_seq(),
            last: self.last_seq,
        };
        if since > self.last_seq {
            return Err(gap);
        }
        if since == self.last_seq {
            return Ok(Vec::new());
        }
        // Here some event with seq > since exists. The first needed seq is since + 1.
        if self.oldest_seq() > since + 1 {
            return Err(gap);
        }
        Ok(self
            .events
            .iter()
            .filter(|e| e.seq > since)
            .cloned()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn seq_starts_at_one_and_grows() {
        let mut b = EventBuffer::new(8);
        assert_eq!(b.push(json!({"n": 1})).seq, 1);
        assert_eq!(b.push(json!({"n": 2})).seq, 2);
        assert_eq!(b.last_seq(), 2);
    }

    #[test]
    fn empty_buffer_replays_nothing() {
        let b = EventBuffer::new(4);
        assert_eq!(b.events_since(0).unwrap(), vec![]);
        assert!(b.events_since(1).is_err());
    }

    #[test]
    fn replay_is_exclusive_of_since() {
        let mut b = EventBuffer::new(8);
        for n in 0..5 {
            b.push(json!({ "n": n }));
        }
        let got: Vec<u64> = b.events_since(2).unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(got, vec![3, 4, 5]);
        assert!(b.events_since(5).unwrap().is_empty());
    }

    #[test]
    fn eviction_makes_a_gap() {
        let mut b = EventBuffer::new(3);
        for n in 0..6 {
            b.push(json!({ "n": n }));
        }
        // Buffer holds seq 4, 5, 6.
        assert_eq!(b.oldest_seq(), 4);
        let got: Vec<u64> = b.events_since(3).unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(got, vec![4, 5, 6]);
        let gap = b.events_since(2).unwrap_err();
        assert_eq!(
            gap,
            Gap {
                requested: 2,
                oldest: 4,
                last: 6
            }
        );
        assert!(b.events_since(0).is_err());
    }

    #[test]
    fn since_in_the_future_is_a_gap() {
        let mut b = EventBuffer::new(3);
        b.push(json!({}));
        assert!(b.events_since(9).is_err());
    }
}
