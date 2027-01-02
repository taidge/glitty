//! Session ownership and PTY transport.
use super::*;

mod launch;
mod schedule;
pub(crate) use launch::{Lifetime, Startup, launch, launch_transport, pty_size};
pub(crate) use schedule::Schedule;
#[cfg(feature = "pty-portable")]
mod portable;
#[cfg(feature = "pty-alacritty")]
mod pump;
#[cfg(test)]
mod tests;

pub(crate) enum Control {
    Process(Foreground),
    Paint,
    Animate,
    Resize(PtySize),
    Scroll(isize),
    Reveal(usize, u64),
    Clear,
    Close,
    #[cfg(feature = "pty-portable")]
    Error(String),
}

pub(crate) struct Shared {
    pub(crate) source: BufferSource,
    pub(crate) frame: Mutex<Arc<Frame>>,
    pub(crate) title: Mutex<title::Published<Option<String>>>,
    pub(crate) directory: Mutex<title::Published<Directory>>,
    pub(crate) notify: Box<dyn Fn(Event) + Send + Sync>,
    pub(crate) pending: AtomicBool,
    pub(crate) closing: AtomicBool,
    pub(crate) exited: AtomicBool,
    pub(crate) application_cursor: AtomicBool,
}

impl Shared {
    pub(crate) fn finish_output(&self) {
        let mut display = self.source.0.lock().unwrap();
        // Flush any synchronized output first. A mode or geometry change can
        // invalidate the scroll, but exiting alone leaves the grid navigable.
        display.flush_sync();
        if self.closing.load(Ordering::Acquire) {
            display.motion.cancel();
        }
        self.publish(&display);
    }

    pub(crate) fn replace_frame(&self, display: &Display) {
        let mode = display.term.mode();
        let mut frame = display.frame();
        if self.exited.load(Ordering::Acquire) {
            frame.cursor = None;
        }
        self.application_cursor
            .store(mode.contains(TermMode::APP_CURSOR), Ordering::Release);
        *self.frame.lock().unwrap() = Arc::new(frame);
    }

    pub(crate) fn publish(&self, display: &Display) {
        self.replace_frame(display);
        // A hidden tab or frozen selection can leave its repaint pending.
        // Coalesce titles and locations independently so they still reach
        // the tab strip without acknowledging an unrelated pending repaint.
        let title_changed = self.title.lock().unwrap().publish(&display.title);
        let directory_changed = self.directory.lock().unwrap().publish(display.directory());
        let activity_changed = display.activity.notify();
        let notices = display.notifications.notify();
        let bell = display.notify_bell();
        if !self.closing.load(Ordering::Acquire)
            && (!self.pending.swap(true, Ordering::AcqRel)
                || title_changed
                || directory_changed
                || activity_changed
                || notices
                || bell)
        {
            (self.notify)(Event::Changed);
        }
    }
}

/// All options must be resolved and approved before the child starts.
#[derive(Default)]
pub struct SpawnOptions {
    /// Local display history only. Never supplied to the child or PTY writer.
    pub replay: Option<String>,
    pub profile: Option<profiles::Profile>,
    pub fixture: bool,
    pub shell_integration: bool,
    pub notifications: bool,
    pub palette: theme::Palette,
    pub scrollback: Scrollback,
    pub interaction: Interaction,
    pub auto_replies: auto_replies::Rules,
}

pub struct Terminal {
    pub(crate) title: String,
    pub(crate) shared: Arc<Shared>,
    pub(crate) input: SyncSender<crate::input::Input>,
    pub(crate) commands: Sender<Control>,
    pub(crate) finished: Option<Lifetime>,
}

/// Capture a consistent view for a selection or a background search only.
/// Ordinary repaints never copy the full scrollback.
#[derive(Clone)]
pub struct BufferSource(pub(crate) Arc<Mutex<Display>>);

impl BufferSource {
    /// A wrapped link can start above the viewport. Validate the viewport,
    /// then check the absolute row against the full retained grid.
    pub fn directory_at(&self, view: links::View, row: usize) -> Option<Directory> {
        let state = self.0.lock().ok()?;
        if !buffer::matches_view(
            state.term.grid(),
            *state.term.mode(),
            state.base(),
            state.revision,
            view,
        ) {
            return None;
        }
        state.directory_at(row)
    }

