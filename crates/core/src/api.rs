//! Shared launch options and input controller.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    #[cfg(feature = "pty-alacritty")]
    Alacritty,
    #[cfg(feature = "pty-portable")]
    Portable,
}
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: std::collections::BTreeMap<String, Option<String>>,
    pub geometry: Geometry,
}

use std::sync::{RwLock, Weak};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitReason {
    Exited(Option<i32>),
    StartupFailed(String),
    IoError(String),
    Closed,
}

/// Edge-triggered changes since the last drain. A wake is only a hint.
#[derive(Default, Debug)]
pub struct Changes {
    pub frame_dirty: bool,
    pub started: bool,
    pub end: Option<ExitReason>,
    pub title: Option<String>,
    pub directory: Option<Directory>,
    pub bell: Option<Instant>,
    /// A queued approval became stale before the first PTY write.
    pub paste_cancelled: bool,
    pub auto_replies_stopped: bool,
}

#[derive(Default)]
pub(crate) struct Binding {
    current: Arc<RwLock<bool>>,
    pub(crate) geometry: Arc<Mutex<Option<Geometry>>>,
    cancelled: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    started: bool,
    ended: bool,
    title: String,
    directory: Directory,
}

/// Resolve each launch independently. Neither backend changes the host environment.
pub struct SessionBuilder {
    spec: LaunchSpec,
    options: SessionOptions,
    driver: Option<Driver>,
    wake: Arc<dyn Fn() + Send + Sync>,
    cwd_error: Option<io::Error>,
    replay: Option<String>,
    shell_integration: bool,
    notifications: bool,
    auto_replies: auto_replies::Rules,
}
impl LaunchSpec {
    pub fn builder(self) -> SessionBuilder {
        #[cfg(feature = "pty-alacritty")]
        let driver = Some(Driver::Alacritty);
        #[cfg(all(feature = "pty-portable", not(feature = "pty-alacritty")))]
        let driver = Some(Driver::Portable);
        #[cfg(not(any(feature = "pty-portable", feature = "pty-alacritty")))]
        let driver = None;
        SessionBuilder {
            spec: self,
            options: Default::default(),
            driver,
            wake: Arc::new(|| {}),
            cwd_error: None,
            replay: None,
            shell_integration: false,
            notifications: false,
            auto_replies: Default::default(),
        }
    }
}
impl SessionBuilder {
    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.spec.args.extend(args.into_iter().map(Into::into));
        self
    }
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.spec.cwd = cwd.into();
        self.cwd_error = None;
        self
    }
    pub fn geometry(mut self, geometry: Geometry) -> Self {
        self.spec.geometry = geometry;
        self
    }
    pub fn history(mut self, lines: usize) -> Self {
        self.options.history = lines;
        self
    }
    pub fn options(mut self, options: SessionOptions) -> Self {
        self.options = options;
        self
    }
    pub fn driver(mut self, driver: Driver) -> Self {
        self.driver = Some(driver);
        self
    }
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.spec.env.insert(name.into(), Some(value.into()));
        self
    }
    pub fn env_remove(mut self, name: impl Into<String>) -> Self {
        self.spec.env.insert(name.into(), None);
        self
    }
    pub fn replay(mut self, text: impl Into<String>) -> Self {
        self.replay = Some(text.into());
        self
    }
    /// Only the portable driver can install startup scripts.
    pub fn shell_integration(mut self, enabled: bool) -> Self {
        self.shell_integration = enabled;
        self
    }
    /// Capture OSC 99 requests. The host decides whether to display them.
    pub fn notifications(mut self, enabled: bool) -> Self {
        self.notifications = enabled;
        self
    }
    /// Supply only rules the user has approved for this child.
    pub fn auto_replies(mut self, rules: auto_replies::Rules) -> Self {
        self.auto_replies = rules;
        self
    }
    pub fn on_wake(mut self, wake: impl Fn() + Send + Sync + 'static) -> Self {
        self.wake = Arc::new(wake);
        self
    }
    /// Wait for the driver to open the PTY and start the process.
    pub fn spawn(self) -> io::Result<Session> {
        self.launch(true)
    }
    /// Return after scheduling startup. Observe startup errors with drain_changes.
    pub fn start(self) -> io::Result<Session> {
        self.launch(false)
    }
    fn launch(self, wait: bool) -> io::Result<Session> {
        if let Some(err) = self.cwd_error {
            return Err(err);
        }
        let driver = self
            .driver
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "No PTY driver enabled"))?;
        let spec = self.spec;
        if spec.program.as_os_str().is_empty()
            || spec.program.as_os_str().as_encoded_bytes().contains(&0)
            || spec.cwd.as_os_str().as_encoded_bytes().contains(&0)
            || spec.args.iter().any(|arg| arg.contains('\0'))
            || spec.env.iter().any(|(k, v)| {
                k.is_empty()
                    || k.contains(['=', '\0'])
                    || v.as_ref().is_some_and(|s| s.contains('\0'))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid program, arguments, directory or environment",
            ));
        }
        #[cfg(feature = "pty-alacritty")]
        if driver == Driver::Alacritty && spec.env.values().any(Option::is_none) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Alacritty cannot unset environment variables",
            ));
        }
        #[cfg(feature = "pty-alacritty")]
        if driver == Driver::Alacritty && self.shell_integration {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Startup scripts require the portable driver",
            ));
        }
        let geometry = spec.geometry;
        let options = self.options;
        let config = SpawnOptions {
            replay: self.replay,
            shell_integration: self.shell_integration,
            notifications: self.notifications,
            auto_replies: self.auto_replies,
            scrollback: Scrollback::new(options.history),
            ..Default::default()
        };
        let listener = client::Listener::new(move || (self.wake)());
        let notifier = listener.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stale = cancelled.clone();
        let terminal = runtime::launch(
            spec,
            driver,
            config,
            move |event| {
                if matches!(event, Event::AutoRepliesStopped) {
                    flag.store(true, Ordering::Release);
                }
                if matches!(event, Event::PasteCancelled) {
                    stale.store(true, Ordering::Release);
                }
                notifier.notify();
            },
            wait,
            None,
            |d| options.apply(d),
        )
        .map_err(io::Error::other)?;
        let mut session = Session::attach(Arc::new(terminal), geometry, options, listener);
        session.binding.stopped = stopped;
        session.binding.cancelled = cancelled;
        *session.binding.geometry.lock().unwrap() = Some(geometry);
        Ok(session)
    }
}

