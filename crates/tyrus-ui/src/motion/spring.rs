//! A damped spring in closed form. Where it is at time `t` is a formula, not a sum of frames, so it is the same at any
//! frame rate, and a motion that is moved to a new target half way carries its position and speed over: no jump, no
//! restart.

/// Closer to the target than this, and slower than `REST_SPEED`, and the motion is over: the value is then the target
/// exactly, so a spring "ends at 1", not at 0.9998.
const REST_DISTANCE: f64 = 5e-4;
const REST_SPEED: f64 = 5e-3;

/// How a spring moves: its natural frequency in radians a second (higher is quicker) and its damping ratio (1 settles
/// without overshoot, below 1 swings past the target and back).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub omega: f64,
    pub zeta: f64,
}

impl Spring {
    pub const fn new(omega: f64, zeta: f64) -> Self {
        Self { omega, zeta }
    }

    /// No bounce.
    pub const fn critical(omega: f64) -> Self {
        Self { omega, zeta: 1.0 }
    }

    /// Position and speed `t` seconds after leaving `x0` at speed `v0` for `target`.
    pub fn eval(self, x0: f64, v0: f64, target: f64, t: f64) -> (f64, f64) {
        let t = t.max(0.0);
        let a = x0 - target;
        let (w, z) = (self.omega.max(1e-6), self.zeta.max(1e-6));
        if (z - 1.0).abs() < 1e-9 {
            // critically damped: (a + b t) e^(-w t)
            let b = v0 + w * a;
            let e = (-w * t).exp();
            return (target + (a + b * t) * e, (b - w * (a + b * t)) * e);
        }
        if z < 1.0 {
            // under damped: a decaying swing at the damped frequency
            let wd = w * (1.0 - z * z).sqrt();
            let k = z * w;
            let b = (v0 + k * a) / wd;
            let e = (-k * t).exp();
            let (s, c) = (wd * t).sin_cos();
            let x = target + e * (a * c + b * s);
            let v = e * ((b * wd - k * a) * c - (a * wd + k * b) * s);
            return (x, v);
        }
        // over damped: two decaying exponentials
        let root = (z * z - 1.0).sqrt();
        let (r1, r2) = (-w * (z - root), -w * (z + root));
        let c2 = (v0 - r1 * a) / (r2 - r1);
        let c1 = a - c2;
        let (e1, e2) = ((r1 * t).exp(), (r2 * t).exp());
        (target + c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
    }
}

/// One animated number. Times are seconds on the same clock (see `clock`).
#[derive(Clone, Copy, Debug)]
pub struct Motion {
    spring: Spring,
    from: f64,
    speed: f64,
    target: f64,
    start: f64,
}

impl Motion {
    /// At rest at `value`.
    pub fn at(spring: Spring, value: f32) -> Self {
        Self { spring, from: value as f64, speed: 0.0, target: value as f64, start: 0.0 }
    }

    /// Sends it to `target` from wherever it is at `now`, with the speed it has: a reversal half way is smooth.
    /// With `animate` false it is at the target at once and at rest.
    pub fn set_target(&mut self, target: f32, now: f64, animate: bool) {
        let target = target as f64;
        if !animate {
            *self = Self { from: target, speed: 0.0, target, start: now, ..*self };
            return;
        }
        if target == self.target {
            return;
        }
        let (x, v) = self.state(now);
        *self = Self { from: x, speed: v, target, start: now, ..*self };
    }

    /// Moves the value by `delta` at `now` and keeps its speed and its target: what it is attached to jumped (a row
    /// that was given a new place), and it carries on from the same screen position without a break in its speed.
    pub fn displace(&mut self, delta: f32, now: f64) {
        let (x, v) = self.state(now);
        *self = Self { from: x + delta as f64, speed: v, start: now, ..*self };
    }

    fn state(&self, now: f64) -> (f64, f64) {
        let (x, v) = self.spring.eval(self.from, self.speed, self.target, now - self.start);
        if (x - self.target).abs() < REST_DISTANCE && v.abs() < REST_SPEED {
            (self.target, 0.0)
        } else {
            (x, v)
        }
    }

    pub fn value(&self, now: f64) -> f32 {
        self.state(now).0 as f32
    }

    pub fn velocity(&self, now: f64) -> f32 {
        self.state(now).1 as f32
    }

    /// Whether a frame is still needed: false once it is at its target.
    pub fn running(&self, now: f64) -> bool {
        let (x, v) = self.state(now);
        x != self.target || v != 0.0
    }