    /// Resolve against a live viewport. Hold the PTY lock only while
    /// gathering cells, then recheck the displayed state after parsing.
    pub fn link_at(&self, view: links::View, point: Point) -> Option<links::Link> {
        let line = {
            let state = self.0.lock().ok()?;
            buffer::link_line(
                state.term.grid(),
                *state.term.mode(),
                state.base(),
                state.revision,
                view,
                point,
            )?
        };
        let link = line.resolve()?;
        let state = self.0.lock().ok()?;
        buffer::matches_view(
            state.term.grid(),
            *state.term.mode(),
            state.base(),
            state.revision,
            view,
        )
        .then_some(link)
    }

    pub fn capture(&self) -> Buffer {
        self.0.lock().unwrap().capture()
    }
}

pub(crate) fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(1, 300),
        cols: cols.clamp(2, 600),
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[cfg(windows)]
pub fn default_shell() -> PathBuf {
    // Resolve an absolute path independently of the workspace directory.
    let program_files =
        std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
    let pwsh = PathBuf::from(program_files).join(r"PowerShell\7\pwsh.exe");
    if pwsh.is_file() {
        return pwsh;
    }
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

#[cfg(unix)]
pub fn default_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| "/bin/sh".into())
}

impl Terminal {
    pub fn spawn(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn_configured(root, rows, cols, notify, None, cfg!(test), true)
    }

    /// Use a real shell without adding fixture commands to PSReadLine or
    /// the user's Unix history file, even in downstream integration tests.
    #[doc(hidden)]
    pub fn spawn_for_test(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn_configured(root, rows, cols, notify, None, true, true)
    }

    /// Spawn an already resolved profile. Keep the program and arguments
    /// separate so the platform doesn't need an intermediate shell.
    pub fn spawn_profile(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
        profile: profiles::Profile,
        fixture: bool,
    ) -> Result<Self, String> {
        Self::spawn_configured(root, rows, cols, notify, Some(profile), fixture, true)
    }

    /// Shell integration is a per-launch option, independent of the profile
    /// environment and the test-only history isolation.
    pub fn spawn_configured(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
        profile: Option<profiles::Profile>,
        fixture: bool,
        shell_integration: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_options(
            root,
            rows,
            cols,
            notify,
            SpawnOptions {
                replay: None,
                profile,
                fixture,
                shell_integration,
                notifications: false,
                palette: Default::default(),
                scrollback: Default::default(),
                interaction: Default::default(),
                auto_replies: Default::default(),
            },
        )
    }

    pub fn spawn_with_options(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
        options: SpawnOptions,
    ) -> Result<Self, String> {
        Self::spawn_monitored(root, rows, cols, notify, options, None)
    }

    pub fn spawn_monitored(
        root: &Path,
        rows: u16,
        cols: u16,
        notify: impl Fn(Event) + Send + Sync + 'static,
        options: SpawnOptions,
        monitor: Option<foreground::Start>,
    ) -> Result<Self, String> {
        #[cfg(not(any(feature = "pty-portable", feature = "pty-alacritty")))]
        {
            let _ = (root, rows, cols, notify, options, monitor);
            Err("No PTY driver enabled".into())
        }
        #[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
        {
            #[cfg(feature = "pty-portable")]
            let driver = Driver::Portable;
            #[cfg(not(feature = "pty-portable"))]
            let driver = Driver::Alacritty;
            let spec = launch::shell_spec(root, rows, cols, options.profile.as_ref())?;
            launch(spec, driver, options, notify, false, monitor, |_| {})
        }
    }

