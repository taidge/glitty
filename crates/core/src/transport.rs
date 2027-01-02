//! Pluggable byte-stream transport for non-PTY or custom terminal sessions
//! (such as SSH channels, WSL relays, remote multiplexers and test pipes).
use super::*;

const IDLE_POLL_FALLBACK: Duration = Duration::from_millis(10);

/// Wakes a blocked [`Transport::wait`] call when input, resize or close arrives.
pub trait TransportWaker: Send + Sync {
    fn wake(&self);
}

impl<F: Fn() + Send + Sync> TransportWaker for F {
    fn wake(&self) {
        self();
    }
}

/// Session-side wakeup receiver passed to [`Transport::wait`].
///
/// Triggered whenever input, protocol replies, resizes or close requests are
/// queued, regardless of whether [`Transport::waker`] was overridden.
pub struct WakeSignal(Receiver<()>);

impl WakeSignal {
    pub(crate) fn new(rx: Receiver<()>) -> Self {
        Self(rx)
    }

    /// Block until woken by the session or until `timeout` elapses
    /// (`None` blocks until the next session-side wake).
    pub fn wait(&self, timeout: Option<Duration>) {
        match timeout {
            Some(d) if d.is_zero() => {}
            Some(d) => {
                let _ = self.0.recv_timeout(d);
            }
            None => {
                let _ = self.0.recv();
            }
        }
        self.drain();
    }

    /// Bounded wait for transports without an external socket/pipe poller:
    /// sleeps up to `fallback` when `timeout` is `None`, preventing idle CPU
    /// busy-spinning while still waking immediately on session input or close.
    pub fn wait_bounded(&self, timeout: Option<Duration>, fallback: Duration) {
        let cap = fallback.max(Duration::from_millis(1));
        self.wait(Some(timeout.map_or(cap, |w| w.min(cap))));
    }

    pub(crate) fn drain(&self) {
        while self.0.try_recv().is_ok() {}
    }
}

/// Outcome of a non-blocking [`Transport::read`] poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportRead {
    /// Number of bytes written into the caller's buffer (`0` when idle).
    Bytes(usize),
    /// End of stream with an optional remote or child exit status.
    Exited(Option<i32>),
}

