//! The PTY worker animates live viewports. After exit the UI clock advances
//! the same session's retained grid until its last wheel movement finishes.
use super::*;
use alacritty_terminal::grid::Dimensions;

pub(crate) const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 120);

/// Fractional rows normally accumulate in the pointer handler. When
/// interrupting a running scroll, use the unrounded pixel destination.
#[derive(Debug, Clone, Copy)]
pub enum WheelMovement {
    Smooth,
    Immediate {
        pixels: f64,
        row_height: f64,
        remainder: f64,
    },
}

/// Live scrollbar coordinates. The first retained history line is row zero,
/// independently of any absolute row numbers in a rendered frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScrollViewport {
    /// Stable across ordinary output and scrolling, but not a change of
    /// screen, dimensions or scrollback retention.
    epoch: u64,
    pub rows: usize,
    pub cols: usize,
    pub history: usize,
    pub offset: usize,
}

impl ScrollViewport {
    /// A drag can span many updates to the history length or offset.
    pub fn same_grid(self, other: Self) -> bool {
        self.epoch == other.epoch && self.rows == other.rows && self.cols == other.cols
    }
}

impl Display {
    fn scroll_viewport(&self) -> Option<ScrollViewport> {
        let state = self.mouse_state();
        let history = self.term.history_size();
        (!state.alternate() && history > 0).then_some(ScrollViewport {
            epoch: self.scrollback_epoch,
            rows: state.rows,
            cols: state.cols,
            history,
            offset: state.offset,
        })
    }

    fn seek_scrollbar(&mut self, start: ScrollViewport, row: usize) -> Option<bool> {
        let now = self.scroll_viewport()?;
        if !now.same_grid(start) || start.history == 0 {
            return None;
        }
        self.motion.cancel();
        // Keep the pointer's fraction of the track as new output arrives.
        // Both ends still reach the oldest and newest lines exactly.
        let top = (row.min(start.history) as f64 * now.history as f64 / start.history as f64)
            .round() as usize;
        let target = now.history.saturating_sub(top);
        Some(self.move_view(target as isize - now.offset as isize))
    }
}

impl Terminal {
    fn history_grid(&self) -> Option<std::sync::MutexGuard<'_, Display>> {
        if !self.shared.exited.load(Ordering::Acquire) {
            return None;
        }
        let display = self.shared.source.0.lock().ok()?;
        (!self.shared.closing.load(Ordering::Acquire)).then_some(display)
    }

    /// Next local animation frame after the PTY worker hands off this grid.
    pub fn history_scroll_deadline(&self) -> Option<Instant> {
        self.history_grid()?.motion.deadline()
    }

    /// Advance due local history animation without sending input to the PTY.
    pub fn tick_history_scroll(&self, now: Instant) {
        let Some(mut display) = self.history_grid() else {
            return;
        };
        if display.motion.deadline().is_some_and(|at| at <= now) && display.tick_scroll(now) {
            self.shared.publish(&display);
        }
    }

    /// Query the grid without cloning its glyphs or consuming a pending paint.
    pub fn scroll_viewport(&self) -> Option<ScrollViewport> {
        self.shared.source.0.lock().unwrap().scroll_viewport()
    }

    /// Dragging a local scrollbar never sends input to the foreground program.
    /// Validate the viewport under the same lock as the change, even after exit.
    pub fn seek_scrollbar(&self, start: ScrollViewport, row: usize) -> bool {
        let mut display = self.shared.source.0.lock().unwrap();
        if self.shared.closing.load(Ordering::Acquire) {
            return false;
        }
        let Some(changed) = display.seek_scrollbar(start, row) else {
            return false;
        };
        if changed {
            self.request_paint(&mut display);
        }
        true
    }

    pub fn smooth_scrolling(&self) -> bool {
        self.shared.source.0.lock().unwrap().motion.running()
    }

    pub fn cancel_smooth_scroll(&self) {
        self.shared.source.0.lock().unwrap().motion.cancel();
    }

    pub(super) fn request_paint(&self, display: &mut Display) {
        if self.shared.exited.load(Ordering::Acquire) {
            self.shared.publish(display);
        } else if !display.dirty {
            display.dirty = true;
            let _ = self.commands.send(Control::Paint);
            self.wake_worker();
        }
    }

    pub(super) fn resume_live_view(&self) {
        let mut display = self.shared.source.0.lock().unwrap();
        display.motion.cancel();
        if display.term.grid().display_offset() != 0 && display.move_view(isize::MIN) {
            self.request_paint(&mut display);
        }
    }

    /// Scroll only the local view. A queued input crossing a mouse-mode
    /// change is discarded. Return an adjusted fraction only on takeover.
    pub fn scroll_wheel(
        &self,
        expected: mouse::State,
        lines: isize,
        movement: WheelMovement,
    ) -> Option<f64> {
        let mut display = self.shared.source.0.lock().unwrap();
        let state = display.mouse_state();
        let exited = self.shared.exited.load(Ordering::Acquire);
        if self.shared.closing.load(Ordering::Acquire)
            || state.mode != expected.mode
            || state.rows != expected.rows
            || state.cols != expected.cols
            || (!exited && state.forwards_wheel())
        {
            return None;
        }
        let running = display.motion.running();
        let (moved, remainder) = display.local_wheel(lines, movement, !exited, Instant::now());
        if moved {
            self.request_paint(&mut display);
        }
        if !exited && !running && display.motion.running() {
            let _ = self.commands.send(Control::Animate);
            self.wake_worker();
        }
        remainder
    }
}

