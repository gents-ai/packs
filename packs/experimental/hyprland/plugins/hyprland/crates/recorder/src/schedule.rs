//! The frame clock: one frame slot every `1/fps`, starting at the first frame.
//!
//! Every slot produces exactly one frame on the wire (new content, or the
//! previous frame again when the source did not change) or counts as
//! dropped: slots that passed while capture or the encoder were behind are
//! skipped, never bunched up. So `frames + dropped` is the number of slots
//! and the video stays in step with the wall clock as long as nothing drops.

use std::time::{Duration, Instant};

/// Fixed-rate frame slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticker {
    start: Instant,
    period: Duration,
}

impl Ticker {
    /// Slots at `fps` (clamped to 1..=1000) from `start`.
    pub fn new(start: Instant, fps: u32) -> Self {
        Self {
            start,
            period: Duration::from_secs(1) / fps.clamp(1, 1000),
        }
    }

    /// Time between slots.
    pub fn period(&self) -> Duration {
        self.period
    }

    /// When slot `k` is due.
    pub fn at(&self, k: u64) -> Instant {
        self.start + self.period * u32::try_from(k).unwrap_or(u32::MAX)
    }

    /// Time from the start to slot `k`.
    pub fn offset(&self, k: u64) -> Duration {
        self.period * u32::try_from(k).unwrap_or(u32::MAX)
    }

    /// The first slot after `k` that is still in the future (or due now)
    /// at `now`, and how many slots in between were missed.
    pub fn next_after(&self, k: u64, now: Instant) -> (u64, u64) {
        let next = k + 1;
        let elapsed = now.saturating_duration_since(self.start);
        // The latest slot whose time has fully passed.
        let current = (elapsed.as_nanos() / self.period.as_nanos().max(1)) as u64;
        if current <= next {
            return (next, 0);
        }
        // Slots next..current are late; skip all but `current`.
        (current, current - next)
    }

    /// Number of slots for a recording of `max` (the auto-stop).
    pub fn slots_in(&self, max: Duration) -> u64 {
        (max.as_nanos() / self.period.as_nanos().max(1)) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_follow_fps() {
        let t0 = Instant::now();
        let t = Ticker::new(t0, 10);
        assert_eq!(t.period(), Duration::from_millis(100));
        assert_eq!(t.at(0), t0);
        assert_eq!(t.at(25) - t0, Duration::from_millis(2500));
        assert_eq!(t.offset(3), Duration::from_millis(300));
        assert_eq!(
            Ticker::new(t0, 30).period(),
            Duration::from_nanos(33_333_333)
        );
        assert_eq!(
            Ticker::new(t0, 0).period(),
            Duration::from_secs(1),
            "clamped"
        );
        assert_eq!(t.slots_in(Duration::from_secs(60)), 600);
    }

    #[test]
    fn late_slots_are_skipped_and_counted() {
        let t0 = Instant::now();
        let t = Ticker::new(t0, 10);
        // On time (or early): the next slot, nothing missed.
        assert_eq!(t.next_after(3, t0 + Duration::from_millis(350)), (4, 0));
        assert_eq!(t.next_after(3, t0 + Duration::from_millis(410)), (4, 0));
        // 2.5 periods late: slots 4 and 5 are gone, 6 is next.
        assert_eq!(t.next_after(3, t0 + Duration::from_millis(650)), (6, 2));
        // Way behind.
        assert_eq!(t.next_after(0, t0 + Duration::from_millis(1_000)), (10, 9));
    }
}
