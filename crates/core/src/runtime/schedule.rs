//! Common animation, repaint and PTY resize deadlines.
use super::*;

pub(crate) struct Schedule {
    pub(crate) dirty: bool,
    sync: bool,
    paint_at: Instant,
    animate_at: Option<Instant>,
    current: PtySize,
    resize: Option<PtySize>,
    resize_from: Instant,
}

impl Schedule {
    pub(crate) fn new(initial: PtySize) -> Self {
        let now = Instant::now();
        Self {
            dirty: false,
            // The portable reader may receive the start of a synchronized
            // update before the startup handshake publishes the first frame.
            sync: true,
            paint_at: now,
            animate_at: None,
            current: initial,
            resize: None,
            // A resize during ConPTY startup can erase a short-lived child's
            // output. Keep only the latest size and wake even for a silent PTY.
            resize_from: if cfg!(windows) {
                now + Duration::from_millis(120)
            } else {
                now
            },
        }
    }

    pub(crate) fn control(&mut self, shared: &Shared, command: Control) {
        match command {
            Control::Paint => self.dirty = true,
            Control::Process(info) => (shared.notify)(Event::Process(info)),
            Control::Animate => {
                self.animate_at
                    .get_or_insert_with(|| Instant::now() + scrolling::FRAME);
            }
            Control::Resize(size) => {
                self.resize = (self.current != size).then_some(size);
            }
            command => {
                shared.source.0.lock().unwrap().update(command);
                self.dirty = true;
            }
        }
    }

    pub(crate) fn take_resize(&mut self, now: Instant) -> Option<PtySize> {
        if now < self.resize_from {
            return None;
        }
        let next = self.resize.take()?;
        self.current = next;
        Some(next)
    }

    /// None allows the evented driver to sleep until real I/O arrives.
    pub(crate) fn tick(&mut self, shared: &Shared) -> Option<Duration> {
        let now = Instant::now();
        let animate = self.animate_at.is_some_and(|at| at <= now);
        if animate || ((self.dirty || self.sync) && self.paint_at <= now) {
            let mut display = shared.source.0.lock().unwrap();
            let advanced = animate && display.tick_scroll(now);
            if animate {
                self.animate_at = display.motion.running().then_some(now + scrolling::FRAME);
            }
            self.dirty |= display.flush_expired_sync();
            self.sync = display.synchronizing();
            // A consumed snapshot means the host can keep up. If a repaint
            // is still outstanding (slow or hidden view), coalesce the next
            // burst. Idle sessions still have no periodic paint deadline.
            let interval = paint_interval(self.dirty, shared.pending.load(Ordering::Acquire));
            if advanced || self.dirty {
                shared.publish(&display);
                display.dirty = false;
                self.dirty = false;
            }
            self.paint_at = Instant::now() + interval;
        }
        [
            self.animate_at,
            (self.dirty || self.sync).then_some(self.paint_at),
            self.resize.map(|_| self.resize_from),
        ]
        .into_iter()
        .flatten()
        .min()
        .map(|at| at.saturating_duration_since(Instant::now()))
    }
}

fn paint_interval(dirty: bool, pending: bool) -> Duration {
    if dirty && !pending {
        Duration::from_millis(4)
    } else {
        PAINT_INTERVAL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adapt_only_to_consumed_dirty_frames() {
        assert_eq!(paint_interval(true, false), Duration::from_millis(4));
        assert_eq!(paint_interval(true, true), Duration::from_millis(16));
        assert_eq!(paint_interval(false, false), Duration::from_millis(16));
    }
}
