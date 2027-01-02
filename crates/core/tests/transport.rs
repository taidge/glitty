//! Contract tests for custom byte-stream transports without local PTY drivers.
use glitty_core::{
    ExitReason, Geometry, Search, Session, Transport, TransportRead, TransportWaker, WakeSignal,
    paste,
};
use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
struct PipeState {
    rx: VecDeque<u8>,
    tx: Vec<u8>,
    resizes: Vec<Geometry>,
    exit: Option<Option<i32>>,
    open_error: Option<String>,
    write_budget: Option<usize>,
    resize_would_block: usize,
    closed: bool,
}

#[derive(Clone)]
struct MockRemote {
    state: Arc<Mutex<PipeState>>,
    wake_tx: mpsc::SyncSender<()>,
    wakes: Arc<AtomicUsize>,
}

struct MockTransport {
    remote: MockRemote,
    wake_rx: mpsc::Receiver<()>,
    opened: Arc<AtomicBool>,
}

impl MockRemote {
    fn pair() -> (Self, MockTransport) {
        let (wake_tx, wake_rx) = mpsc::sync_channel(1);
        let remote = Self {
            state: Arc::default(),
            wake_tx,
            wakes: Arc::default(),
        };
        let transport = MockTransport {
            remote: remote.clone(),
            wake_rx,
            opened: Arc::default(),
        };
        (remote, transport)
    }

    fn wake(&self) {
        self.wakes.fetch_add(1, Ordering::Relaxed);
        let _ = self.wake_tx.try_send(());
    }

    fn push_output(&self, bytes: &[u8]) {
        self.state.lock().unwrap().rx.extend(bytes);
        self.wake();
    }

    fn finish(&self, code: Option<i32>) {
        self.state.lock().unwrap().exit = Some(code);
        self.wake();
    }

    fn take_written(&self) -> Vec<u8> {
        std::mem::take(&mut self.state.lock().unwrap().tx)
    }
}

impl Transport for MockTransport {
    fn open(&mut self, geometry: Geometry) -> io::Result<()> {
        let mut s = self.remote.state.lock().unwrap();
        if let Some(err) = s.open_error.take() {
            return Err(io::Error::new(io::ErrorKind::ConnectionRefused, err));
        }
        s.resizes.push(geometry);
        self.opened.store(true, Ordering::Release);
        Ok(())
    }