    pub fn target(&self) -> f32 {
        self.target as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::clock::Clock;
    use std::time::{Duration, Instant};

    const SPRINGS: [Spring; 3] = [Spring::critical(18.0), Spring::new(22.0, 0.82), Spring::new(14.0, 2.5)];

    #[test]
    fn a_spring_ends_at_exactly_its_target() {
        for s in SPRINGS {
            let mut m = Motion::at(s, 0.0);
            m.set_target(1.0, 0.0, true);
            assert!(m.running(0.05), "{s:?}");
            assert!(!m.running(5.0), "{s:?}");
            assert_eq!(m.value(5.0), 1.0, "{s:?}");
            assert_eq!(m.velocity(5.0), 0.0);
        }
    }

    #[test]
    fn a_critical_spring_never_passes_the_target_and_a_loose_one_does() {
        let mut tight = Motion::at(Spring::critical(20.0), 0.0);
        let mut loose = Motion::at(Spring::new(20.0, 0.3), 0.0);
        tight.set_target(1.0, 0.0, true);
        loose.set_target(1.0, 0.0, true);
        let samples: Vec<f64> = (0..400).map(|i| i as f64 / 200.0).collect();
        assert!(samples.iter().all(|&t| tight.value(t) <= 1.0));
        assert!(samples.iter().any(|&t| loose.value(t) > 1.05));
    }

    #[test]
    fn the_value_is_the_same_at_two_frame_rates() {
        for s in SPRINGS {
            let mut m = Motion::at(s, 0.0);
            m.set_target(1.0, 0.0, true);
            let run = |hz: u64| {
                let base = Instant::now();
                let mut clock = Clock::new();
                clock.tick(base);
                // one tenth of a second at `hz`
                for i in 1..=hz / 10 {
                    clock.tick(base + Duration::from_nanos(1_000_000_000 / hz * i));
                }
                m.value(clock.now())
            };
            // 60 and 144 do not both land on exactly 0.1 s: compare what the formula says at each one's own time
            let (a, b) = (run(60), run(240));
            assert!((a - b).abs() < 0.01, "{s:?}: {a} {b}");
            assert!((m.value(0.1) - run(240)).abs() < 0.002);
        }
    }

    #[test]
    fn without_animation_the_end_state_comes_at_once() {
        let mut m = Motion::at(Spring::critical(18.0), 0.0);
        m.set_target(1.0, 3.0, false);
        assert_eq!(m.value(3.0), 1.0);
        assert!(!m.running(3.0));
        // and a motion under way is cut to its end
        let mut m = Motion::at(Spring::critical(18.0), 0.0);
        m.set_target(1.0, 0.0, true);
        m.set_target(2.0, 0.05, false);
        assert_eq!((m.value(0.05), m.running(0.05)), (2.0, false));
    }

    #[test]
    fn a_reversal_half_way_keeps_position_and_speed() {
        for s in SPRINGS {
            let mut m = Motion::at(s, 0.0);
            m.set_target(1.0, 0.0, true);
            let (x, v) = (m.value(0.08), m.velocity(0.08));
            m.set_target(0.0, 0.08, true);
            assert!((m.value(0.08) - x).abs() < 1e-6, "{s:?}");
            assert!((m.velocity(0.08) - v).abs() < 1e-4, "{s:?}");
            // it carries on from there and ends at the new target
            assert_eq!(m.value(9.0), 0.0);
        }
    }

    #[test]
    fn a_displaced_motion_keeps_its_speed_and_still_ends_at_its_target() {
        for s in SPRINGS {
            let mut m = Motion::at(s, 3.0);
            m.set_target(0.0, 0.0, true);
            let (x, v) = (m.value(0.06), m.velocity(0.06));
            m.displace(2.0, 0.06);
            assert!((m.value(0.06) - (x + 2.0)).abs() < 1e-6, "{s:?}");
            assert!((m.velocity(0.06) - v).abs() < 1e-4, "{s:?}");
            assert_eq!((m.target(), m.value(9.0)), (0.0, 0.0));
        }
    }

    #[test]
    fn a_motion_already_there_is_not_running() {
        let mut m = Motion::at(Spring::critical(18.0), 4.0);
        assert!(!m.running(0.0));
        m.set_target(4.0, 0.0, true);
        assert!(!m.running(0.0));
        assert_eq!(m.target(), 4.0);
    }

    #[test]
    fn a_stall_does_not_skip_the_motion() {
        // the clock takes at most 50 ms of a long gap, so the first frame after a stall is still near the start
        let base = Instant::now();
        let mut clock = Clock::new();
        clock.tick(base);
        let mut m = Motion::at(Spring::critical(18.0), 0.0);
        m.set_target(1.0, clock.now(), true);
        clock.tick(base + Duration::from_secs(2));
        assert!(m.running(clock.now()));
        assert!(m.value(clock.now()) < 0.8);
    }
}
