//! Abuse guards: request rate limit, replay protection and a lock-out for wrong pairing attempts.
//!
//! All of them take the current time as a parameter (milliseconds from any monotonic origin) so
//! they are deterministic in tests and never read a clock themselves.

use std::collections::VecDeque;

/// Token bucket: `burst` requests at once, refilled at `per_second`.
#[derive(Clone, Debug)]
pub struct RateLimiter {
    burst: f64,
    per_ms: f64,
    tokens: f64,
    last_ms: Option<u64>,
}

impl RateLimiter {
    pub fn new(burst: u32, per_second: u32) -> Self {
        Self {
            burst: f64::from(burst.max(1)),
            per_ms: f64::from(per_second) / 1000.0,
            tokens: f64::from(burst.max(1)),
            last_ms: None,
        }
    }

    /// `true` when one more request is allowed at `now_ms`.
    pub fn allow(&mut self, now_ms: u64) -> bool {
        if let Some(last) = self.last_ms {
            let elapsed = now_ms.saturating_sub(last) as f64;
            self.tokens = (self.tokens + elapsed * self.per_ms).min(self.burst);
        }
        self.last_ms = Some(now_ms);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayError {
    /// Timestamp too far from the local clock (old capture or badly set phone clock).
    Stale,
    /// The same nonce was already used inside the window.
    Replayed,
}

/// Accepts each `(timestamp, nonce)` once and only inside a time window around "now".
#[derive(Clone, Debug)]
pub struct ReplayGuard {
    window_ms: u64,
    max_seen: usize,
    /// `(timestamp_ms, nonce)` of accepted messages, oldest first.
    seen: VecDeque<(u64, u64)>,
}

impl ReplayGuard {
    pub fn new(window_ms: u64, max_seen: usize) -> Self {
        Self {
            window_ms,
            max_seen: max_seen.max(1),
            seen: VecDeque::new(),
        }
    }

    pub fn check(&mut self, timestamp_ms: u64, nonce: u64, now_ms: u64) -> Result<(), ReplayError> {
        let distance = now_ms.abs_diff(timestamp_ms);
        if distance > self.window_ms {
            return Err(ReplayError::Stale);
        }
        // Forget what can no longer be replayed (older than the window).
        while self
            .seen
            .front()
            .is_some_and(|(ts, _)| now_ms.saturating_sub(*ts) > self.window_ms)
        {
            self.seen.pop_front();
        }
        if self.seen.iter().any(|&(ts, n)| n == nonce && ts == timestamp_ms) {
            return Err(ReplayError::Replayed);
        }
        self.seen.push_back((timestamp_ms, nonce));
        // A flood of distinct nonces must not grow memory without bound; dropping the oldest
        // entry only narrows protection for messages that are almost expired anyway.
        while self.seen.len() > self.max_seen {
            self.seen.pop_front();
        }
        Ok(())
    }
}

/// Locks pairing for a while after too many wrong attempts.
#[derive(Clone, Debug)]
pub struct FailureLock {
    max_failures: u32,
    lock_ms: u64,
    failures: u32,
    locked_until: Option<u64>,
}

impl FailureLock {
    pub fn new(max_failures: u32, lock_ms: u64) -> Self {
        Self {
            max_failures: max_failures.max(1),
            lock_ms,
            failures: 0,
            locked_until: None,
        }
    }

    pub fn is_locked(&self, now_ms: u64) -> bool {
        self.locked_until.is_some_and(|until| now_ms < until)
    }

    pub fn record_failure(&mut self, now_ms: u64) {
        if self.is_locked(now_ms) {
            return;
        }
        self.failures += 1;
        if self.failures >= self.max_failures {
            self.locked_until = Some(now_ms.saturating_add(self.lock_ms));
            self.failures = 0;
        }
    }

    pub fn record_success(&mut self) {
        self.failures = 0;
        self.locked_until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_allows_a_burst_then_refills_over_time() {
        let mut rl = RateLimiter::new(3, 2); // 3 at once, 2 per second
        assert!(rl.allow(0) && rl.allow(0) && rl.allow(0));
        assert!(!rl.allow(0), "burst exhausted");
        assert!(!rl.allow(400), "0.8 token is not enough");
        assert!(rl.allow(500), "1 token after 500 ms at 2/s");
        assert!(!rl.allow(500));
        // A long pause refills up to the burst, never beyond it.
        assert!(rl.allow(60_000) && rl.allow(60_000) && rl.allow(60_000));
        assert!(!rl.allow(60_000));
    }

    #[test]
    fn rate_limiter_survives_a_clock_that_goes_backwards() {
        let mut rl = RateLimiter::new(1, 1);
        assert!(rl.allow(10_000));
        assert!(!rl.allow(5_000), "no refill from negative elapsed time");
    }

    #[test]
    fn replay_guard_accepts_once_and_only_inside_the_window() {
        let mut g = ReplayGuard::new(60_000, 8);
        assert_eq!(g.check(100_000, 1, 100_500), Ok(()));
        assert_eq!(g.check(100_000, 1, 100_600), Err(ReplayError::Replayed));
        assert_eq!(g.check(100_000, 2, 100_600), Ok(()), "a different nonce is fine");
        assert_eq!(g.check(30_000, 3, 100_600), Err(ReplayError::Stale), "too old");
        assert_eq!(g.check(200_000, 4, 100_600), Err(ReplayError::Stale), "too far in the future");
    }

    #[test]
    fn replay_guard_forgets_expired_entries_and_stays_bounded() {
        let mut g = ReplayGuard::new(1_000, 4);
        for n in 0..50 {
            assert_eq!(g.check(10_000, n, 10_000), Ok(()));
            assert!(g.seen.len() <= 4);
        }
        // Once the window has passed, the old timestamp is stale anyway.
        assert_eq!(g.check(10_000, 1, 20_000), Err(ReplayError::Stale));
        assert_eq!(g.check(20_000, 1, 20_000), Ok(()));
        assert!(g.seen.len() <= 1, "expired entries were dropped");
    }

    #[test]
    fn failure_lock_locks_after_repeated_failures_and_unlocks_on_time() {
        let mut lock = FailureLock::new(3, 60_000);
        lock.record_failure(0);
        lock.record_failure(1);
        assert!(!lock.is_locked(2));
        lock.record_failure(2);
        assert!(lock.is_locked(3));
        assert!(lock.is_locked(59_000));
        assert!(!lock.is_locked(62_001), "lock expires");
        // Failures during the lock do not extend it endlessly.
        lock.record_failure(10);
        assert!(!lock.is_locked(62_001));
    }

    #[test]
    fn a_successful_pairing_resets_the_counter() {
        let mut lock = FailureLock::new(2, 1_000);
        lock.record_failure(0);
        lock.record_success();
        lock.record_failure(1);
        assert!(!lock.is_locked(2), "counter restarted after the success");
        lock.record_failure(2);
        assert!(lock.is_locked(3));
        lock.record_success();
        assert!(!lock.is_locked(3));
    }
}