/// Builder for a [`Session`] backed by a custom [`crate::Transport`]
/// (such as an SSH channel, WSL bridge or remote multiplexer).
pub struct TransportSessionBuilder {
    title: String,
    geometry: Geometry,
    options: SessionOptions,
    transport: Box<dyn crate::transport::Transport>,
    wake: Arc<dyn Fn() + Send + Sync>,
    replay: Option<String>,
    notifications: bool,
    auto_replies: auto_replies::Rules,
}

impl TransportSessionBuilder {
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }
    pub fn geometry(mut self, geometry: Geometry) -> Self {
        self.geometry = geometry;
        self
    }
    pub fn history(mut self, lines: usize) -> Self {
        self.options.history = lines;
        self
    }
    pub fn options(mut self, options: SessionOptions) -> Self {
        self.options = options;
        self
    }
    pub fn replay(mut self, text: impl Into<String>) -> Self {
        self.replay = Some(text.into());
        self
    }
    pub fn notifications(mut self, enabled: bool) -> Self {
        self.notifications = enabled;
        self
    }
    pub fn auto_replies(mut self, rules: auto_replies::Rules) -> Self {
        self.auto_replies = rules;
        self
    }
    pub fn on_wake(mut self, wake: impl Fn() + Send + Sync + 'static) -> Self {
        self.wake = Arc::new(wake);
        self
    }
    /// Wait for [`crate::Transport::open`] to complete before returning.
    pub fn spawn(self) -> io::Result<Session> {
        self.launch(true)
    }
    /// Return immediately and report startup readiness or failure via [`Session::drain_changes`].
    pub fn start(self) -> io::Result<Session> {
        self.launch(false)
    }
    fn launch(self, wait: bool) -> io::Result<Session> {
        if self.title.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid session title",
            ));
        }
        let geometry = self.geometry;
        let options = self.options;
        let config = SpawnOptions {
            replay: self.replay,
            notifications: self.notifications,
            auto_replies: self.auto_replies,
            scrollback: Scrollback::new(options.history),
            ..Default::default()
        };
        let listener = client::Listener::new(move || (self.wake)());
        let notifier = listener.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stale = cancelled.clone();
        let terminal = runtime::launch_transport(
            self.title,
            geometry,
            config,
            self.transport,
            move |event| {
                if matches!(event, Event::AutoRepliesStopped) {
                    flag.store(true, Ordering::Release);
                }
                if matches!(event, Event::PasteCancelled) {
                    stale.store(true, Ordering::Release);
                }
                notifier.notify();
            },
            wait,
            |d| options.apply(d),
        )
        .map_err(io::Error::other)?;
        let mut session = Session::attach(Arc::new(terminal), geometry, options, listener);
        session.binding.stopped = stopped;
        session.binding.cancelled = cancelled;
        *session.binding.geometry.lock().unwrap() = Some(geometry);
        Ok(session)
    }
}

