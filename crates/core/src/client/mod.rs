//! Compatibility client for the shared grid and PTY runtime.
pub(crate) mod images;
pub(crate) mod input;
mod live;
#[path = "../view/screen.rs"]
pub(crate) mod screen;
mod search;
mod shell;

use crate::Display;
use alacritty_terminal::{
    event::WindowSize,
    grid::Dimensions,
    index::{Column, Point, Side},
    selection::{Selection, SelectionType},
    term::{self, TermMode},
    vte::ansi::CursorShape,
};
#[cfg(feature = "glory-view")]
pub use screen::viewport;
pub use screen::{DARK, DUSK, FOREST, LIGHT, Palette, Run, visible_text};
pub use search::{Search, SearchResult};
/// Include with your Glory HTML/Wry host. Set --font, --line, --mono, and --mint.
#[cfg(feature = "glory-view")]
pub const VIEWPORT_CSS: &str = include_str!("../view/viewport.css");
use std::sync::{
    Arc, MutexGuard,
    atomic::{AtomicBool, Ordering},
};
use std::{io, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl Geometry {
    pub fn new(cols: u16, rows: u16, width: f64, height: f64) -> Self {
        Self {
            cols: cols.clamp(2, 600),
            rows: rows.clamp(1, 300),
            width: if width.is_finite() {
                width.clamp(1., 100.)
            } else {
                1.
            },
            height: if height.is_finite() {
                height.clamp(1., 160.)
            } else {
                1.
            },
        }
    }
    pub fn size(self) -> (u16, u16) {
        (self.cols, self.rows)
    }
    pub fn cell_size(self) -> (f64, f64) {
        (self.width, self.height)
    }
    pub(crate) fn window(self) -> WindowSize {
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
pub(crate) struct Listener {
    queued: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Listener {
    pub(crate) fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            queued: Default::default(),
            wake: Arc::new(wake),
        }
    }

    // Called by both the PTY and the incremental indexer. The runtime
    // can hold its grid lock here, so only queue the owner's wakeup.
    pub(crate) fn notify(&self) {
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
    pub(crate) fn apply(&self, display: &mut Display) {
        use crate::GridCursorShape as Shape;
        if !display.kitty_keyboard {
            display.palette = grid_palette(&DARK);
            display.set_kitty_keyboard(true);
        }
        let mut interaction = display.interaction.clone();
        interaction.cursor.shape = match self.cursor {
            CursorShape::Block => Shape::Block,
            CursorShape::Beam => Shape::Line,
            CursorShape::Underline => Shape::Underline,
            CursorShape::HollowBlock => Shape::Outline,
            CursorShape::Hidden => Shape::Hidden,
        };
        display.set_interaction(interaction);
        display.set_scrollback(self.history);
        display.images_enabled = self.image_preview;
        if !self.image_preview {
            display.image = None;
        }
    }
}

// OSC replies and exported frames use the same palette as Glitty's runs.
pub(crate) fn grid_palette(palette: &Palette) -> crate::theme::Palette {
    let defaults = alacritty_terminal::term::color::Colors::default();
    let rgb = |index| {
        let color = palette.color(index, &defaults);
        [color.r, color.g, color.b]
    };
    crate::theme::Palette {
        ansi: std::array::from_fn(rgb),
        foreground: rgb(256),
        background: rgb(257),
        cursor: rgb(258),
        cursor_accent: rgb(257),
        ..Default::default()
    }
}

#[cfg(feature = "glory-view")]
type CachedHint = (crate::suggestions::Suggestion, Arc<Vec<Run>>);
pub struct Session {
    #[cfg(feature = "glory-view")]
    hint_frame: std::cell::RefCell<Option<CachedHint>>,
    pub(crate) terminal: Arc<crate::Terminal>,
    pub(crate) binding: crate::api::Binding,
    live: Option<live::Live>,
    listener: Listener,
    geometry: Geometry,
    palette: Palette,
    frame: std::cell::RefCell<Option<Arc<Vec<Run>>>>,
    title: String,
    exited: bool,
}

impl Session {
    pub fn spawn(
        cmd: &Command,
        geometry: Geometry,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::spawn_with(cmd, geometry, SessionOptions::default(), wake)
    }

    pub fn spawn_with(
        cmd: &Command,
        geometry: Geometry,
        options: SessionOptions,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Session::builder(cmd.program.clone())
            .args(cmd.args.clone())
            .cwd(cmd.cwd.clone())
            .geometry(geometry)
            .options(options)
            .on_wake(wake)
            .spawn()
    }

    pub(crate) fn attach(
        terminal: Arc<crate::Terminal>,
        geometry: Geometry,
        _options: SessionOptions,
        listener: Listener,
    ) -> Self {
        // The builder applies options before starting its reader. Repeating
        // them here could race the first image, title or Kitty negotiation.
        Self {
            terminal,
            binding: Default::default(),
            live: None,
            listener,
            geometry,
            palette: DARK,
            frame: Default::default(),
            #[cfg(feature = "glory-view")]
            hint_frame: Default::default(),
            title: String::new(),
            exited: false,
        }
    }

    fn model(&self) -> MutexGuard<'_, Display> {
        self.terminal.shared.source.0.lock().unwrap()
    }

    pub fn configure(&mut self, options: SessionOptions) {
        self.invalidate();
        let mut display = self.terminal.shared.source.0.lock().unwrap();
        options.apply(&mut display);
        if let Some(search) = &mut self.live {
            search.poll(&mut display);
        }
        self.terminal.shared.replace_frame(&display);
    }

    pub fn set_palette(&mut self, palette: &Palette) {
        self.palette = *palette;
        self.terminal.set_palette(grid_palette(palette));
        self.invalidate();
    }
    pub fn has_image(&self) -> bool {
        self.model().image.is_some()
    }
    pub fn preview(&self) -> Option<String> {
        let data = self.model().image.clone()?;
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
        self.model().grid().display_offset()
    }
    fn invalidate(&self) {
        self.frame.borrow_mut().take();
        #[cfg(feature = "glory-view")]
        self.hint_frame.borrow_mut().take();
    }
    /// Reuse the last UI frame until poll() observes output or the view changes.
    pub fn frame(&self) -> Arc<Vec<Run>> {
        self.frame
            .borrow_mut()
            .get_or_insert_with(|| Arc::new(self.snapshot()))
            .clone()
    }
    #[cfg(feature = "glory-view")]
    pub(crate) fn paint_suggestion(
        &self,
        display: &Display,
        hint: &crate::suggestions::Suggestion,
    ) -> Option<Arc<Vec<Run>>> {
        if self.live.is_some() {
            return None;
        }
        if let Some((shown, runs)) = self.hint_frame.borrow().as_ref()
            && shown == hint
        {
            return Some(runs.clone());
        }
        let mut runs = screen::runs(&display.term, self.geometry, true, &self.palette, |_| false);
        let cursor = runs
            .iter_mut()
            .find(|r| r.is_cursor() && (r.row, r.col) == (hint.row, hint.col))?;
        cursor.show_hint(&hint.suffix, &self.palette)?;
        let runs = Arc::new(runs);
        self.hint_frame.replace(Some((hint.clone(), runs.clone())));
        Some(runs)
    }

    pub fn snapshot(&self) -> Vec<Run> {
        let display = self.model();
        let mut hits = self.live.as_ref().map(|s| s.highlights(&display));
        screen::runs(
            &display.term,
            self.geometry,
            !self.exited,
            &self.palette,
            |p| hits.as_mut().is_some_and(|f| f(p)),
        )
    }

    /// Acknowledge before reading. A concurrent publish either becomes part
    /// of this snapshot or leaves another wakeup for the next poll.
    pub fn poll(&mut self) -> bool {
        let changed = self.listener.queued.swap(false, Ordering::AcqRel);
        let pending = self
            .binding
            .geometry
            .lock()
            .unwrap()
            .filter(|g| *g != self.geometry);
        if !changed && pending.is_none() {
            return false;
        }
        if let Some(size) = pending {
            // Controller already resized the shared model and the PTY.
            self.geometry = size;
        }
        self.invalidate();
        self.terminal.acknowledge_frame();
        self.exited = self.terminal.shared.exited.load(Ordering::Acquire);
        self.title = self.terminal.dynamic_title().unwrap_or_default();
        if let Some(search) = &mut self.live {
            let mut display = self.terminal.shared.source.0.lock().unwrap();
            let before = display.grid().display_offset();
            search.poll(&mut display);
            if before != display.grid().display_offset() {
                self.terminal.shared.replace_frame(&display);
            }
        }
        true
    }

    pub fn resize(&mut self, size: Geometry) {
        let mut pending = self.binding.geometry.lock().unwrap();
        if *pending == Some(size) && self.geometry == size {
            return;
        }
        self.invalidate();
        self.geometry = size;
        *pending = Some(size);
        self.terminal.resize_geometry(size);
        drop(pending);
        if let Some(search) = &mut self.live {
            search.poll(&mut self.terminal.shared.source.0.lock().unwrap());
        }
    }
    /// Return queue pressure to interactive callers without blocking the UI.
    pub fn try_input(&self, data: String) -> Result<(), String> {
        let scrolled = self.model().grid().display_offset() > 0;
        self.terminal.write(data.as_bytes())?;
        let mut display = self.model();
        display.navigated = None;
        if display.selection.take().is_some() || scrolled {
            self.invalidate();
        }
        Ok(())
    }
    pub fn input(&self, data: String) {
        let _ = self.try_input(data);
    }
    fn mode(&self) -> TermMode {
        *self.model().mode()
    }
    pub fn report_all_keys(&self) -> bool {
        self.mode().contains(TermMode::REPORT_ALL_KEYS_AS_ESC)
    }
    pub fn try_key_event(
        &self,
        key: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
        event: u8,
    ) -> Result<(), String> {
        if let Some(bytes) = input::key_event(key, ctrl, alt, shift, event, self.mode()) {
            if event == 3 {
                return self.terminal.enqueue(bytes.into_bytes());
            }
            return self.try_input(bytes);
        }
        Ok(())
    }
    pub fn key_event(&self, key: &str, ctrl: bool, alt: bool, shift: bool, event: u8) {
        let _ = self.try_key_event(key, ctrl, alt, shift, event);
    }
    pub fn try_key(&self, key: &str, ctrl: bool, alt: bool, shift: bool) -> Result<(), String> {
        if let Some(bytes) = input::key(key, ctrl, alt, shift, self.mode()) {
            return self.try_input(bytes);
        }
        Ok(())
    }
    pub fn key(&self, key: &str, ctrl: bool, alt: bool, shift: bool) {
        let _ = self.try_key(key, ctrl, alt, shift);
    }
    pub fn try_paste(&self, text: &str) -> Result<(), String> {
        self.try_input(input::paste(text, self.mode()))
    }
    pub fn paste(&self, text: &str) {
        let _ = self.try_paste(text);
    }
    pub fn focus(&self, focused: bool) {
        if self.mode().contains(TermMode::FOCUS_IN_OUT) {
            let _ = self
                .terminal
                .enqueue(if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
        }
    }
    pub fn jump(&self, bottom: bool) {
        self.invalidate();
        let mut display = self.model();
        display.navigated = None;
        display.motion.cancel();
        display.move_view(if bottom { isize::MIN } else { isize::MAX });
        self.terminal.shared.replace_frame(&display);
    }
    pub fn scroll_history(&self, lines: i32) {
        self.invalidate();
        let mut display = self.model();
        display.navigated = None;
        display.motion.cancel();
        if display.move_view(lines.clamp(-10000, 10000) as isize) {
            self.terminal.shared.replace_frame(&display);
        }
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
        let state = self.terminal.mouse_state();
        if self.exited || !state.reporting() || state.offset != 0 {
            return false;
        }
        let x = col.min(state.cols - 1);
        let y = row.min(state.rows - 1);
        if wheel != 0 {
            let _ = self.terminal.wheel(
                state,
                x,
                y,
                wheel.clamp(-12, 12) as isize,
                Default::default(),
            );
        } else {
            let _ = self
                .terminal
                .mouse(state, input::mouse_event(x, y, button, release));
        }
        true
    }
    pub fn select(&self, col: usize, row: usize, right: bool, clicks: u8) {
        self.select_with(col, row, right, clicks, false);
    }
    /// Update or start a selection, using rectangular column selection when
    /// `block` is true on a single-click drag (`Alt+Drag`).
    pub fn select_with(&self, col: usize, row: usize, right: bool, clicks: u8, block: bool) {
        let mut term = self.model();
        self.invalidate();
        term.navigated = None;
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
                1 if block => SelectionType::Block,
                1 => SelectionType::Simple,
                2 => SelectionType::Semantic,
                _ => SelectionType::Lines,
            };
            term.selection = Some(Selection::new(kind, point, side));
        }
    }
    /// Resolve a validated HTTP(S) URL or `file:line:col` link at viewport-local
    /// `(col, row)` together with the row's exact [`crate::Directory`] state
    /// (`Local`, `Launch`, or `Unavailable`), without cloning retained scrollback.
    pub fn link_at_viewport(
        &self,
        col: usize,
        row: usize,
    ) -> Option<(crate::links::Link, crate::Directory)> {
        let (line, view) = {
            let state = self.model();
            link_candidate(&state, col, row)?
        };
        let link = line.resolve()?;
        let state = self.model();
        if !crate::buffer::matches_view(
            state.term.grid(),
            *state.term.mode(),
            state.base(),
            state.revision,
            view,
        ) {
            return None;
        }
        let dir = state
            .directory_at(link.hit.start.0)
            .unwrap_or(crate::Directory::Unavailable);
        Some((link, dir))
    }
    pub fn selected(&self) -> Option<String> {
        self.model().selection_to_string()
    }
}

fn link_candidate(
    state: &Display,
    col: usize,
    row: usize,
) -> Option<(crate::buffer::LogicalLine, crate::links::View)> {
    let grid = state.term.grid();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    if row >= rows || col >= cols {
        return None;
    }
    let top = state
        .base()
        .saturating_add(grid.history_size())
        .saturating_sub(grid.display_offset());
    let view = crate::links::View {
        top,
        base: state.base(),
        revision: state.revision,
        cols,
        rows,
        alternate: state.term.mode().contains(TermMode::ALT_SCREEN),
    };
    let abs_row = top.saturating_add(row);
    let line = crate::buffer::link_line(
        grid,
        *state.term.mode(),
        state.base(),
        state.revision,
        view,
        (abs_row, col),
    )?;
    Some((line, view))
}

#[cfg(test)]
pub(crate) fn fixture(history: usize) -> Display {
    let mut display = Display::new(3, 24, history, std::sync::mpsc::sync_channel(16).0);
    SessionOptions {
        history,
        ..Default::default()
    }
    .apply(&mut display);
    display
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn listener_coalesces_until_consumed_even_across_clones() {
        let calls = Arc::new(AtomicUsize::new(0));
        let sink = calls.clone();
        let listener = Listener::new(move || {
            sink.fetch_add(1, Ordering::Relaxed);
        });
        let clone = listener.clone();
        listener.notify();
        clone.notify();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(listener.queued.swap(false, Ordering::AcqRel));
        clone.notify();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn geometry_preserves_subpixel_cells_and_bounds_the_reported_size() {
        let geometry = Geometry::new(650, 399, 8.25, 18.7);
        assert_eq!(geometry.size(), (600, 300));
        assert_eq!(geometry.cell_size(), (8.25, 18.7));
        let window = geometry.window();
        assert_eq!((window.cell_width, window.cell_height), (8, 19));
        let minimum = Geometry::new(0, 0, f64::NAN, -1.);
        assert_eq!(minimum.size(), (2, 1));
        assert_eq!(minimum.cell_size(), (1., 1.));
    }

    #[test]
    fn runtime_options_keep_the_grid_and_theme_while_changing_retention() {
        let mut d = fixture(100);
        assert_eq!(SessionOptions::default().history, 10_000);
        let light = grid_palette(&LIGHT);
        d.palette = light;
        d.process(b"first\r\nsecond\r\nthird\r\nlast");
        assert_eq!(d.history_size(), 1);
        SessionOptions {
            history: 0,
            cursor: CursorShape::Beam,
            image_preview: true,
        }
        .apply(&mut d);
        assert_eq!(d.history_size(), 0);
        assert_eq!(d.term.cursor_style().shape, CursorShape::Beam);
        assert!(d.images_enabled && d.kitty_keyboard);
        assert_eq!(d.palette, light);
        assert_eq!(
            d.grid()[alacritty_terminal::index::Line(2)][Column(0)].c,
            'l'
        );
    }

    #[test]
    fn viewport_link_candidate_and_rectangular_block_selection_work_on_grid() {
        use alacritty_terminal::index::Line;
        let mut d = fixture(100);
        // On the 3x24 fixture grid, the 40-column third line soft-wraps across
        // viewport rows 1..=2 and pushes "aa11bb" into Line(-1) scrollback.
        d.process(b"aa11bb\r\ncc22dd\r\nhttps://example.com/docs src/lib.rs:19:4");
        let mut block = Selection::new(
            SelectionType::Block,
            Point::new(Line(-1), Column(2)),
            Side::Left,
        );
        block.update(Point::new(Line(0), Column(3)), Side::Right);
        d.selection = Some(block);
        assert_eq!(d.selection_to_string().as_deref(), Some("11\n22"));

        // Viewport link lookup resolves both HTTP(S) URLs and soft-wrapped file:line:col targets,
        // while mixed-slash UNC paths are rejected and row Directory states stay distinct.
        let (web_line, _) = link_candidate(&d, 4, 1).unwrap();
        assert_eq!(
            web_line.resolve().unwrap().target,
            crate::links::Target::Web("https://example.com/docs".into())
        );
        let (file_line, _) = link_candidate(&d, 4, 2).unwrap();
        let file_link = file_line.resolve().unwrap();
        assert_eq!(
            file_link.target,
            crate::links::Target::File {
                path: PathBuf::from("src/lib.rs"),
                line: 19,
                column: 4,
            }
        );
        assert_eq!(
            d.directory_at(file_link.hit.start.0),
            Some(crate::Directory::Launch)
        );
        d.process(b"\r\n\x1b]7;file://prod-host/srv/app\x07Cargo.toml:9");
        let (remote_line, _) = link_candidate(&d, 2, 2).unwrap();
        let remote_link = remote_line.resolve().unwrap();
        assert_eq!(
            d.directory_at(remote_link.hit.start.0),
            Some(crate::Directory::Unavailable)
        );
        assert!(crate::links::parse(r"/\192.0.2.1\share\main.rs:10:1", 4).is_none());
        assert!(crate::links::parse(r"\/server/share/main.rs:10", 4).is_none());
        assert!(link_candidate(&d, 99, 2).is_none());
    }
}
