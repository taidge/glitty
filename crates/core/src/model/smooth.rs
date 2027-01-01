//! Per-session terminal wheel animation. Positions count downwards from
//! the oldest retained row. The owner supplies the clock and applies ticks.

use crate::scrolling::FRAME;
use std::time::{Duration, Instant};

const DURATION: Duration = Duration::from_millis(125);
const LEAD: Duration = Duration::from_millis(10);

#[derive(Default)]
pub(crate) struct Motion {
    active: Option<Scroll>,
}

struct Scroll {
    from: usize,
    to: usize,
    applied: usize,
    rows: usize,
    started: Instant,
    next_frame: Instant,
}

impl Motion {
    pub(crate) fn running(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.active.as_ref().map(|scroll| scroll.next_frame)
    }

    pub(crate) fn cancel(&mut self) {
        self.active = None;
    }

    // A manual scroll or history eviction can make the stored coordinates
    // obsolete even before the first frame moves by a complete row.
    fn current(&mut self, current: usize, history: usize) -> Option<&mut Scroll> {
        if self.active.as_ref().is_some_and(|s| {
            s.applied != current || current > history || s.from > history || s.to > history
        }) {
            self.cancel();
        }
        self.active.as_mut()
    }

    pub(crate) fn start(
        &mut self,
        current: usize,
        history: usize,
        rows: usize,
        lines: isize,
        now: Instant,
    ) {
        if current > history || rows == 0 {
            self.cancel();
            return;
        }
        if self.active.as_ref().is_some_and(|s| s.rows != rows) {
            self.cancel();
        }
        // Accumulate from the pending destination but animate from the
        // displayed row. Reversing direction must never jump the viewport.
        let base = self.current(current, history).map_or(current, |s| s.to);
        if lines == 0 {
            return;
        }
        let target = if lines > 0 {
            base.saturating_sub(lines.unsigned_abs())
        } else {
            base.saturating_add(lines.unsigned_abs()).min(history)
        };
        if target == current {
            self.cancel();
        } else if target != base {
            // Repeated notches retarget the curve without postponing a
            // scheduled frame, even when input arrives faster than 120 Hz.
            let next_frame = self.deadline().unwrap_or(now + FRAME);
            self.active = Some(Scroll {
                from: current,
                to: target,
                applied: current,
                rows,
                started: now,
                next_frame,
            });
        }
    }

    /// Emit only new rows. A rounded frame may reach its destination early,
    /// so running() rather than the return value determines frame scheduling.
    pub(crate) fn tick(&mut self, current: usize, history: usize, now: Instant) -> Option<usize> {
        let scroll = self.current(current, history)?;
        let elapsed = now.saturating_duration_since(scroll.started);
        let next = if elapsed >= DURATION {
            let target = scroll.to;
            self.cancel();
            target
        } else {
            // A short scroll may round to the same row for several frames.
            // Schedule from the actual tick, without replaying missed frames.
            scroll.next_frame = now + FRAME;
            // Give the curve a 10 ms head start without subtracting from an
            // Instant. A delayed tick must not move the display backwards.
            let t = (elapsed + LEAD).as_secs_f64() / (DURATION + LEAD).as_secs_f64();
            let row = scroll.position(t).round() as usize;
            scroll.applied = row.clamp(current.min(scroll.to), current.max(scroll.to));
            scroll.applied
        };
        (next != current).then_some(next)
    }

    /// Apply immediate trackpad input in pixels relative to the pending
    /// destination. Compare before rounding so that a small inward gesture
    /// interrupts the animation even if it rounds to the same destination.
    pub(crate) fn interrupt(
        &mut self,
        current: usize,
        history: usize,
        pixels: f64,
        row_height: f64,
        remainder: f64,
    ) -> Option<(usize, f64)> {
        let base = self.current(current, history)?.to as f64;
        if !pixels.is_finite()
            || !row_height.is_finite()
            || row_height <= 0.
            || !remainder.is_finite()
        {
            return None;
        }
        if pixels == 0. {
            return Some((current, remainder));
        }
        let delta = pixels.signum() * pixels.abs().ceil() / row_height;
        let target = (base - remainder - delta).clamp(0., history as f64);
        let rounded = target.round();
        let carry = rounded - target;
        if target == base {
            return Some((current, carry));
        }
        self.cancel();
        Some((rounded as usize, carry))
    }
}

