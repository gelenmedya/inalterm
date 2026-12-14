//! The clock motions run on. It follows the real one but never advances more than `MAX_DT` between two ticks, so
//! after a stall (the window was busy, or nothing was drawing for a while) a motion carries on from where it was
//! instead of skipping to its end, and the first frame of a motion that starts after a rest is the start of it.

use std::time::{Duration, Instant};

/// The longest step one tick may take.
pub const MAX_DT: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub struct Clock {
    last: Option<Instant>,
    /// Seconds on the clock's own time, which falls behind the real one only by what the cap took off.
    now: f64,
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock {
    pub const fn new() -> Self {
        Self { last: None, now: 0.0 }
    }

    /// Moves the clock to the real instant `at` (at most `MAX_DT` forward, and never back) and returns the step taken.
    pub fn tick(&mut self, at: Instant) -> Duration {
        let dt = match self.last {
            None => Duration::ZERO,
            Some(last) => at.saturating_duration_since(last).min(MAX_DT),
        };
        self.last = Some(self.last.map_or(at, |last| last.max(at)));
        self.now += dt.as_secs_f64();
        dt
    }

    /// Seconds on the clock; what the motions in `spring` take as `t`.
    pub fn now(&self) -> f64 {
        self.now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_tick_takes_no_time() {
        let mut c = Clock::new();
        assert_eq!(c.tick(Instant::now()), Duration::ZERO);
        assert_eq!(c.now(), 0.0);
    }

    #[test]
    fn ordinary_frames_add_up_to_real_time() {
        let base = Instant::now();
        let mut c = Clock::new();
        c.tick(base);
        for i in 1..=60 {
            c.tick(base + Duration::from_micros(16_667) * i);
        }
        assert!((c.now() - 1.0).abs() < 0.001);
    }

    #[test]
    fn a_stall_is_capped_at_one_step() {
        let base = Instant::now();
        let mut c = Clock::new();
        c.tick(base);
        assert_eq!(c.tick(base + Duration::from_secs(5)), MAX_DT);
        assert_eq!(c.now(), MAX_DT.as_secs_f64());
        // the next ordinary frame is not charged for the stall
        let dt = c.tick(base + Duration::from_secs(5) + Duration::from_millis(16));
        assert_eq!(dt, Duration::from_millis(16));
    }

    #[test]
    fn the_clock_never_runs_back() {
        let base = Instant::now();
        let mut c = Clock::new();
        c.tick(base + Duration::from_millis(100));
        assert_eq!(c.tick(base), Duration::ZERO);
        assert_eq!(c.now(), 0.0);
    }
}
