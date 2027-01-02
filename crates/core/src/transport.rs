//! Pluggable byte-stream transport for non-PTY or custom terminal sessions
//! (such as SSH channels, WSL relays, remote multiplexers and test pipes).
use super::*;

/// Wakes a blocked [`Transport::wait`] call when input, resize or close arrives.
pub trait TransportWaker: Send + Sync {
    fn wake(&self);
}

impl<F: Fn() + Send + Sync> TransportWaker for F {
    fn wake(&self) {
        self();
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

    /// Wait until I/O may be ready, [`Transport::waker`] fires, or `timeout`
    /// elapses. Only called when [`Transport::waker`] returned `Some`.
    fn wait(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        if let Some(duration) = timeout.filter(|d| !d.is_zero()) {
            thread::sleep(duration.min(Duration::from_millis(16)));
        }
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
    fallback_rx: Option<&Receiver<()>>,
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

        let wait = schedule.tick(shared);
        let write_state = pending.flush(transport, &writes)?;
        if shared.closing.load(Ordering::Acquire) {
            return Ok(None);
        }
        if saturated || write_state == WriteOutcome::More {
            continue;
        }

        let retry_soon = write_state == WriteOutcome::Blocked || pending_resize.is_some();
        if let Some(rx) = fallback_rx {
            let cap = if retry_soon {
                Duration::from_millis(4)
            } else {
                Duration::from_millis(10)
            };
            let timeout = wait.map_or(cap, |w| w.min(cap));
            let _ = rx.recv_timeout(timeout);
            while rx.try_recv().is_ok() {}
        } else {
            let timeout = if retry_soon {
                Some(wait.map_or(Duration::from_millis(10), |w| {
                    w.min(Duration::from_millis(10))
                }))
            } else {
                wait
            };
            if let Err(e) = transport.wait(timeout)
                && e.kind() != io::ErrorKind::Interrupted
            {
                return Err(e);
            }
        }
    }
}