impl Scroll {
    fn position(&self, t: f64) -> f64 {
        let from = self.from as f64;
        let to = self.to as f64;
        let rows = self.rows as f64;
        let ease = |a: f64, b: f64, x: f64| a + (b - a) * (1. - (1. - x).powi(3));
        if (to - from).abs() <= 2.5 * rows {
            return ease(from, to, t);
        }

        // Over 2.5 viewports, animate just the first and final 3/4 of a
        // screen, skipping the intervening rows at 33% completion.
        const CUT: f64 = 0.33;
        let edge = (to - from).signum() * 0.75 * rows;
        if t < CUT {
            ease(from, from + edge, t / CUT)
        } else {
            ease(to - edge, to, (t - CUT) / (1. - CUT))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn delayed_frames_rearm_from_now_and_invalidated_positions_drop_the_clock() {
        let mut motion = Motion::default();
        let now = Instant::now();
        assert_eq!(motion.deadline(), None);
        motion.start(12, 12, 6, 1, now);
        assert_eq!(motion.deadline(), Some(now + FRAME));
        let late = now + ms(70);
        assert_eq!(motion.tick(12, 12, late), Some(11));
        assert_eq!(motion.deadline(), Some(late + FRAME));
        assert_eq!(motion.tick(11, 12, late + FRAME), None);
        assert_eq!(motion.deadline(), Some(late + FRAME + FRAME));
        assert_eq!(motion.tick(10, 12, now + ms(100)), None);
        assert_eq!(motion.deadline(), None);
        motion.start(10, 12, 6, -2, now + ms(110));
        assert_eq!(motion.deadline(), Some(now + ms(110) + FRAME));
        motion.cancel();
        assert_eq!(motion.deadline(), None);
    }

    #[test]
    fn short_motion_starts_ten_ms_into_the_curve_and_finishes_at_125ms() {
        let mut motion = Motion::default();
        let now = Instant::now();
        let mut current = 0;
        // Exactly 2.5 viewports still follows the single cubic.
        motion.start(current, 100, 40, -100, now);
        for (time, next) in [(0, 21), (25, 59), (50, 83), (75, 95), (100, 99), (124, 100)] {
            assert_eq!(motion.tick(current, 100, now + ms(time)), Some(next));
            current = next;
            assert_eq!(motion.tick(current, 100, now + ms(time)), None);
            assert!(motion.running());
        }
        assert_eq!(motion.tick(current, 100, now + ms(125)), None);
        assert!(!motion.running());
        assert_eq!(motion.tick(current, 100, now + ms(135)), None);
    }

    #[test]
    fn long_scroll_skips_the_middle_in_either_direction() {
        let now = Instant::now();
        for (from, lines, before, after, to) in [(0, -125, 30, 95, 125), (125, 125, 95, 30, 0)] {
            let mut motion = Motion::default();
            motion.start(from, 125, 40, lines, now);
            assert_eq!(motion.tick(from, 125, now + ms(34)), Some(before));
            assert_eq!(motion.tick(before, 125, now + ms(35)), Some(after));
            assert_eq!(motion.tick(after, 125, now + ms(130)), Some(to));
            assert!(!motion.running());
        }
    }

    #[test]
    fn combine_then_reverse_uses_the_displayed_row_and_extends_the_deadline() {
        let mut motion = Motion::default();
        let now = Instant::now();
        motion.start(100, 100, 20, 5, now);
        motion.start(100, 100, 20, 5, now);
        let mid = motion.tick(100, 100, now + ms(40)).unwrap();
        assert!((91..100).contains(&mid));
        motion.start(mid, 100, 20, -10, now + ms(40));
        let halfway = motion.tick(mid, 100, now + ms(60)).unwrap();
        assert!((mid + 1..100).contains(&halfway));
        assert_eq!(motion.tick(halfway, 100, now + ms(165)), Some(100));
        assert!(!motion.running());

        motion.start(100, 100, 20, 10, now);
        assert_eq!(motion.tick(100, 100, now + ms(112)), Some(90));
        motion.start(90, 100, 20, 10, now + ms(112));
        let next = motion.tick(90, 100, now + ms(128)).unwrap();
        assert!((81..90).contains(&next));
        assert_eq!(motion.tick(next, 100, now + ms(237)), Some(80));
    }

    #[test]
    fn pending_notches_cancel_or_clamp_without_extending_a_boundary_scroll() {
        let now = Instant::now();
        let mut motion = Motion::default();
        motion.start(0, 50, 8, 1, now);
        assert!(!motion.running());
        motion.start(0, 50, 8, -5, now);
        motion.start(0, 50, 8, 5, now);
        assert!(!motion.running());
        motion.start(0, 50, 8, isize::MIN, now);
        motion.start(0, 50, 8, -1, now + ms(110));
        assert_eq!(motion.tick(0, 50, now + ms(125)), Some(50));
        assert!(!motion.running());
        motion.start(50, 50, 8, isize::MAX, now);
        assert_eq!(motion.tick(50, 50, now + ms(125)), Some(0));
        motion.start(0, 0, 8, -1, now);
        assert!(!motion.running());
    }

    #[test]
    fn external_moves_cancellation_and_invalid_history_stop_pending_frames() {
        let mut motion = Motion::default();
        let now = Instant::now();
        for (current, history) in [(21, 100), (20, 21), (20, 10)] {
            motion.start(20, 100, 10, -10, now);
            assert_eq!(motion.tick(current, history, now + ms(1)), None);
            assert!(!motion.running());
        }
        motion.start(20, 100, 10, -10, now);
        assert_eq!(motion.interrupt(21, 100, 5., 20., 0.), None);
        assert!(!motion.running());
        motion.start(20, 100, 10, -10, now);
        motion.start(80, 100, 10, 5, now);
        assert_eq!(motion.tick(80, 100, now + ms(125)), Some(75));
        motion.start(75, 100, 10, 5, now);
        motion.cancel();
        assert_eq!(motion.tick(75, 100, now + ms(125)), None);
        assert_eq!(motion.interrupt(75, 100, 5., 20., 0.), None);
    }

    #[test]
    fn pixels_interrupt_at_future_position_before_rounding_and_carry_the_fraction() {
        let mut motion = Motion::default();
        let now = Instant::now();
        motion.start(0, 100, 20, -10, now);
        // 58.75 pixels are rounded away from zero before conversion to rows.
        let (target, carry) = motion.interrupt(0, 100, -58.75, 20., 0.).unwrap();
        assert_eq!(target, 13);
        assert!((carry - 0.05).abs() < 1e-10);
        assert!(!motion.running());
        assert_eq!(motion.tick(target, 100, now + ms(125)), None);

        motion.start(100, 100, 20, 10, now);
        assert_eq!(motion.interrupt(100, 100, 5., 20., 0.25), Some((90, 0.5)));
        assert!(!motion.running());
        motion.start(90, 100, 20, 5, now);
        assert_eq!(motion.interrupt(90, 100, 5., 20., 0.5), Some((84, -0.25)));
    }

    #[test]
    fn pixel_input_outside_the_boundary_does_not_terminate_an_animation() {
        let mut motion = Motion::default();
        let now = Instant::now();
        for (start, lines, pixels, to) in [(0, -200, -81., 100), (100, 200, 81., 0)] {
            motion.start(start, 100, 40, lines, now);
            assert_eq!(
                motion.interrupt(start, 100, pixels, 20., 0.),
                Some((start, 0.))
            );
            assert!(motion.running());
            let mid = motion.tick(start, 100, now + ms(40)).unwrap();
            assert!((1..100).contains(&mid));
            assert_eq!(motion.tick(mid, 100, now + ms(125)), Some(to));
        }
    }
}
