//! A short eased move between 0 and 1: something fading and rising in (a dialog, the command palette) or out again.
//! Where it stands is a function of the instant asked about, so it is as long on a fast display as on a slow one; a
//! reversal half way starts from where it is.

use std::time::{Duration, Instant};

use super::ease::{ease_out_quint, lerp, progress};

#[derive(Clone, Copy, Debug)]
pub struct Fade {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
    animate: bool,
}

impl Fade {
    /// Resting at `value` (0 or 1).
    pub fn at(value: f32, now: Instant) -> Self {
        Self { from: value, to: value, start: now, duration: Duration::ZERO, animate: false }
    }

    /// Where it stands at `now`, 0..=1.
    pub fn value(&self, now: Instant) -> f32 {
        let t = progress(now.saturating_duration_since(self.start).as_secs_f64(), self.duration.as_secs_f64(), self.animate);
        lerp(self.from, self.to, ease_out_quint(t)).clamp(0.0, 1.0)
    }

    /// Heads for `to` over `duration`, from where it is now. With `animate` false it is there at once.
    pub fn go(&mut self, to: f32, duration: Duration, now: Instant, animate: bool) {
        self.from = self.value(now);
        self.to = to;
        self.start = now;
        self.duration = duration;
        self.animate = animate;
    }

    /// Whether it has not reached its end yet: another frame is wanted.
    pub fn moving(&self, now: Instant) -> bool {
        self.animate && now.saturating_duration_since(self.start) < self.duration
    }

    pub fn target(&self) -> f32 {
        self.to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: Duration = Duration::from_millis(160);

    #[test]
    fn it_starts_where_it_was_and_ends_exactly_at_the_target() {
        let t0 = Instant::now();
        let mut f = Fade::at(0.0, t0);
        f.go(1.0, D, t0, true);
        assert_eq!(f.value(t0), 0.0);
        assert!(f.moving(t0));
        assert!(f.value(t0 + D / 2) > 0.8, "an out curve is most of the way in by the middle");
        assert_eq!(f.value(t0 + D), 1.0);
        assert_eq!(f.value(t0 + D * 9), 1.0, "a late frame does not overshoot");
        assert!(!f.moving(t0 + D));
    }

    #[test]
    fn without_animation_it_is_at_the_end_at_once() {
        let t0 = Instant::now();
        let mut f = Fade::at(0.0, t0);
        f.go(1.0, D, t0, false);
        assert_eq!(f.value(t0), 1.0);
        assert!(!f.moving(t0));
        f.go(0.0, D, t0, false);
        assert_eq!(f.value(t0), 0.0);
    }

    #[test]
    fn a_reversal_half_way_starts_from_where_it_is() {
        let t0 = Instant::now();
        let mut f = Fade::at(0.0, t0);
        f.go(1.0, D, t0, true);
        let mid = t0 + D / 4;
        let here = f.value(mid);
        f.go(0.0, D, mid, true);
        assert_eq!(f.value(mid), here, "no jump at the turn");
        assert_eq!(f.value(mid + D), 0.0);
        assert_eq!(f.target(), 0.0);
    }
}
