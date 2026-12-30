//! A local PTY, its terminal model, and a reactive Glory viewport.
mod images;
mod input;
mod live;
mod pump;
mod shell;
use shell::Model;
mod screen;
mod search;
pub use alacritty_terminal::vte::ansi::CursorShape;
pub use search::{Search, SearchResult};

use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    event_loop::Msg,
    grid::{Dimensions, Scroll},
    index::{Column, Point, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{self, Osc52, Term, TermMode},
    tty,
};
pub use screen::{DARK, DUSK, FOREST, LIGHT, Palette, Run, viewport, visible_text};
/// Include with your Glory HTML/Wry host. Set --font, --line, --mono, and --mint.
pub const VIEWPORT_CSS: &str = include_str!("viewport.css");
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::{io, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    cols: u16,
    rows: u16,
    width: f64,
    height: f64,
}

impl Geometry {
    pub fn new(cols: u16, rows: u16, width: f64, height: f64) -> Self {
        Self {
            cols: cols.clamp(2, 500),
            rows: rows.clamp(1, 250),
            width: width.clamp(1., 100.),
            height: height.clamp(1., 160.),
        }
    }
    pub fn size(self) -> (u16, u16) {
        (self.cols, self.rows)
    }
    fn window(self) -> WindowSize {
        WindowSize {
            num_cols: self.cols,
            num_lines: self.rows,
            cell_width: self.width.round() as u16,
            cell_height: self.height.round() as u16,
        }
    }
}
impl Dimensions for Geometry {
    fn columns(&self) -> usize {
        self.cols.into()
    }
    fn screen_lines(&self) -> usize {
        self.rows.into()
    }
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}

#[derive(Clone)]
struct Listener {
    queued: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
    events: mpsc::Sender<Event>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => (),
            Event::Exit
            | Event::PtyWrite(_)
            | Event::ColorRequest(..)
            | Event::TextAreaSizeRequest(_)
            | Event::Title(_)
            | Event::ResetTitle => {
                let _ = self.events.send(event);
            }
            _ => return,
        }
        // Never lock the terminal here: the parser can already hold its lock.
        if !self.queued.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }
}

#[derive(Clone, Debug)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionOptions {
    pub history: usize,
    pub cursor: CursorShape,
    pub image_preview: bool,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            history: 10000,
            cursor: CursorShape::Block,
            image_preview: false,
        }
    }
}

impl SessionOptions {
    fn config(self) -> term::Config {
        let mut config = term::Config {
            osc52: Osc52::Disabled,
            kitty_keyboard: true,
            scrolling_history: self.history.min(100_000),
            ..Default::default()
        };
        config.default_cursor_style.shape = self.cursor;
        config
    }
}

pub struct Session {
    term: Arc<FairMutex<Model>>,
    io: pump::Sender,
    live: Option<live::Live>,
    listener: Listener,
    events: mpsc::Receiver<Event>,
    queued: Arc<AtomicBool>,
    geometry: Geometry,
    palette: Palette,
    frame: std::cell::RefCell<Option<Arc<Vec<Run>>>>,
    title: String,
    exited: bool,
    #[cfg(windows)]
    startup: Option<Startup>,
    #[cfg(windows)]
    first_scroll: bool,
}

// Resizing ConPTY while its first write is still in flight can lose the output
// of short-lived commands. The first notification may be just a title change.
#[cfg(windows)]
struct Startup {
    until: std::time::Instant,
    listener: Listener,
    pending: bool,
}

impl Session {
    pub fn spawn(
        cmd: &Command,
        geometry: Geometry,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::spawn_with(cmd, geometry, SessionOptions::default(), wake)
    }
    pub fn configure(&mut self, options: SessionOptions) {
        self.invalidate();
        let mut model = self.term.lock();
        model.set_options(options.config());
        model.shell.images_enabled = options.image_preview;
        if !options.image_preview {
            model.shell.image = None;
        }
        model.reset_positions();
        if let Some(search) = &mut self.live {
            search.poll(&mut model);
        }
    }
    pub fn spawn_with(
        cmd: &Command,
        geometry: Geometry,
        options: SessionOptions,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (tx, events) = mpsc::channel();
        let queued = Arc::new(AtomicBool::new(false));
        let listener = Listener {
            queued: queued.clone(),
            wake: Arc::new(wake),
            events: tx,
        };
        let config = options.config();
        let term = Arc::new(FairMutex::new(Model {
            shell: Default::default(),
            term: Term::new(config, &geometry, listener.clone()),
        }));
        term.lock().shell.images_enabled = options.image_preview;
        let options = tty::Options {
            shell: Some(tty::Shell::new(cmd.program.clone(), cmd.args.clone())),
            working_directory: Some(cmd.cwd.clone()),
            env: [
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
            ]
            .into(),
            #[cfg(windows)]
            escape_args: true,
            ..Default::default()
        };
        let pty = tty::new(&options, geometry.window(), 0)?;
        let io = pump::spawn(pty, term.clone(), listener.clone())?;
        Ok(Self {
            term,
            io,
            live: None,
            listener: listener.clone(),
            events,
            queued,
            geometry,
            title: String::new(),
            palette: DARK,
            frame: Default::default(),
            exited: false,
            #[cfg(windows)]
            first_scroll: true,
            #[cfg(windows)]
            startup: Some(Startup {
                until: std::time::Instant::now() + std::time::Duration::from_millis(120),
                listener,
                pending: false,
            }),
        })
    }

