//! Bounded, replayable event queue.
//!
//! Events get increasing sequence numbers. The phone acknowledges what it has seen; after a
//! dropped connection it asks for everything after its last acknowledged number. When the
//! queue overflowed in the meantime the replay says so (`gap`), and the phone fetches a fresh
//! snapshot instead of trusting an incomplete history.

use std::collections::VecDeque;

use crate::protocol::{EventKind, EventRecord, MAX_EVENT_DETAIL_BYTES};

/// Events kept while the phone is away.
pub const DEFAULT_CAPACITY: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    pub events: Vec<EventRecord>,
    /// Events newer than the requested point were dropped: the phone must resynchronise.
    pub gap: bool,
}

#[derive(Clone, Debug)]
pub struct EventQueue {
    capacity: usize,
    next_seq: u64,
    events: VecDeque<EventRecord>,
}

impl EventQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            next_seq: 1,
            events: VecDeque::new(),
        }
    }

    /// Append an event and return its sequence number. `detail` is cut to a short length so an
    /// event can never carry chat content.
    pub fn push(&mut self, kind: EventKind, session: &str, detail: Option<&str>) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.events.push_back(EventRecord {
            seq,
            kind,
            session: session.to_owned(),
            detail: detail.map(truncate_detail),
        });
        while self.events.len() > self.capacity {
            self.events.pop_front();
        }
        seq
    }

    /// Everything after `after` (the last sequence number the phone has seen; 0 = from the start).
    pub fn since(&self, after: u64) -> Replay {
        let first_kept = self.events.front().map(|e| e.seq);
        let gap = match first_kept {
            // The oldest kept event is newer than the one right after `after`.
            Some(first) => first > after.saturating_add(1),
            // Nothing kept: a gap only if events were emitted at all and `after` is behind them.
            None => self.next_seq > 1 && self.next_seq - 1 > after,
        };
        Replay {
            events: self.events.iter().filter(|e| e.seq > after).cloned().collect(),
            gap,
        }
    }

    /// The phone saw everything up to and including `seq`: drop those events.
    pub fn ack(&mut self, seq: u64) {
        while self.events.front().is_some_and(|e| e.seq <= seq) {
            self.events.pop_front();
        }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Sequence number of the newest event (0 when none was ever pushed).
    pub fn last_seq(&self) -> u64 {
        self.next_seq - 1
    }
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

fn truncate_detail(s: &str) -> String {
    let mut end = s.len().min(MAX_EVENT_DETAIL_BYTES);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(q: &mut EventQueue, n: usize) {
        for _ in 0..n {
            q.push(EventKind::SessionUpdated, "s1", None);
        }
    }

    #[test]
    fn sequence_numbers_increase_and_replay_resumes_after_the_last_seen_one() {
        let mut q = EventQueue::new(16);
        assert_eq!(q.push(EventKind::SessionFinished, "s1", Some("done")), 1);
        assert_eq!(q.push(EventKind::ApprovalNeeded, "s2", Some("Bash")), 2);
        push(&mut q, 2);
        let all = q.since(0);
        assert_eq!(all.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert!(!all.gap);
        let rest = q.since(2);
        assert_eq!(rest.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [3, 4]);
        assert!(!rest.gap);
        assert!(q.since(4).events.is_empty());
        assert_eq!(q.last_seq(), 4);
    }

    #[test]
    fn ack_drops_seen_events_and_replay_stays_consistent() {
        let mut q = EventQueue::new(16);
        push(&mut q, 5);
        q.ack(3);
        assert_eq!(q.len(), 2);
        let replay = q.since(3);
        assert_eq!(replay.events.len(), 2);
        assert!(!replay.gap, "acknowledged events are not a gap");
        // Acknowledging something newer than anything pushed is harmless.
        q.ack(1_000);
        assert!(q.is_empty());
        assert!(!q.since(5).gap);
    }

    #[test]
    fn overflow_is_reported_as_a_gap_not_hidden() {
        let mut q = EventQueue::new(4);
        push(&mut q, 10); // keeps seq 7..=10
        assert_eq!(q.len(), 4);
        let from_start = q.since(0);
        assert!(from_start.gap);
        assert_eq!(from_start.events.first().unwrap().seq, 7);
        assert!(q.since(5).gap, "event 6 is gone");
        assert!(!q.since(6).gap, "nothing between 6 and 7 was lost");
        assert!(!q.since(9).gap);
    }

    #[test]
    fn a_fully_acked_but_non_empty_history_is_not_a_gap_for_an_up_to_date_phone() {
        let mut q = EventQueue::new(4);
        push(&mut q, 3);
        q.ack(3);
        assert!(!q.since(3).gap);
        assert!(q.since(1).gap, "a phone that missed 2..=3 and cannot get them must resync");
    }

    #[test]
    fn details_are_short_and_clean() {
        let mut q = EventQueue::new(4);
        q.push(EventKind::ApprovalNeeded, "s", Some(&format!("{}é\n", "x".repeat(300))));
        let detail = q.since(0).events[0].detail.clone().unwrap();
        assert!(detail.len() <= MAX_EVENT_DETAIL_BYTES);
        assert!(!detail.contains('\n'));
        let mut q = EventQueue::new(4);
        // Multi-byte characters are never cut in half.
        q.push(EventKind::ApprovalNeeded, "s", Some(&"ü".repeat(300)));
        assert!(q.since(0).events[0].detail.as_deref().unwrap().chars().all(|c| c == 'ü'));
    }
}