impl Display {
    fn local_wheel(
        &mut self,
        lines: isize,
        movement: WheelMovement,
        live: bool,
        now: Instant,
    ) -> (bool, Option<f64>) {
        let state = self.mouse_state();
        let history = self.term.history_size();
        let current = history.saturating_sub(state.offset);
        if state.alternate() || (live && state.reporting()) {
            self.motion.cancel();
        } else {
            match movement {
                WheelMovement::Smooth => {
                    if lines != 0 {
                        self.motion.start(current, history, state.rows, lines, now);
                    }
                    return (false, None);
                }
                WheelMovement::Immediate {
                    pixels,
                    row_height,
                    remainder,
                } => {
                    if let Some((row, fraction)) = self
                        .motion
                        .interrupt(current, history, pixels, row_height, remainder)
                    {
                        let changed =
                            row != current && self.move_view(current as isize - row as isize);
                        return (changed, Some(fraction));
                    }
                }
            }
        }
        (lines != 0 && self.move_view(lines), None)
    }

    pub(crate) fn tick_scroll(&mut self, now: Instant) -> bool {
        let history = self.term.history_size();
        let current = history.saturating_sub(self.term.grid().display_offset());
        self.motion
            .tick(current, history, now)
            .is_some_and(|row| self.move_view(current as isize - row as isize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Display {
        let (tx, _) = mpsc::sync_channel(16);
        let mut grid = Display::new(6, 40, 100, tx);
        for i in 0..41 {
            grid.process(format!("row{i}\r\n").as_bytes());
        }
        assert_eq!(grid.term.history_size(), 36);
        grid
    }

    #[test]
    fn retained_history_rearms_rounded_frames_without_worker_messages_or_repaints() {
        let mut h = crate::mouse_tests::Harness::new(1);
        let (tx, rx) = mpsc::channel();
        h.term.commands = tx;
        h.feed(&b"line\r\n".repeat(30));
        let state = h.feed(b"\x1b[?1000h");
        assert!(state.reporting());
        let t = &h.term;
        t.scroll_wheel(state, 1, WheelMovement::Smooth);
        assert!(!t.smooth_scrolling());
        t.shared.exited.store(true, Ordering::Release);
        t.shared.finish_output();
        let original = t.frame();
        let mut stale = state;
        stale.rows += 1;
        t.scroll_wheel(stale, 1, WheelMovement::Smooth);
        assert_eq!(t.history_scroll_deadline(), None);
        t.scroll_wheel(state, 1, WheelMovement::Smooth);
        let first = t.history_scroll_deadline().unwrap();
        t.tick_history_scroll(first - Duration::from_millis(1));
        assert_eq!(t.history_scroll_deadline(), Some(first));
        t.tick_history_scroll(first);
        assert_eq!(t.history_scroll_deadline(), Some(first + FRAME));
        t.tick_history_scroll(first);
        assert!(!t.shared.pending.load(Ordering::Acquire));
        assert_eq!(t.frame(), original);
        t.tick_history_scroll(first + Duration::from_millis(150));
        assert_eq!(t.history_scroll_deadline(), None);
        assert!(t.shared.pending.load(Ordering::Acquire));
        let frame = t.frame();
        assert_eq!(frame.scrollback, 1);
        assert_eq!(frame.cursor, None);
        t.tick_history_scroll(first + Duration::from_secs(1));
        assert!(!t.shared.pending.load(Ordering::Acquire));
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        h.expect(&[]);
    }

    #[test]
    fn retained_history_merges_reverses_and_yields_to_touchpad_at_the_boundary() {
        let mut d = grid();
        let now = Instant::now();
        d.local_wheel(6, WheelMovement::Smooth, false, now);
        d.local_wheel(
            4,
            WheelMovement::Smooth,
            false,
            now + Duration::from_millis(3),
        );
        assert_eq!(d.motion.deadline(), Some(now + FRAME));
        assert!(d.tick_scroll(now + FRAME));
        assert!((1..10).contains(&d.mouse_state().offset));
        d.local_wheel(-10, WheelMovement::Smooth, false, now + FRAME);
        assert!(d.tick_scroll(now + Duration::from_millis(150)));
        assert_eq!(d.mouse_state().offset, 0);
        assert_eq!(d.motion.deadline(), None);

        let next = now + Duration::from_secs(1);
        d.local_wheel(isize::MAX, WheelMovement::Smooth, false, next);
        let pixels = |pixels| WheelMovement::Immediate {
            pixels,
            row_height: 20.,
            remainder: 0.,
        };
        assert_eq!(
            d.local_wheel(2, pixels(40.), false, next),
            (false, Some(0.))
        );
        assert_eq!(d.motion.deadline(), Some(next + FRAME));
        assert_eq!(
            d.local_wheel(0, pixels(-5.), false, next),
            (true, Some(-0.25))
        );
        assert_eq!(d.mouse_state().offset, 36);
        assert_eq!(d.motion.deadline(), None);
        assert!(!d.tick_scroll(next + FRAME));
        d.local_wheel(1, WheelMovement::Smooth, false, next);
        assert_eq!(d.motion.deadline(), None);
    }

    #[test]
    fn retained_scrollbar_closing_and_alternate_screen_retire_local_ticks() {
        let h = crate::mouse_tests::Harness::new(1);
        let state = h.feed(&b"line\r\n".repeat(30));
        let t = &h.term;
        t.shared.exited.store(true, Ordering::Release);
        t.scroll_wheel(state, 12, WheelMovement::Smooth);
        let end = t.history_scroll_deadline().unwrap() + Duration::from_secs(1);
        assert!(t.seek_scrollbar(t.scroll_viewport().unwrap(), 0));
        assert_eq!(t.history_scroll_deadline(), None);
        t.tick_history_scroll(end);
        let top = t.scroll_viewport().unwrap();
        assert_eq!(top.offset, top.history);
        t.scroll_wheel(t.mouse_state(), -8, WheelMovement::Smooth);
        let due = t.history_scroll_deadline().unwrap();
        t.shared.closing.store(true, Ordering::Release);
        assert_eq!(t.history_scroll_deadline(), None);
        t.tick_history_scroll(due + Duration::from_secs(1));
        assert_eq!(t.scroll_viewport(), Some(top));

        let mut d = grid();
        d.process(b"\x1b[?1049h");
        assert!(d.mouse_state().alternate());
        d.local_wheel(8, WheelMovement::Smooth, false, Instant::now());
        assert_eq!(d.motion.deadline(), None);
    }

    #[test]
    fn scrollbar_follows_growing_and_trimmed_history_without_using_absolute_rows() {
        let mut d = grid();
        let start = d.scroll_viewport().unwrap();
        d.local_wheel(12, WheelMovement::Smooth, true, Instant::now());
        assert!(d.motion.running());
        assert_eq!(d.seek_scrollbar(start, start.history), Some(false));
        assert!(!d.motion.running());
        for _ in 0..12 {
            d.process(b"next\r\n");
        }
        assert_eq!(d.seek_scrollbar(start, start.history / 2), Some(true));
        assert_eq!(d.mouse_state().offset, 24);
        for _ in 0..100 {
            d.process(b"more\r\n");
        }
        assert!(d.base() > 0);
        assert_eq!(d.seek_scrollbar(start, start.history / 2), Some(true));
        assert_eq!(d.mouse_state().offset, 50);
        assert_eq!(d.seek_scrollbar(start, 0), Some(true));
        assert_eq!(d.mouse_state().offset, 100);
        assert_eq!(d.seek_scrollbar(start, usize::MAX), Some(true));
        assert_eq!(d.mouse_state().offset, 0);
    }

    #[test]
    fn old_slider_cannot_address_a_reconfigured_history_or_a_different_pty() {
        let mut d = grid();
        let start = d.scroll_viewport().unwrap();
        assert_eq!(grid().seek_scrollbar(start, 0), None);
        assert!(!d.set_scrollback(100));
        assert_eq!(d.seek_scrollbar(start, 0), Some(true));
        assert!(d.set_scrollback(5));
        assert!(d.set_scrollback(100));
        assert_eq!(d.seek_scrollbar(start, 5), None);
        assert_eq!(d.mouse_state().offset, 5);
        let now = d.scroll_viewport().unwrap();
        assert_eq!(d.seek_scrollbar(now, 5), Some(true));
        d.process(b"\x1b[?1049h\x1b[?1049l");
        assert_eq!(d.seek_scrollbar(now, 0), None);
    }

    #[test]
    fn scrollbar_refuses_alternate_empty_and_resized_views() {
        let mut d = grid();
        let start = d.scroll_viewport().unwrap();
        d.process(b"\x1b[?1049h");
        assert_eq!(d.seek_scrollbar(start, 0), None);
        assert_eq!(d.scroll_viewport(), None);
        d.process(b"\x1b[?1049l");
        d.update(Control::Resize(size(7, 40)));
        assert!(d.scroll_viewport().is_some());
        assert_eq!(d.seek_scrollbar(start, 0), None);
        d.update(Control::Clear);
        assert!(d.scroll_viewport().is_none());
    }

    #[test]
    fn only_visible_row_changes_invalidate_mouse_coordinates() {
        let mut d = grid();
        let now = Instant::now();
        let before = d.mouse_state();
        let initial = d.frame();
        let end = now + Duration::from_millis(130);
        assert_eq!(
            d.local_wheel(12, WheelMovement::Smooth, true, now),
            (false, None)
        );
        assert_eq!(before, d.mouse_state());
        assert!(d.tick_scroll(now + Duration::from_millis(10)));
        let moved = d.mouse_state();
        assert_ne!(before.epoch, moved.epoch);
        assert!(moved.offset > 0 && moved.offset < 12);
        assert!(!d.tick_scroll(now + Duration::from_millis(10)));
        assert_eq!(moved, d.mouse_state());
        d.local_wheel(4, WheelMovement::Smooth, true, now);
        d.tick_scroll(end);
        let frame = d.frame();
        assert_eq!((frame.scrollback, frame.top), (16, initial.top - 16));
        assert_eq!(initial.revision, frame.revision);
        assert!(!d.motion.running());
        assert!(!d.tick_scroll(end + Duration::from_secs(1)));
    }

    #[test]
    fn a_fractional_touchpad_gesture_takes_over_even_before_the_first_frame() {
        let mut d = grid();
        let now = Instant::now();
        d.local_wheel(10, WheelMovement::Smooth, true, now);
        let pixel = WheelMovement::Immediate {
            pixels: -5.,
            row_height: 20.,
            remainder: 0.,
        };
        assert_eq!(d.local_wheel(0, pixel, true, now), (true, Some(-0.25)));
        assert_eq!(d.frame().scrollback, 10);
        assert!(!d.motion.running());
        assert!(!d.tick_scroll(now + Duration::from_secs(1)));
    }

    #[test]
    fn explicit_navigation_and_mode_transitions_retire_pending_frames() {
        let now = Instant::now();
        for command in [
            Control::Scroll(2),
            Control::Resize(size(6, 30)),
            Control::Clear,
            Control::Reveal(4, 41),
        ] {
            let mut d = grid();
            d.local_wheel(10, WheelMovement::Smooth, true, now);
            assert!(d.motion.running());
            d.update(command);
            let after = d.frame();
            assert!(!d.motion.running());
            assert!(!d.tick_scroll(now + Duration::from_secs(1)));
            assert_eq!(d.frame(), after);
        }
        for mode in [1000, 1049] {
            let mut d = grid();
            d.local_wheel(10, WheelMovement::Smooth, true, now);
            d.process(format!("\x1b[?{mode}h\x1b[?{mode}l").as_bytes());
            assert!(!d.motion.running());
            assert!(!d.tick_scroll(now + Duration::from_secs(1)));
            assert_eq!(d.frame().scrollback, 0);
        }
    }

    #[test]
    fn intermediate_new_output_cannot_displace_the_readers_viewport() {
        let now = Instant::now();
        let mut d = grid();
        d.local_wheel(10, WheelMovement::Smooth, true, now);
        d.tick_scroll(now + Duration::from_millis(20));
        d.process(b"next\r\n");
        d.tick_scroll(now + Duration::from_millis(130));
        assert_eq!(d.frame().top, 26);
        d.local_wheel(6, WheelMovement::Smooth, true, now);
        d.process(&b"many\r\n".repeat(120));
        assert!(!d.motion.running());
        let before = d.frame();
        d.tick_scroll(now + Duration::from_secs(1));
        assert_eq!(d.frame(), before);
    }
}
