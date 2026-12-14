//! Easing curves on progress `t` from 0 to 1. Each clamps `t`, so a late frame can't overshoot, and each maps 0 to 0
//! and 1 to exactly 1.

/// Progress of a motion of `duration_secs` after `elapsed_secs`; 1 at once when `animate` is false or the duration is
/// not positive.
pub fn progress(elapsed_secs: f64, duration_secs: f64, animate: bool) -> f32 {
    if !animate || duration_secs.is_nan() || duration_secs <= 0.0 {
        return 1.0;
    }
    (elapsed_secs / duration_secs).clamp(0.0, 1.0) as f32
}

pub fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// Slow at both ends, for a cross-fade.
pub fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fast first, settling gently: a panel arriving.
pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Faster first and longer to settle than the cubic: menus, dialogs and page changes.
pub fn ease_out_quint(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_starts_at_0_and_ends_at_exactly_1() {
        for f in [smoothstep, ease_out_cubic, ease_out_quint] {
            assert_eq!(f(0.0), 0.0);
            assert_eq!(f(1.0), 1.0);
            assert_eq!(f(7.0), 1.0, "a late frame is clamped");
            assert_eq!(f(-1.0), 0.0);
        }
    }

    #[test]
    fn the_out_curves_are_most_of_the_way_in_by_the_middle() {
        assert!(ease_out_cubic(0.5) > 0.8);
        assert!(ease_out_quint(0.5) > ease_out_cubic(0.5));
        assert_eq!(smoothstep(0.5), 0.5);
    }

    #[test]
    fn the_curves_only_rise() {
        for f in [smoothstep, ease_out_cubic, ease_out_quint] {
            let mut last = 0.0;
            for i in 0..=100 {
                let v = f(i as f32 / 100.0);
                assert!(v >= last);
                last = v;
            }
        }
    }

    #[test]
    fn without_animation_progress_is_the_end_at_once() {
        assert_eq!(progress(0.0, 0.16, false), 1.0);
        assert_eq!(progress(0.0, 0.0, true), 1.0);
        assert_eq!(progress(0.08, 0.16, true), 0.5);
        assert_eq!(progress(9.0, 0.16, true), 1.0);
        assert_eq!(lerp(2.0, 4.0, 0.5), 3.0);
    }
}