    pub fn set_palette(&mut self, palette: &Palette) {
        self.palette = *palette;
        self.invalidate();
    }
    pub fn has_image(&self) -> bool {
        self.term.lock().shell.image.is_some()
    }
    pub fn preview(&self) -> Option<String> {
        let data = self.term.lock().shell.image.clone()?;
        images::preview(&data)
    }
    pub fn geometry(&self) -> Geometry {
        self.geometry
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn exited(&self) -> bool {
        self.exited
    }
    pub fn offset(&self) -> usize {
        self.term.lock().grid().display_offset()
    }
    fn invalidate(&self) {
        self.frame.borrow_mut().take();
    }
    /// Reuse the last UI frame until poll() observes output or the view changes.
    pub fn frame(&self) -> Arc<Vec<Run>> {
        self.frame
            .borrow_mut()
            .get_or_insert_with(|| Arc::new(self.snapshot()))
            .clone()
    }
    pub fn snapshot(&self) -> Vec<Run> {
        let t = self.term.lock();
        let mut hits = self.live.as_ref().map(|s| s.highlights(&t));
        screen::runs(&t, self.geometry, !self.exited, &self.palette, |p| {
            hits.as_mut().is_some_and(|f| f(p))
        })
    }

    /// Drain replies for background tabs too, even when no frame is drawn.
    pub fn poll(&mut self) -> bool {
        if !self.queued.swap(false, Ordering::AcqRel) {
            return false;
        }
        self.invalidate();
        if let Some(search) = &mut self.live {
            search.poll(&mut self.term.lock());
        }
        // ConPTY can scroll one line just to display the initial prompt.
        // Drop only unused row capacity once. Never trim during steady output.
        #[cfg(windows)]
        if self.first_scroll {
            let mut model = self.term.lock();
            let history = model.history_size();
            if history > 0 {
                self.first_scroll = false;
                if history <= 4 {
                    model.grid_mut().truncate();
                }
            }
        }
        for event in self.events.try_iter() {
            match event {
                Event::PtyWrite(s) => self.write(s),
                Event::ColorRequest(i, reply) => {
                    self.write(reply(self.palette.color(i, self.term.lock().colors())))
                }
                Event::TextAreaSizeRequest(reply) => self.write(reply(self.geometry.window())),
                Event::Exit => self.exited = true,
                Event::Title(s) => {
                    self.title = s.chars().filter(|c| !c.is_control()).take(120).collect()
                }
                Event::ResetTitle => self.title.clear(),
                _ => (),
            }
        }
        #[cfg(windows)]
        if self
            .startup
            .as_ref()
            .is_some_and(|s| std::time::Instant::now() >= s.until)
            && self.startup.take().is_some_and(|s| s.pending)
            && !self.exited
        {
            let _ = self.io.send(Msg::Resize(self.geometry.window()));
        }
        true
    }

    pub fn resize(&mut self, size: Geometry) {
        if self.geometry == size {
            return;
        }
        self.invalidate();
        self.geometry = size;
        {
            let mut model = self.term.lock();
            model.resize(size);
            model.reset_positions();
            if let Some(search) = &mut self.live {
                search.poll(&mut model);
            }
        }
        if self.exited {
            return;
        }
        #[cfg(windows)]
        if let Some(startup) = &mut self.startup
            && std::time::Instant::now() < startup.until
        {
            if !startup.pending {
                startup.pending = true;
                let listener = startup.listener.clone();
                let until = startup.until;
                // A silent child might never write. Wake its owner once so the
                // most recent geometry is delivered without blocking the UI.
                std::thread::spawn(move || {
                    std::thread::sleep(until.saturating_duration_since(std::time::Instant::now()));
                    listener.send_event(Event::Wakeup);
                });
            }
            return;
        }
        let _ = self.io.send(Msg::Resize(size.window()));
    }
    fn write(&self, data: String) {
        if !data.is_empty() && !self.exited {
            let _ = self.io.send(Msg::Input(data.into_bytes().into()));
        }
    }
    pub fn input(&self, data: String) {
        {
            let mut term = self.term.lock();
            term.shell.navigated = None;
            if term.selection.take().is_some() || term.grid().display_offset() > 0 {
                self.invalidate();
            }
            if term.grid().display_offset() > 0 {
                term.scroll_display(Scroll::Bottom);
            }
        }
        self.write(data);
    }
    fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }
    pub fn report_all_keys(&self) -> bool {
        self.mode().contains(TermMode::REPORT_ALL_KEYS_AS_ESC)
    }
    pub fn key_event(&self, key: &str, ctrl: bool, alt: bool, shift: bool, event: u8) {
        if let Some(bytes) = input::key_event(key, ctrl, alt, shift, event, self.mode()) {
            if event == 3 {
                self.write(bytes);
            } else {
                self.input(bytes);
            }
        }
    }
    pub fn key(&self, key: &str, ctrl: bool, alt: bool, shift: bool) {
        if let Some(bytes) = input::key(key, ctrl, alt, shift, self.mode()) {
            self.input(bytes);
        }
    }
    pub fn paste(&self, text: &str) {
        self.input(input::paste(text, self.mode()));
    }
    pub fn focus(&self, focused: bool) {
        if self.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.write(if focused { "\x1b[I" } else { "\x1b[O" }.into());
        }
    }
    pub fn jump(&self, bottom: bool) {
        self.invalidate();
        let mut term = self.term.lock();
        term.shell.navigated = None;
        term.scroll_display(if bottom { Scroll::Bottom } else { Scroll::Top });
    }
    pub fn scroll_history(&self, lines: i32) {
        self.invalidate();
        let mut term = self.term.lock();
        term.shell.navigated = None;
        term.scroll_display(Scroll::Delta(lines.clamp(-10000, 10000)));
    }
    pub fn scroll(&self, lines: i32) {
        let mode = self.mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            for _ in 0..lines.unsigned_abs().min(50) {
                self.key(
                    if lines > 0 { "ArrowUp" } else { "ArrowDown" },
                    false,
                    false,
                    false,
                );
            }
        } else {
            self.scroll_history(lines);
        }
    }
    /// Consume a mouse event when the foreground TUI has requested tracking.
    /// Button codes follow xterm: 0..2 for presses, plus 32 during drags.
    pub fn report_mouse(
        &self,
        col: usize,
        row: usize,
        button: u8,
        release: bool,
        wheel: i32,
    ) -> bool {
        let mode = self.mode();
        if self.exited || !mode.intersects(TermMode::MOUSE_MODE) {
            return false;
        }
        if button >= 32 && !mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
            return true;
        }
        let (cols, rows) = self.geometry.size();
        let x = col.min(cols as usize - 1) + 1;
        let y = row.min(rows as usize - 1) + 1;
        let code = match wheel.cmp(&0) {
            std::cmp::Ordering::Greater => 64,
            std::cmp::Ordering::Less => 65,
            std::cmp::Ordering::Equal => button.min(35),
        };
        let bytes = input::mouse(mode, x, y, code, release);
        if !bytes.is_empty() {
            let count = wheel.unsigned_abs().clamp(1, 12) as usize;
            let _ = self.io.send(Msg::Input(bytes.repeat(count).into()));
        }
        true
    }
    pub fn select(&self, col: usize, row: usize, right: bool, clicks: u8) {
        let mut term = self.term.lock();
        self.invalidate();
        term.shell.navigated = None;
        let point = term::viewport_to_point(
            term.grid().display_offset(),
            Point::new(
                row.min(term.screen_lines() - 1),
                Column(col.min(term.columns() - 1)),
            ),
        );
        let side = if right { Side::Right } else { Side::Left };
        if clicks == 0 {
            if let Some(sel) = &mut term.selection {
                sel.update(point, side);
            }
        } else {
            let kind = match clicks {
                1 => SelectionType::Simple,
                2 => SelectionType::Semantic,
                _ => SelectionType::Lines,
            };
            term.selection = Some(Selection::new(kind, point, side));
        }
    }
    pub fn selected(&self) -> Option<String> {
        self.term.lock().selection_to_string()
    }
}
#[cfg(test)]
fn fixture(history: usize) -> Model {
    let listener = Listener {
        queued: Default::default(),
        wake: Arc::new(|| {}),
        events: mpsc::channel().0,
    };
    let options = SessionOptions {
        history,
        ..Default::default()
    };
    Model {
        term: Term::new(options.config(), &Geometry::new(24, 3, 8., 18.), listener),
        shell: Default::default(),
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.io.send(Msg::Shutdown);
    }
}