/// Byte-stream transport capable of driving a full [`crate::Session`],
/// [`crate::Controller`], background [`crate::Search`] and [`crate::TerminalView`]
/// without requiring a local platform PTY driver.
pub trait Transport: Send + 'static {
    /// Optional startup handshake executed on the session worker before
    /// publishing readiness. Errors become [`crate::ExitReason::StartupFailed`].
    fn open(&mut self, geometry: Geometry) -> io::Result<()> {
        let _ = geometry;
        Ok(())
    }

    /// Optional waker notified whenever input, protocol replies, resizes or
    /// shutdown requests are queued. Transports returning `None` are driven by
    /// an internal wakeup channel with bounded idle polling.
    fn waker(&self) -> Option<Arc<dyn TransportWaker>> {
        None
    }

    /// Read available output without blocking indefinitely. Return
    /// `Ok(TransportRead::Bytes(0))` or `Err(ErrorKind::WouldBlock)` when idle.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<TransportRead>;

    /// Write queued terminal input or protocol replies. Partial writes (`Ok(n)`)
    /// and `Err(ErrorKind::WouldBlock)` retain unwritten bytes in FIFO order.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize>;

    /// Apply a debounced terminal geometry update. Returning
    /// `Err(ErrorKind::WouldBlock)` retains the target size for retry.
    fn resize(&mut self, geometry: Geometry) -> io::Result<()> {
        let _ = geometry;
        Ok(())
    }

    /// Wait until I/O may be ready, [`Transport::waker`] or `signal` fires,
    /// or `timeout` elapses.
    ///
    /// The default implementation blocks on `signal` with a 10 ms idle cap
    /// when `timeout` is `None`, so overriding [`Transport::waker`] without
    /// overriding `wait` never busy-spins when the session is idle.
    fn wait(&mut self, signal: &WakeSignal, timeout: Option<Duration>) -> io::Result<()> {
        signal.wait_bounded(timeout, IDLE_POLL_FALLBACK);
        Ok(())
    }

    /// Optional teardown hook invoked once before close receipts complete.
    fn close(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteOutcome {
    Idle,
    Blocked,
    More,
}

#[derive(Default)]
struct Pending {
    guard: Option<input::PasteGuard>,
    bytes: Vec<u8>,
    offset: usize,
}

impl Pending {
    fn flush(
        &mut self,
        transport: &mut dyn Transport,
        writes: &Receiver<input::Input>,
    ) -> io::Result<WriteOutcome> {
        let mut budget = 64 * 1024;
        while budget > 0 {
            if self.offset == self.bytes.len() {
                let Ok(message) = writes.try_recv() else {
                    self.bytes = Vec::new();
                    self.offset = 0;
                    return Ok(WriteOutcome::Idle);
                };
                let Some((bytes, guard)) = message.parts() else {
                    continue;
                };
                self.bytes = bytes;
                self.guard = guard;
                self.offset = 0;
                if self.bytes.is_empty() {
                    continue;
                }
            }
            // Revalidate paste mode before the first byte reaches the wire,
            // matching the local PTY writer contract.
            if self.guard.as_ref().is_some_and(|g| !g.valid()) {
                self.guard = None;
                self.bytes.clear();
                continue;
            }
            let end = self.bytes.len().min(self.offset + budget);
            match transport.write(&self.bytes[self.offset..end]) {
                Ok(0) => return Ok(WriteOutcome::Blocked),
                Ok(n) => {
                    let step = n.min(end - self.offset);
                    self.guard = None;
                    self.offset += step;
                    budget -= step;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Ok(WriteOutcome::Blocked);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(WriteOutcome::More)
    }
}

pub(crate) fn run(
    shared: &Arc<runtime::Shared>,
    events: &Receiver<Control>,
    transport: &mut dyn Transport,
    initial: Geometry,
    writes: Receiver<input::Input>,
    startup: &mut runtime::Startup,
    signal: &WakeSignal,
) -> io::Result<Option<i32>> {
    transport.open(initial)?;
    let mut schedule = runtime::Schedule::new(runtime::pty_size(initial));
    startup.complete(shared);

    let mut buffer = [0u8; 16 * 1024];
    let mut pending = Pending::default();
    let mut pending_resize: Option<Geometry> = None;
    let mut default_cell = initial.cell_size();

    loop {
        if shared.closing.load(Ordering::Acquire) {
            return Ok(None);
        }

        let mut processed = 0usize;
        let mut saturated = false;
        let mut exited = None;
        loop {
            match transport.read(&mut buffer) {
                Ok(TransportRead::Bytes(0)) => break,
                Ok(TransportRead::Bytes(n)) => {
                    let count = n.min(buffer.len());
                    if count == 0 {
                        break;
                    }
                    shared.process(&buffer[..count], true);
                    schedule.dirty = true;
                    processed += count;
                    if processed >= 65_536 || shared.closing.load(Ordering::Acquire) {
                        saturated = processed >= 65_536;
                        break;
                    }
                }
                Ok(TransportRead::Exited(code)) => {
                    exited = Some(code);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        if let Some(code) = exited {
            // Best-effort flush of any terminal replies generated before EOF.
            let _ = pending.flush(transport, &writes);
            return Ok(code);
        }

        for command in events.try_iter() {
            match command {
                Control::Close => return Ok(None),
                #[cfg(feature = "pty-portable")]
                Control::Error(error) => return Err(io::Error::other(error)),
                other => schedule.control(shared, other),
            }
        }

        if let Some(next) = schedule.take_resize(Instant::now()) {
            let cw = if next.cols > 0 && next.pixel_width > 0 {
                f64::from(next.pixel_width) / f64::from(next.cols)
            } else {
                default_cell.0
            };
            let ch = if next.rows > 0 && next.pixel_height > 0 {
                f64::from(next.pixel_height) / f64::from(next.rows)
            } else {
                default_cell.1
            };
            default_cell = (cw, ch);
            pending_resize = Some(Geometry::new(next.cols, next.rows, cw, ch));
        }
        if let Some(target) = pending_resize {
            match transport.resize(target) {
                Ok(()) => pending_resize = None,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }

        // Flush synchronous VT replies (CPR, color queries, auto-replies) before
        // publishing the frame so waking consumers observe causal wire order.
        let mut write_state = pending.flush(transport, &writes)?;
        let wait = schedule.tick(shared);
        if write_state == WriteOutcome::Idle {
            // Drain any reply released by an expired DEC 2026 sync block in tick().
            write_state = pending.flush(transport, &writes)?;
        }
        if shared.closing.load(Ordering::Acquire) {
            return Ok(None);
        }
        if saturated || write_state == WriteOutcome::More {
            continue;
        }

        let retry_soon = write_state == WriteOutcome::Blocked || pending_resize.is_some();
        let timeout = if retry_soon {
            let cap = if write_state == WriteOutcome::Blocked {
                Duration::from_millis(4)
            } else {
                IDLE_POLL_FALLBACK
            };
            Some(wait.map_or(cap, |w| w.min(cap)))
        } else {
            wait
        };
        if let Err(e) = transport.wait(signal, timeout)
            && e.kind() != io::ErrorKind::Interrupted
        {
            return Err(e);
        }
        signal.drain();
    }
}
