//! Ordering of session events by sequence number.
//!
//! Events of one session have a growing `seq`. After a reconnect, replayed events and live events
//! can mix, and they can arrive with holes or duplicates. [`SeqBuffer`] hands out events in order
//! and exactly once.

use serde_json::Value;
use std::collections::BTreeMap;

/// The number of out-of-order events that the buffer holds.
const PENDING_LIMIT: usize = 2000;

/// What [`SeqBuffer::push`] found.
#[derive(Debug, PartialEq)]
pub(crate) enum Pushed {
    /// These events are next in order. Apply them. The list can hold buffered later events.
    Ready(Vec<(u64, Value)>),
    /// The client has this `seq` already.
    Duplicate,
    /// A `seq` is missing before this event. The buffer holds the event. Ask for a resync.
    Hole,
    /// Too many events wait for a missing one. The buffer dropped them. Reload the session.
    Overflow,
}

#[derive(Debug, Default)]
pub(crate) struct SeqBuffer {
    /// The last `seq` that the client applied without a hole before it.
    pub last_seq: u64,
    pending: BTreeMap<u64, Value>,
    /// While a resync runs, keep events at or below `last_seq`. After a runner restart the
    /// new events have small numbers. Then they are not duplicates (see [`SeqBuffer::adopt_stash`]).
    pub hold_old: bool,
    stash: BTreeMap<u64, Value>,
}

impl SeqBuffer {
    pub fn new(last_seq: u64) -> Self {
        Self {
            last_seq,
            pending: BTreeMap::new(),
            hold_old: false,
            stash: BTreeMap::new(),
        }
    }

    pub fn push(&mut self, seq: u64, event: Value) -> Pushed {
        if seq <= self.last_seq {
            if self.hold_old && self.stash.len() < PENDING_LIMIT {
                self.stash.insert(seq, event);
            }
            return Pushed::Duplicate;
        }
        self.pending.insert(seq, event);
        let ready = self.drain();
        if !ready.is_empty() {
            return Pushed::Ready(ready);
        }
        if self.pending.len() > PENDING_LIMIT {
            self.pending.clear();
            return Pushed::Overflow;
        }
        Pushed::Hole
    }

    /// The server restarted its numbers. The held events are new. Move them to the pending
    /// events. Call [`SeqBuffer::reset_to`] next.
    pub fn adopt_stash(&mut self) {
        let stash = std::mem::take(&mut self.stash);
        self.pending.extend(stash);
    }

    /// The held events were real duplicates. Forget them.
    pub fn clear_stash(&mut self) {
        self.stash.clear();
    }

    /// Set the baseline after a reload. Drops buffered events at or below `seq`. Returns the
    /// buffered events that follow `seq` without a hole.
    pub fn reset_to(&mut self, seq: u64) -> Vec<(u64, Value)> {
        self.last_seq = seq;
        self.pending.retain(|s, _| *s > seq);
        self.drain()
    }

    /// `true` if events wait for a missing one.
    pub fn has_hole(&self) -> bool {
        !self.pending.is_empty()
    }

    fn drain(&mut self) -> Vec<(u64, Value)> {
        let mut out = Vec::new();
        while let Some(event) = self.pending.remove(&(self.last_seq + 1)) {
            self.last_seq += 1;
            out.push((self.last_seq, event));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seqs(p: Pushed) -> Vec<u64> {
        match p {
            Pushed::Ready(v) => v.into_iter().map(|(s, _)| s).collect(),
            other => panic!("not ready: {other:?}"),
        }
    }

    #[test]
    fn orders_and_drops_duplicates() {
        let mut b = SeqBuffer::new(0);
        assert_eq!(seqs(b.push(1, json!(1))), [1]);
        assert_eq!(b.push(1, json!(1)), Pushed::Duplicate);
        assert_eq!(b.push(3, json!(3)), Pushed::Hole);
        assert!(b.has_hole());
        assert_eq!(seqs(b.push(2, json!(2))), [2, 3]);
        assert!(!b.has_hole());
    }

    #[test]
    fn reset_keeps_later_events() {
        let mut b = SeqBuffer::new(0);
        assert_eq!(b.push(5, json!(5)), Pushed::Hole);
        assert_eq!(b.push(9, json!(9)), Pushed::Hole);
        let ready: Vec<u64> = b.reset_to(4).into_iter().map(|(s, _)| s).collect();
        assert_eq!(ready, [5]);
        assert_eq!(b.last_seq, 5);
        assert!(b.has_hole());
    }

    #[test]
    fn held_events_become_pending_after_a_reset() {
        let mut b = SeqBuffer::new(100);
        b.hold_old = true;
        assert_eq!(b.push(1, json!(1)), Pushed::Duplicate);
        assert_eq!(b.push(2, json!(2)), Pushed::Duplicate);
        b.adopt_stash();
        let ready: Vec<u64> = b.reset_to(0).into_iter().map(|(s, _)| s).collect();
        assert_eq!(ready, [1, 2]);
        assert_eq!(b.last_seq, 2);
    }

    #[test]
    fn held_events_are_dropped_when_they_are_duplicates() {
        let mut b = SeqBuffer::new(5);
        b.hold_old = true;
        assert_eq!(b.push(3, json!(3)), Pushed::Duplicate);
        b.clear_stash();
        b.adopt_stash();
        assert!(b.reset_to(5).is_empty());
    }

    #[test]
    fn overflow_clears() {
        let mut b = SeqBuffer::new(0);
        let mut last = Pushed::Hole;
        for s in 2..(PENDING_LIMIT as u64 + 4) {
            last = b.push(s, json!(s));
            if last == Pushed::Overflow {
                break;
            }
        }
        assert_eq!(last, Pushed::Overflow);
        assert!(!b.has_hole());
    }
}
