//! Common animation, repaint and PTY resize deadlines.
use super::*;

pub(super) struct Schedule {
    pub(super) dirty: bool,
    sync: bool,
    paint_at: Instant,
    animate_at: Option<Instant>,
    current: PtySize,
    resize: Option<PtySize>,
    resize_from: Instant,
}

impl Schedule {
    pub(super) fn new(initial: PtySize) -> Self {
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

    pub(super) fn control(&mut self, shared: &Shared, command: Control) {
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

    pub(super) fn take_resize(&mut self, now: Instant) -> Option<PtySize> {
        if now < self.resize_from {
            return None;
        }
        let next = self.resize.take()?;
        self.current = next;
        Some(next)
    }

    /// None allows the evented driver to sleep until real I/O arrives.
    pub(super) fn tick(&mut self, shared: &Shared) -> Option<Duration> {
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
            if advanced || self.dirty {
                shared.publish(&display);
                display.dirty = false;
                self.dirty = false;
            }
            self.paint_at = Instant::now() + PAINT_INTERVAL;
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