impl Session {
    pub fn builder(program: impl Into<PathBuf>) -> SessionBuilder {
        let cwd = std::env::current_dir();
        let mut builder = LaunchSpec {
            program: program.into(),
            args: vec![],
            cwd: cwd.as_ref().cloned().unwrap_or_default(),
            env: Default::default(),
            geometry: Geometry::new(80, 24, 8., 20.),
        }
        .builder();
        builder.cwd_error = cwd.err();
        builder
    }
    /// Build a full [`Session`] around any custom byte-stream [`crate::Transport`]
    /// without requiring `pty-alacritty` or `pty-portable`.
    pub fn transport(transport: impl crate::transport::Transport) -> TransportSessionBuilder {
        TransportSessionBuilder {
            title: String::from("remote"),
            geometry: Geometry::new(80, 24, 8., 20.),
            options: Default::default(),
            transport: Box::new(transport),
            wake: Arc::new(|| {}),
            replay: None,
            notifications: false,
            auto_replies: Default::default(),
        }
    }
    /// Host-only operations, including rule revocation and notification review.
    /// Pass a scoped controller to UI callbacks instead.
    pub fn terminal(&self) -> &Terminal {
        &self.terminal
    }
    pub fn controller(&self) -> Controller {
        Controller {
            terminal: Arc::downgrade(&self.terminal),
            revoked: Arc::downgrade(&self.binding.current),
            geometry: self.binding.geometry.clone(),
        }
    }
    /// Transfer the active viewport without recreating its PTY.
    pub fn rebind(&mut self) -> Controller {
        *self.binding.current.write().unwrap() = true;
        self.binding.current = Default::default();
        self.controller()
    }
    pub fn snapshot_frame(&self) -> Arc<Frame> {
        self.terminal.snapshot_frame()
    }
    pub fn source(&self) -> BufferSource {
        self.terminal.source()
    }
    pub fn drain_changes(&mut self) -> Changes {
        let frame_dirty = self.poll();
        let started = self.terminal.started() && !self.binding.started;
        self.binding.started |= started;
        let end = if self.binding.ended {
            None
        } else {
            self.terminal.end_reason()
        };
        self.binding.ended |= end.is_some();
        let title = self.title().to_owned();
        let directory = self.terminal.directory();
        Changes {
            frame_dirty: frame_dirty || end.is_some(),
            started,
            end,
            title: (self.binding.title != title).then(|| {
                self.binding.title = title.clone();
                title
            }),
            directory: (self.binding.directory != directory).then(|| {
                self.binding.directory = directory.clone();
                directory
            }),
            bell: self.terminal.take_bell(),
            paste_cancelled: self.binding.cancelled.swap(false, Ordering::AcqRel),
            auto_replies_stopped: self.binding.stopped.swap(false, Ordering::AcqRel),
        }
    }
    pub fn close(self) -> Receiver<()> {
        *self.binding.current.write().unwrap() = true;
        self.terminal.request_close()
    }
}