    /// Drive a custom byte-stream transport (such as SSH or WSL) with the
    /// same parser, reply queue, adaptive repaint scheduler and close receipt.
    pub fn spawn_transport(
        title: impl Into<String>,
        geometry: Geometry,
        options: SpawnOptions,
        transport: impl crate::transport::Transport,
        wait_ready: bool,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        launch_transport(
            title.into(),
            geometry,
            options,
            Box::new(transport),
            notify,
            wait_ready,
            |_| {},
        )
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Latest OSC title of this session. Acknowledge only the title, without
    /// cloning the grid or clearing a pending background repaint.
    pub fn dynamic_title(&self) -> Option<String> {
        self.shared.title.lock().unwrap().read()
    }

    /// Most recently published shell location, independent of scrollback.
    /// For links use the directory of their original output row instead.
    pub fn directory(&self) -> Directory {
        self.shared.directory.lock().unwrap().read()
    }

    /// Consume this session's latest BEL at its parse time. The timestamp
    /// stays available across frame reads and while a selection is frozen.
    pub fn take_bell(&self) -> Option<Instant> {
        self.shared.source.0.lock().ok()?.take_bell()
    }

    pub fn frame(&self) -> Frame {
        (*self.snapshot_frame()).clone()
    }

    pub fn snapshot_frame(&self) -> Arc<Frame> {
        self.acknowledge_frame();
        self.shared.frame.lock().unwrap().clone()
    }
    pub fn acknowledge_frame(&self) {
        self.shared.pending.store(false, Ordering::Release);
    }

    pub fn source(&self) -> BufferSource {
        self.shared.source.clone()
    }
    pub fn revision(&self) -> u64 {
        self.shared.frame.lock().unwrap().revision
    }

    pub fn application_cursor(&self) -> bool {
        self.shared.application_cursor.load(Ordering::Acquire)
    }

    pub fn mouse_state(&self) -> mouse::State {
        self.shared.source.0.lock().unwrap().mouse_state()
    }

    // Validate under the same lock used for processing DECSET/DECRST.
    // Mouse motion must never jump the viewport to the bottom like typing.
    fn send_report(&self, state: mouse::State, bytes: Option<Vec<u8>>) -> Result<bool, String> {
        let Some(bytes) = bytes else { return Ok(false) };
        let display = self.shared.source.0.lock().unwrap();
        if state != display.mouse_state()
            || self.shared.exited.load(Ordering::Acquire)
            || self.shared.closing.load(Ordering::Acquire)
        {
            return Ok(false);
        }
        self.enqueue(bytes)?;
        Ok(true)
    }

    pub fn mouse(&self, state: mouse::State, event: mouse::Event) -> Result<bool, String> {
        self.send_report(state, state.report(event))
    }

    pub fn wheel(
        &self,
        state: mouse::State,
        column: usize,
        row: usize,
        lines: isize,
        modifiers: mouse::Modifiers,
    ) -> Result<bool, String> {
        self.send_report(state, state.wheel(column, row, lines, modifiers))
    }

    pub(crate) fn enqueue(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.enqueue_input(input::Input::Direct(bytes))
    }
    fn enqueue_input(&self, message: input::Input) -> Result<(), String> {
        if self.shared.exited.load(Ordering::Acquire) || self.shared.closing.load(Ordering::Acquire)
        {
            return Err("Shell has exited".into());
        }
        self.input.try_send(message).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => "Terminal input queue is full".to_owned(),
            mpsc::TrySendError::Disconnected(_) => "Terminal input closed".to_owned(),
        })?;
        self.wake_worker();
        Ok(())
    }

    pub fn write(&self, bytes: &[u8]) -> Result<(), String> {
        if self.shared.exited.load(Ordering::Acquire) {
            return Err("Shell has exited".into());
        }
        if bytes.is_empty() {
            return Ok(());
        }
        self.enqueue(bytes.to_vec())?;
        self.resume_live_view();
        Ok(())
    }

    pub fn paste(&self, value: &str) -> Result<(), String> {
        self.paste_checked(value, false, None)
    }

    /// Read the parsed mode, which can change between two published frames.
    pub fn bracketed_paste(&self) -> bool {
        self.shared
            .source
            .0
            .lock()
            .unwrap()
            .term
            .mode()
            .contains(TermMode::BRACKETED_PASTE)
    }

    /// If a warning was skipped based on bracketed mode, never turn that
    /// approval into a plain multiline write after a concurrent DECRST.
    pub fn paste_checked(
        &self,
        value: &str,
        ignore_bracketed: bool,
        expected: Option<bool>,
    ) -> Result<(), String> {
        let data = value.replace("\r\n", "\r").replace('\n', "\r");
        {
            let display = self.shared.source.0.lock().unwrap();
            if self.shared.exited.load(Ordering::Acquire)
                || self.shared.closing.load(Ordering::Acquire)
            {
                return Err("Shell has exited".into());
            }
            let bracketed = display.term.mode().contains(TermMode::BRACKETED_PASTE);
            if expected.is_some_and(|was| was != bracketed) {
                return Err("Terminal paste mode changed. Paste again to review the text.".into());
            }
            if data.is_empty() {
                return Ok(());
            }
            let bytes = if bracketed && !ignore_bracketed {
                // Display embedded escape characters literally. A pasted
                // end marker must not terminate the surrounding bracket.
                format!("\x1b[200~{}\x1b[201~", data.replace('\x1b', "␛")).into_bytes()
            } else {
                data.into_bytes()
            };
            if let Some(mode) = expected {
                self.enqueue_input(input::Input::Paste(
                    bytes,
                    input::PasteGuard(Arc::downgrade(&self.shared), mode),
                ))?;
            } else {
                self.enqueue(bytes)?;
            }
        }
        self.resume_live_view();
        Ok(())
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        let mut display = self.shared.source.0.lock().unwrap();
        let mut next = size(rows, cols);
        let current = display.mouse_state();
        if current.rows == usize::from(next.rows) && current.cols == usize::from(next.cols) {
            return;
        }
        next.pixel_width = next.cols.saturating_mul(display.cell_size.0);
        next.pixel_height = next.rows.saturating_mul(display.cell_size.1);
        self.resize_locked(&mut display, next);
    }

    pub(crate) fn resize_geometry(&self, geometry: Geometry) {
        let mut display = self.shared.source.0.lock().unwrap();
        let window = geometry.window();
        display.cell_size = (window.cell_width, window.cell_height);
        self.resize_locked(&mut display, launch::pty_size(geometry));
    }

    fn resize_locked(&self, display: &mut Display, next: PtySize) {
        // Keep the model and its visible snapshot in step, even during the
        // ConPTY startup guard. Only the worker touches the underlying PTY.
        if self.shared.exited.load(Ordering::Acquire) {
            display.update(Control::Resize(next));
        } else {
            display.resize_pty(next);
            let _ = self.commands.send(Control::Resize(next));
            self.wake_worker();
        }
        self.shared.publish(display);
    }

    pub fn scroll(&self, delta: isize) {
        self.display_command(Control::Scroll(delta));
    }

    /// Move the viewport to an absolute row in the specified snapshot.
    pub fn reveal(&self, top: usize, revision: u64) {
        self.display_command(Control::Reveal(top, revision));
    }

    pub(crate) fn display_command(&self, command: Control) {
        // Order explicit jumps and wheel gestures under the same grid lock.
        // Painting and PTY resizes stay on the session worker.
        let mut display = self.shared.source.0.lock().unwrap();
        display.update(command);
        self.request_paint(&mut display);
    }

    pub fn clear(&self) {
        self.display_command(Control::Clear);
    }

    /// A successful launch stays distinguishable from a startup failure
    /// even if the child has already exited by the first UI poll.
    pub fn started(&self) -> bool {
        self.finished.as_ref().is_some_and(Lifetime::started)
    }

    pub fn exited(&self) -> bool {
        self.shared.exited.load(Ordering::Acquire)
            && self
                .finished
                .as_ref()
                .is_none_or(|life| life.reason.lock().unwrap().is_some())
    }

    pub fn end_reason(&self) -> Option<crate::ExitReason> {
        self.finished.as_ref()?.reason.lock().unwrap().clone()
    }

    pub(crate) fn wake_worker(&self) {
        if let Some(life) = &self.finished {
            life.wake();
        }
    }

    fn shutdown(&self) {
        if !self.shared.closing.swap(true, Ordering::AcqRel) {
            let _ = self.commands.send(Control::Close);
            self.wake_worker();
            if let Some(life) = &self.finished {
                life.stop_notifications();
            }
        }
    }

    /// Every caller gets a receipt, including callers arriving after exit.
    /// The worker signals these only after releasing the platform PTY.
    pub fn request_close(&self) -> Receiver<()> {
        let (tx, rx) = mpsc::channel();
        if let Some(life) = &self.finished {
            life.subscribe(tx);
        } else {
            let _ = tx.send(());
        }
        self.shutdown();
        rx
    }

    pub fn close(self) -> Receiver<()> {
        self.request_close()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
pub(crate) struct Worker {
    #[cfg(feature = "pty-portable")]
    pub(crate) shell_integration: bool,
    pub(crate) shared: Arc<Shared>,
    pub(crate) commands: Sender<Control>,
    pub(crate) events: Receiver<Control>,
}

impl Shared {
    /// All local and custom transports enter the same parser and bounded reply queue.
    /// Return whether a blocking PTY control loop needs a new paint wake.
    pub(crate) fn process(&self, bytes: &[u8], live: bool) -> bool {
        let mut state = self.source.0.lock().unwrap();
        // A descendant can keep the pipe open past the bounded tail drain.
        // Such reads may release OS backpressure but never mutate a final frame.
        if self.exited.load(Ordering::Acquire) {
            return false;
        }
        let stopped = if live && !self.closing.load(Ordering::Acquire) {
            !state.process_live(bytes)
        } else {
            state.process(bytes);
            false
        };
        let wake = !state.dirty;
        state.dirty = true;
        drop(state);
        if stopped {
            (self.notify)(Event::AutoRepliesStopped);
        }
        wake
    }
}