    fn waker(&self) -> Option<Arc<dyn TransportWaker>> {
        let remote = self.remote.clone();
        Some(Arc::new(move || remote.wake()))
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<TransportRead> {
        let mut s = self.remote.state.lock().unwrap();
        if !s.rx.is_empty() {
            let n = buf.len().min(s.rx.len());
            for slot in &mut buf[..n] {
                *slot = s.rx.pop_front().unwrap();
            }
            return Ok(TransportRead::Bytes(n));
        }
        if let Some(code) = s.exit.take() {
            return Ok(TransportRead::Exited(code));
        }
        Err(io::Error::from(io::ErrorKind::WouldBlock))
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut s = self.remote.state.lock().unwrap();
        if let Some(budget) = &mut s.write_budget {
            if *budget == 0 {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            let n = bytes.len().min(*budget);
            *budget -= n;
            s.tx.extend_from_slice(&bytes[..n]);
            return Ok(n);
        }
        s.tx.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn resize(&mut self, geometry: Geometry) -> io::Result<()> {
        let mut s = self.remote.state.lock().unwrap();
        if s.resize_would_block > 0 {
            s.resize_would_block -= 1;
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        s.resizes.push(geometry);
        Ok(())
    }

    fn wait(&mut self, _signal: &WakeSignal, timeout: Option<Duration>) -> io::Result<()> {
        match timeout {
            Some(d) => {
                let _ = self.wake_rx.recv_timeout(d);
            }
            None => {
                let _ = self.wake_rx.recv();
            }
        }
        while self.wake_rx.try_recv().is_ok() {}
        Ok(())
    }

    fn close(&mut self) {
        self.remote.state.lock().unwrap().closed = true;
    }
}

fn frame_text(s: &Session) -> String {
    s.snapshot_frame()
        .lines
        .iter()
        .flatten()
        .map(|span| span.text.as_str())
        .collect()
}

#[test]
fn custom_transport_drives_session_replies_search_paste_guard_and_resize_retry() {
    let (remote, transport) = MockRemote::pair();
    remote.state.lock().unwrap().resize_would_block = 2;

    let (wake_tx, wake_rx) = mpsc::channel();
    let mut session = Session::transport(transport)
        .title("ssh-prod-01")
        .geometry(Geometry::new(80, 12, 8., 16.))
        .history(2_000)
        .on_wake(move || {
            let _ = wake_tx.send(());
        })
        .spawn()
        .unwrap();

    let controller = session.controller();
    remote.push_output(b"\x1b]2;prod-shell\x07\x1b[2;5Hhello-ssh\x1b[6n");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_started = false;
    let mut saw_title = None;
    loop {
        wake_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("timed out waiting for transport session");
        let changes = session.drain_changes();
        saw_started |= changes.started;
        if changes.title.is_some() {
            saw_title = changes.title;
        }
        if saw_started
            && saw_title.as_deref() == Some("prod-shell")
            && frame_text(&session).contains("hello-ssh")
            && remote.state.lock().unwrap().tx == b"\x1b[2;14R"
        {
            break;
        }
    }
    assert!(saw_started);
    assert_eq!(saw_title.as_deref(), Some("prod-shell"));
    let _ = remote.take_written();

    // Background live search works identically over a non-PTY transport.
    session.search(Search {
        text: "hello-ssh",
        backward: true,
        repeat: false,
        regex: false,
        case_sensitive: true,
    });
    while session.search_label() != "1 / 1" {
        assert!(Instant::now() < deadline, "search did not converge");
        let _ = wake_rx.recv_timeout(Duration::from_millis(25));
        let _ = session.drain_changes();
    }

    // Backpressure preserves partial input order and revalidates queued pastes.
    remote.state.lock().unwrap().write_budget = Some(2);
    controller.write(b"abcd").unwrap();
    let ticket = controller
        .prepare_paste("line1\nline2", paste::Warning::Never)
        .unwrap();
    controller.confirm_paste(ticket).unwrap();
    remote.push_output(b"\x1b[?2004h");

    // Wait for the bracketed-paste transition before releasing write backpressure,
    // so the PasteGuard cancels the stale unbracketed approval at the writer.
    while !session.terminal().bracketed_paste() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    remote.state.lock().unwrap().write_budget = None;
    remote.wake();

    let mut paste_cancelled = false;
    while remote.state.lock().unwrap().tx != b"abcd" || !paste_cancelled {
        assert!(
            Instant::now() < deadline,
            "backpressured write or paste cancel timed out"
        );
        let _ = wake_rx.recv_timeout(Duration::from_millis(20));
        paste_cancelled |= session.drain_changes().paste_cancelled;
    }

    // Resize retries past transient WouldBlock (such as SSH EAGAIN).
    let target = Geometry::new(104, 28, 9., 18.);
    controller.resize(target).unwrap();
    while !remote.state.lock().unwrap().resizes.contains(&target) {
        assert!(Instant::now() < deadline, "resize retry did not complete");
        std::thread::sleep(Duration::from_millis(15));
    }

    // Synchronized output pending at remote EOF is flushed before ExitReason.
    remote.push_output(b"\r\n\x1b[?2026hfinal-packet");
    remote.finish(Some(42));
    loop {
        wake_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("missing remote exit");
        let changes = session.drain_changes();
        if let Some(end) = changes.end {
            assert_eq!(end, ExitReason::Exited(Some(42)));
            assert!(frame_text(&session).contains("final-packet"));
            break;
        }
    }

    session
        .close()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    assert!(remote.state.lock().unwrap().closed);
    assert!(controller.write(b"after-close").is_err());
}

#[test]
fn failed_transport_open_reports_startup_failure_without_ready_edge() {
    let (remote, transport) = MockRemote::pair();
    remote.state.lock().unwrap().open_error = Some("SSH handshake refused".into());
    assert!(Session::transport(transport).spawn().is_err());

    let (remote, transport) = MockRemote::pair();
    remote.state.lock().unwrap().open_error = Some("SSH channel denied".into());
    let (tx, rx) = mpsc::channel();
    let mut session = Session::transport(transport)
        .on_wake(move || {
            let _ = tx.send(());
        })
        .start()
        .unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let changes = session.drain_changes();
    assert!(!changes.started);
    assert!(
        matches!(changes.end, Some(ExitReason::StartupFailed(ref msg)) if msg.contains("SSH channel denied")),
        "{changes:?}"
    );
    session
        .close()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    assert!(remote.state.lock().unwrap().closed);
}

#[test]
fn transport_without_custom_waker_uses_internal_wakeup_channel() {
    struct PollingPipe {
        chunks: VecDeque<Vec<u8>>,
        written: Arc<Mutex<Vec<u8>>>,
    }
    impl Transport for PollingPipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<TransportRead> {
            if let Some(chunk) = self.chunks.pop_front() {
                let n = chunk.len().min(buf.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                return Ok(TransportRead::Bytes(n));
            }
            Ok(TransportRead::Bytes(0))
        }
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
    }

    let written = Arc::new(Mutex::new(Vec::new()));
    let pipe = PollingPipe {
        chunks: VecDeque::from([b"fallback-ok".to_vec()]),
        written: written.clone(),
    };
    let (tx, rx) = mpsc::channel();
    let mut session = Session::transport(pipe)
        .on_wake(move || {
            let _ = tx.send(());
        })
        .spawn()
        .unwrap();
    session.controller().write(b"ping").unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !frame_text(&session).contains("fallback-ok")
        || written.lock().unwrap().as_slice() != b"ping"
    {
        assert!(Instant::now() < deadline);
        let _ = rx.recv_timeout(Duration::from_millis(20));
        let _ = session.drain_changes();
    }
    session
        .close()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
}

#[test]
fn custom_waker_without_custom_wait_never_busy_spins_when_idle() {
    struct WakerOnlyTransport {
        reads: Arc<AtomicUsize>,
        wakes: Arc<AtomicUsize>,
        written: Arc<Mutex<Vec<u8>>>,
    }
    impl Transport for WakerOnlyTransport {
        fn waker(&self) -> Option<Arc<dyn TransportWaker>> {
            let wakes = self.wakes.clone();
            Some(Arc::new(move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }))
        }
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<TransportRead> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Ok(TransportRead::Bytes(0))
        }
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        // Intentionally omit `wait(...)` to exercise the default bounded wait.
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let wakes = Arc::new(AtomicUsize::new(0));
    let written = Arc::new(Mutex::new(Vec::new()));
    let session = Session::transport(WakerOnlyTransport {
        reads: reads.clone(),
        wakes: wakes.clone(),
        written: written.clone(),
    })
    .spawn()
    .unwrap();

    // Let any initial startup turn settle, then measure idle polls over 150 ms.
    std::thread::sleep(Duration::from_millis(20));
    reads.store(0, Ordering::Release);
    std::thread::sleep(Duration::from_millis(150));
    let idle_reads = reads.load(Ordering::Acquire);
    assert!(
        idle_reads <= 30,
        "idle transport busy-spun with {idle_reads} reads in 150 ms"
    );

    // Input still wakes the default wait immediately rather than stalling.
    session.controller().write(b"immediate").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while written.lock().unwrap().as_slice() != b"immediate" {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(wakes.load(Ordering::Relaxed) >= 1);
    session
        .close()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
}