/// A view borrows permission to write. It does not keep a PTY alive.
#[derive(Clone)]
pub struct Controller {
    terminal: Weak<Terminal>,
    revoked: Weak<RwLock<bool>>,
    geometry: Arc<Mutex<Option<Geometry>>>,
}

pub struct PreparedPaste {
    binding: Weak<RwLock<bool>>,
    bracketed: bool,
    text: String,
    decision: paste::PasteCheck,
}
impl PreparedPaste {
    pub fn decision(&self) -> &paste::PasteCheck {
        &self.decision
    }
}

fn stale() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "Terminal view is no longer attached",
    )
}
impl Controller {
    fn with<T>(&self, f: impl FnOnce(&Terminal) -> Result<T, String>) -> io::Result<T> {
        let current = self.revoked.upgrade().ok_or_else(stale)?;
        let revoked = current.read().unwrap();
        if *revoked {
            return Err(stale());
        }
        let terminal = self.terminal.upgrade().ok_or_else(stale)?;
        f(&terminal).map_err(io::Error::other)
    }
    pub fn geometry(&self) -> Option<Geometry> {
        self.with(|_| Ok(*self.geometry.lock().unwrap()))
            .ok()
            .flatten()
    }
    pub fn snapshot_frame(&self) -> Option<Arc<Frame>> {
        self.with(|t| Ok(t.snapshot_frame())).ok()
    }
    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        self.with(|t| t.write(bytes))
    }
    pub fn key(&self, key: &str, ctrl: bool, alt: bool, shift: bool, event: u8) -> io::Result<()> {
        self.with(|t| {
            let mode = *t.shared.source.0.lock().unwrap().term.mode();
            if let Some(bytes) = client::input::key_event(key, ctrl, alt, shift, event, mode) {
                if event == 3 {
                    t.enqueue(bytes.into_bytes())
                } else {
                    t.write(bytes.as_bytes())
                }
            } else {
                Ok(())
            }
        })
    }
    pub fn focus(&self, focused: bool) -> io::Result<()> {
        self.with(|t| {
            if t.shared
                .source
                .0
                .lock()
                .unwrap()
                .term
                .mode()
                .contains(TermMode::FOCUS_IN_OUT)
            {
                t.enqueue(if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec())
            } else {
                Ok(())
            }
        })
    }
    pub fn mouse(&self, event: mouse::Event) -> io::Result<bool> {
        self.with(|t| t.mouse(t.mouse_state(), event))
    }
    pub fn scroll(&self, lines: i32) -> io::Result<()> {
        self.with(|t| {
            t.scroll(lines as isize);
            Ok(())
        })
    }
    pub fn resize(&self, geometry: Geometry) -> io::Result<()> {
        self.with(|t| {
            let mut pending = self.geometry.lock().unwrap();
            *pending = Some(geometry);
            t.resize_geometry(geometry);
            Ok(())
        })
    }
    pub fn prepare_paste(&self, text: &str, warning: paste::Warning) -> io::Result<PreparedPaste> {
        self.with(|t| {
            let bracketed = t.bracketed_paste();
            let decision = paste::check_paste(text, bracketed, warning);
            let text = match &decision {
                paste::PasteCheck::Paste(value) => value.clone(),
                _ => text.to_owned(),
            };
            Ok(PreparedPaste {
                binding: self.revoked.clone(),
                bracketed,
                text,
                decision,
            })
        })
    }
    /// Consume only after the host approves the decision. Drop to cancel.
    pub fn confirm_paste(&self, paste: PreparedPaste) -> io::Result<()> {
        if !self.revoked.ptr_eq(&paste.binding) {
            return Err(stale());
        }
        self.with(|t| t.paste_checked(&paste.text, false, Some(paste.bracketed)))
    }
}
