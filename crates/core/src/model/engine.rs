//! Alacritty terminal state and VT processing for each PTY.
use super::*;
use crate::GridCursorShape as CursorShape;
use crate::{directory_rows::Directories, marks::Reflow};
use alacritty_terminal::{
    Term,
    event::{Event as TermEvent, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    term::{Config, Osc52},
    vte::{
        self,
        ansi::{self, Handler, Processor},
    },
};

// Space for the rows added during one parser batch. Alacritty normally
// recycles the oldest row at its limit. Trim explicitly after each batch
// so the workbench can identify rows even after they leave scrollback.
const BATCH: usize = 1024;
const EXTRA: usize = BATCH + 300;

fn config(scrolling_history: usize, interaction: &Interaction, kitty_keyboard: bool) -> Config {
    let shape = match interaction.cursor.shape {
        CursorShape::Block => ansi::CursorShape::Block,
        CursorShape::Line => ansi::CursorShape::Beam,
        CursorShape::Underline => ansi::CursorShape::Underline,
        CursorShape::Outline => ansi::CursorShape::HollowBlock,
        CursorShape::Hidden => ansi::CursorShape::Hidden,
    };
    Config {
        scrolling_history,
        semantic_escape_chars: interaction.word_separators.to_string(),
        default_cursor_style: ansi::CursorStyle {
            shape,
            blinking: interaction.cursor.blinking,
        },
        osc52: Osc52::Disabled,
        kitty_keyboard,
        ..Default::default()
    }
}

// A drag may outlive an entire PTY or a detour through another screen.
// Ordinary text/colour refreshes must leave it alone.
fn next_mouse_epoch() -> u64 {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Size(usize, usize);
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.0
    }
    fn screen_lines(&self) -> usize {
        self.0
    }
    fn columns(&self) -> usize {
        self.1
    }
}

#[derive(Default)]
struct ReplyQueue {
    events: Vec<TermEvent>,
    // A burst of BELs needs only one wakeup and the most recent timestamp.
    // Keep this independent of both VT responses and frame acknowledgements.
    bell: Option<Instant>,
    bell_announced: bool,
}

#[derive(Default, Clone)]
pub(crate) struct Replies(Arc<Mutex<ReplyQueue>>);
impl EventListener for Replies {
    fn send_event(&self, event: TermEvent) {
        match event {
            // Only the VT parser can disambiguate BEL from an OSC terminator.
            TermEvent::Bell => self.0.lock().unwrap().bell = Some(Instant::now()),
            TermEvent::PtyWrite(_)
            | TermEvent::ColorRequest(..)
            | TermEvent::TextAreaSizeRequest(_)
            | TermEvent::Title(_)
            | TermEvent::ResetTitle => self.0.lock().unwrap().events.push(event),
            _ => {}
        }
    }
}

// The ANSI processor doesn't forward shell-integration OSCs to Term.
// Observe only boundaries with the same streaming VTE state machine. Split
// the input there to read the actual Alacritty cursor, even across PTY reads.
#[derive(Default)]
enum Boundary {
    #[default]
    None,
    ObserveImage,
    Image(Arc<[u8]>),
    Shell(u8, Option<Vec<u8>>),
    Directory(Directory, crate::cwd::ReportedDirectory),
    ColorQuery,
    Reset {
        title: bool,
    },
    ClearScreen,
    Scroll,
    MouseMode {
        screen: bool,
    },
}

impl vte::Perform for Boundary {
    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        // Resolve the reply before another OSC in this same read can change
        // the palette, including when the alternate screen is active.
        if matches!(self, Self::ObserveImage)
            && let [b"1337", rest @ ..] = params
            && let Some(image) = crate::client::images::candidate(rest)
        {
            *self = Self::Image(image);
        } else if matches!(params.first().copied(), Some(b"4" | b"10" | b"11" | b"12"))
            && params.iter().any(|p| *p == b"?")
        {
            *self = Self::ColorQuery;
        } else if let Some((dir, reported)) = crate::cwd::parse_pair(params) {
            *self = Self::Directory(dir, reported);
        } else if let [protocol, stage, rest @ ..] = params
            && matches!(*protocol, b"133" | b"633")
            && matches!(*stage, b"A" | b"B" | b"C" | b"D")
        {
            let status = rest
                .first()
                .filter(|s| *stage == b"D" && s.len() <= 11)
                .map(|s| s.to_vec());
            *self = Self::Shell(stage[0], status);
        }
    }
    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if !ignore
            && intermediates == b"?"
            && matches!(action, 'h' | 'l')
            && params.iter().any(|p| {
                matches!(
                    p.first(),
                    Some(1 | 47 | 1000 | 1002 | 1003 | 1005 | 1006 | 1007 | 1047 | 1049)
                )
            })
        {
            // Observe transitions even if disable and re-enable arrive in one read.
            let screen = params
                .iter()
                .any(|p| matches!(p.first(), Some(47 | 1047 | 1049)));
            *self = Self::MouseMode { screen };
        }
        if ignore || !intermediates.is_empty() {
            return;
        }
        match (
            action,
            params.iter().next().and_then(|p| p.first()).copied(),
        ) {
            ('J', Some(3)) => *self = Self::Reset { title: false },
            ('J', Some(2)) => *self = Self::ClearScreen,
            ('S', _) | ('M', _) => *self = Self::Scroll,
            _ => {}
        }
    }
    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if !ignore && intermediates.is_empty() && byte == b'c' {
            *self = Self::Reset { title: true }
        }
    }
    fn terminated(&self) -> bool {
        !matches!(self, Self::None | Self::ObserveImage)
    }
}

pub(crate) struct Display {
    pub(crate) term: Term<Replies>,
    pub(crate) interaction: Interaction,
    pub(crate) palette: theme::Palette,
    pub(crate) title: Option<String>,
    pub(crate) images_enabled: bool,
    pub(crate) image: Option<Arc<[u8]>>,
    pub(crate) navigated: Option<usize>,
    pub(crate) last_command_status: Option<i32>,
    pub(crate) kitty_keyboard: bool,
    pub(crate) cell_size: (u16, u16),
    processor: Processor,
    observer: vte::Parser,
    replies: Replies,
    input: SyncSender<crate::input::Input>,
    pub(super) automatic: crate::input::LiveReplies,
    pub(super) marks: marks::Marks,
    pub(crate) activity: activity::Queue,
    pub(super) notifications: crate::notification_stream::Stream,
    pub(super) completion_sent: Option<u64>,
    directories: Directories,
    // Alacritty hides the primary grid while displaying the alternate one.
    // Keep its line identities until any background reflow can be checked.
    hidden_lines: Option<Reflow>,
    hidden_resize: bool,
    // Primary row identities before any hidden width reflow. Alacritty
    // exposes only the alternate grid while a full-screen program runs.
    hidden_history: usize,
    hidden_cursor: usize,
    base: usize,
    limit: usize,
    mouse_epoch: u64,
    pub(crate) scrollback_epoch: u64,
    pub(crate) motion: smooth::Motion,
    pub(crate) revision: u64,
    pub(crate) dirty: bool,
}

impl std::ops::Deref for Display {
    type Target = Term<Replies>;
    fn deref(&self) -> &Self::Target {
        &self.term
    }
}
impl std::ops::DerefMut for Display {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.term
    }
}
impl Display {
    pub(crate) fn new(
        rows: u16,
        cols: u16,
        history: usize,
        input: SyncSender<crate::input::Input>,
    ) -> Self {
        let dimensions = size(rows, cols);
        let replies = Replies::default();
        let limit = history.min(HISTORY);
        let interaction = Interaction::default();
        Self {
            term: Term::new(
                config(limit + EXTRA, &interaction, false),
                &Size(dimensions.rows.into(), dimensions.cols.into()),
                replies.clone(),
            ),
            interaction,
            palette: Default::default(),
            images_enabled: false,
            image: None,
            navigated: None,
            last_command_status: None,
            kitty_keyboard: false,
            cell_size: (8, 20),
            processor: Processor::new(),
            title: None,
            observer: vte::Parser::new(),
            input,
            automatic: Default::default(),
            replies,
            marks: Default::default(),
            activity: Default::default(),
            notifications: Default::default(),
            completion_sent: None,
            directories: Default::default(),
            hidden_lines: None,
            hidden_resize: false,
            hidden_history: 0,
            hidden_cursor: 0,
            base: 0,
            limit,
            mouse_epoch: next_mouse_epoch(),
            scrollback_epoch: next_mouse_epoch(),
            motion: Default::default(),
            revision: 0,
            dirty: true,
        }
    }

    pub(crate) fn set_interaction(&mut self, interaction: Interaction) -> bool {
        if self.interaction == interaction {
            return false;
        }
        self.apply_interaction(interaction);
        true
    }

    pub(crate) fn set_kitty_keyboard(&mut self, enabled: bool) {
        if self.kitty_keyboard != enabled {
            self.kitty_keyboard = enabled;
            self.apply_interaction(self.interaction.clone());
        }
    }

    fn apply_interaction(&mut self, interaction: Interaction) {
        // Like cap_hidden_grid, set_options targets the primary screen even
        // while a TUI is visible. Only a live primary needs batch headroom.
        let capacity = if self.alternate() {
            self.limit
        } else {
            self.limit + EXTRA
        };
        self.term
            .set_options(config(capacity, &interaction, self.kitty_keyboard));
        self.interaction = interaction;
        // Alacritty re-announces the title on configuration updates. Drain
        // it here without touching the grid revision or a pending VT write.
        self.respond();
    }

    fn cursor_style(&self) -> CursorStyle {
        let active = self.term.cursor_style();
        let shape = match active.shape {
            ansi::CursorShape::Block => CursorShape::Block,
            ansi::CursorShape::Beam => CursorShape::Line,
            ansi::CursorShape::Underline => CursorShape::Underline,
            ansi::CursorShape::HollowBlock => CursorShape::Outline,
            ansi::CursorShape::Hidden => CursorShape::Hidden,
        };
        CursorStyle {
            shape,
            blinking: active.blinking,
            ..self.interaction.cursor
        }
    }

    pub(crate) fn scrollback(&self) -> usize {
        self.limit
    }

    pub(crate) fn set_scrollback(&mut self, limit: usize) -> bool {
        let limit = limit.min(HISTORY);
        if self.limit == limit {
            return false;
        }
        self.flush_sync();
        self.motion.cancel();
        self.limit = limit;
        if self.alternate() {
            self.cap_hidden_grid();
        } else {
            if self.term.history_size() > limit {
                self.trim();
                // Release cached cells too on explicit changes. Avoid doing
                // this on each line of ordinary streaming output.
                self.term.grid_mut().truncate();
            } else {
                // Increasing the limit changes the capacity, even without
                // rows to trim. This reserves no cells up front.
                self.term.grid_mut().update_history(limit + EXTRA);
            }
            self.retain_rows();
        }
        self.revision += 1;
        self.mouse_epoch = next_mouse_epoch();
        self.navigated = None;
        self.scrollback_epoch = next_mouse_epoch();
        true
    }

    fn cap_hidden_grid(&mut self) {
        // set_options explicitly targets the *inactive* grid in this
        // mode. Apply the exact limit immediately, before another resize
        // or limit increase could pull discarded rows into the viewport.
        self.term
            .set_options(config(self.limit, &self.interaction, self.kitty_keyboard));
        self.respond();
        self.base += self.hidden_history.saturating_sub(self.limit);
        self.hidden_history = self.hidden_history.min(self.limit);
        if !self.hidden_resize {
            self.directories.trim(self.base);
            self.marks.trim(self.base);
        }
    }

    pub(crate) fn mouse_state(&self) -> mouse::State {
        let relevant = TermMode::MOUSE_MODE
            | TermMode::SGR_MOUSE
            | TermMode::UTF8_MOUSE
            | TermMode::ALT_SCREEN
            | TermMode::ALTERNATE_SCROLL
            | TermMode::APP_CURSOR;
        mouse::State {
            mode: *self.term.mode() & relevant,
            rows: self.term.screen_lines(),
            cols: self.term.columns(),
            offset: self.term.grid().display_offset(),
            epoch: self.mouse_epoch,
        }
    }
    fn alternate(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }
    pub(crate) fn base(&self) -> usize {
        if self.alternate() { 0 } else { self.base }
    }
    pub(super) fn directory(&self) -> &Directory {
        self.directories.current()
    }
    pub(super) fn idle_prompt(&self) -> Option<Point> {
        let mark = self.marks.latest()?;
        if mark.executed.is_some() || mark.end.is_some() {
            return None;
        }
        Some((mark.command?, mark.command_col))
    }
    pub(super) fn synchronizing(&self) -> bool {
        self.processor.sync_timeout().sync_timeout().is_some()
    }
    pub(super) fn directory_at(&self, row: usize) -> Option<Directory> {
        if row.checked_sub(self.base())? >= self.term.total_lines() {
            return None;
        }
        Some(if self.alternate() {
            self.directory().clone()
        } else {
            self.directories.at(row)
        })
    }
    fn marks(&self) -> Vec<marks::Mark> {
        if self.alternate() {
            return vec![];
        }
        self.marks
            .visible(self.base, self.base + self.term.grid().total_lines() - 1)
    }
    pub(crate) fn frame(&self) -> Frame {
        let mut frame = snapshot(
            self.term.grid(),
            *self.term.mode(),
            self.term.colors(),
            self.cursor_style(),
        );
        frame.base = self.base();
        frame.top += frame.base;
        frame.revision = self.revision;
        frame.marks = self.marks();
        frame
    }
    pub(crate) fn capture(&self) -> Buffer {
        let mut buffer = Buffer::new(
            self.term.grid().clone(),
            *self.term.mode(),
            *self.term.colors(),
            self.base(),
            self.revision,
            self.marks(),
        );
        buffer.palette = self.palette;
        buffer.interaction = Interaction {
            cursor: self.cursor_style(),
            word_separators: self.interaction.word_separators.clone(),
        };
        buffer.directories = self.directories.clone();
        if self.alternate() {
            buffer.directories.clear(0);
        }
        buffer
    }

    fn retain_rows(&mut self) {
        self.marks.trim(self.base);
        self.directories.trim(self.base);
        self.directories
            .truncate(self.base + self.term.total_lines());
    }
    pub(super) fn trim(&mut self) {
        if self.alternate() {
            return;
        }
        let grid = self.term.grid_mut();
        let dropped = grid.history_size().saturating_sub(self.limit);
        if dropped > 0 {
            self.base += dropped;
            grid.update_history(self.limit);
            grid.update_history(self.limit + EXTRA);
        }
    }
    pub(super) fn notify_bell(&self) -> bool {
        let mut queue = self.replies.0.lock().unwrap();
        queue.bell.is_some() && !std::mem::replace(&mut queue.bell_announced, true)
    }

    pub(super) fn take_bell(&self) -> Option<Instant> {
        let mut queue = self.replies.0.lock().unwrap();
        queue.bell_announced = false;
        queue.bell.take()
    }

    fn respond(&mut self) {
        let mut queue = self.replies.0.lock().unwrap();
        for event in queue.events.drain(..) {
            let reply = match event {
                TermEvent::Title(raw) => {
                    self.title = crate::clean_title(&raw);
                    continue;
                }
                TermEvent::ResetTitle => {
                    self.title = None;
                    continue;
                }
                TermEvent::PtyWrite(text) => text,
                TermEvent::TextAreaSizeRequest(format) => format(WindowSize {
                    num_lines: self.term.screen_lines() as u16,
                    num_cols: self.term.columns() as u16,
                    cell_width: self.cell_size.0,
                    cell_height: self.cell_size.1,
                }),
                TermEvent::ColorRequest(index, format)
                    if index < alacritty_terminal::term::color::COUNT =>
                {
                    let color =
                        self.term.colors()[index].unwrap_or_else(|| self.palette.query(index));
                    format(color)
                }
                _ => continue,
            };
            let _ = self
                .input
                .try_send(crate::input::Input::Direct(reply.into_bytes()));
        }
    }

    pub(super) fn process_live(&mut self, bytes: &[u8]) -> bool {
        let mut start = 0;
        for (end, reply) in self.automatic.matches(bytes) {
            self.process(&bytes[start..end]);
            start = end;
            if !self.automatic.send(reply, &self.input) {
                self.process(&bytes[start..]);
                return false;
            }
        }
        if start < bytes.len() {
            self.process(&bytes[start..]);
        }
        true
    }

    pub(crate) fn process(&mut self, bytes: &[u8]) {
        let filtered = self.notifications.filter(bytes);
        let mut bytes = filtered.as_ref();
        while !bytes.is_empty() {
            let mut boundary = if self.images_enabled {
                Boundary::ObserveImage
            } else {
                Boundary::None
            };
            let n = self
                .observer
                .advance_until_terminated(&mut boundary, &bytes[..bytes.len().min(BATCH)]);
            let old_base = self.base;
            let before = self.mouse_state();
            // A clear or a screen swap can be preceded by arbitrary output
            // in this read. Observe the grid immediately before its final
            // dispatch byte, including buffered synchronized writes.
            let split = matches!(
                boundary,
                Boundary::Reset { .. } | Boundary::MouseMode { screen: true }
            );
            let prefix = if split { n - 1 } else { 0 };
            if split {
                self.processor.advance(&mut self.term, &bytes[..prefix]);
                if self.processor.sync_bytes_count() > 0 {
                    self.processor.stop_sync(&mut self.term);
                }
                self.trim();
            }
            let prior = self.term.history_size();
            let was_alt = self.alternate();
            let cursor_line = self.term.grid().cursor.point.line.0 as usize;
            let saved = (!was_alt
                && matches!(boundary, Boundary::MouseMode { screen: true })
                && self.directories.mixed(self.base))
            .then(|| Reflow::capture(self.term.grid(), self.base));
            self.processor.advance(&mut self.term, &bytes[prefix..n]);
            bytes = &bytes[n..];
            if (split
                || matches!(
                    boundary,
                    Boundary::Shell(..) | Boundary::Directory(..) | Boundary::ColorQuery
                ))
                && self.processor.sync_bytes_count() > 0
            {
                self.processor.stop_sync(&mut self.term);
            }
            if matches!(boundary, Boundary::ColorQuery) {
                self.respond();
            }
            // Alacritty clears its title stack on RIS without emitting
            // ResetTitle. Queue this in order with OSCs from the same read.
            // ED 3 clears only the history and leaves the title intact.
            if matches!(boundary, Boundary::Reset { title: true }) {
                self.replies.send_event(TermEvent::ResetTitle);
            }
            if before != self.mouse_state()
                || matches!(boundary, Boundary::Reset { .. })
                || (matches!(boundary, Boundary::MouseMode { .. })
                    && self.processor.sync_bytes_count() > 0)
            {
                self.mouse_epoch = next_mouse_epoch();
            }
            let breaks_scroll = matches!(
                boundary,
                Boundary::MouseMode { .. } | Boundary::Reset { .. } | Boundary::ClearScreen
            );
            if self.alternate() != was_alt
                || matches!(boundary, Boundary::Reset { .. } | Boundary::ClearScreen)
            {
                self.navigated = None;
                self.scrollback_epoch = next_mouse_epoch();
            }
            if !was_alt && self.alternate() {
                self.hidden_lines = saved;
                self.hidden_resize = false;
                self.hidden_history = prior;
                self.hidden_cursor = cursor_line;
            }
            if !self.alternate() {
                self.trim();
                if was_alt {
                    // The primary was capped without batch headroom while
                    // hidden. Restore it before the next byte is consumed.
                    self.term.grid_mut().update_history(self.limit + EXTRA);
                    if let Some(old) = self.hidden_lines.take()
                        && self.hidden_resize
                        && !matches!(boundary, Boundary::Reset { .. })
                    {
                        let grid = self.term.grid();
                        self.directories.reflow(
                            grid,
                            self.base,
                            &old,
                            &Reflow::capture(grid, self.base),
                        );
                    }
                    self.hidden_resize = false;
                }
                match boundary {
                    Boundary::Reset { title } => {
                        self.base += prior;
                        self.marks.clear();
                        self.navigated = None;
                        if title {
                            self.last_command_status = None;
                            self.image = None;
                            self.activity.reset();
                            self.directories.clear(self.base);
                        }
                    }
                    Boundary::Directory(dir, reported) => {
                        if self.directory() != &dir {
                            self.activity.directory(&dir);
                        }
                        self.directories
                            .observe(self.term.grid(), self.base, dir, reported)
                    }
                    Boundary::Image(bytes) => self.image = Some(bytes),
                    Boundary::Shell(stage, status) => {
                        match stage {
                            b'C' => self.last_command_status = None,
                            b'D' => {
                                self.last_command_status = status
                                    .as_deref()
                                    .and_then(|s| std::str::from_utf8(s).ok()?.parse().ok())
                            }
                            _ => {}
                        }
                        let grid = self.term.grid();
                        let cursor = &grid.cursor;
                        let row = self.base + grid.history_size() + cursor.point.line.0 as usize;
                        let col = cursor.point.column.0 + usize::from(cursor.input_needs_wrap);
                        self.marks.osc_at(
                            row,
                            col,
                            &[b"633", &[stage], status.as_deref().unwrap_or_default()],
                        );
                        self.activity
                            .shell(stage, grid, self.base, self.marks.latest());
                    }
                    _ => {}
                }
                self.retain_rows();
            }
            if self.motion.running()
                && (self.base != old_base
                    || self.mouse_state().mode != before.mode
                    || breaks_scroll)
            {
                self.motion.cancel();
            }
        }
        self.respond();
        self.revision += 1;
    }

    pub(crate) fn flush_expired_sync(&mut self) -> bool {
        if self
            .processor
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|at| Instant::now() >= at)
        {
            self.flush_sync();
            return true;
        }
        false
    }
    pub(crate) fn flush_sync(&mut self) {
        if self.processor.sync_timeout().sync_timeout().is_some() {
            let before = self.mouse_state();
            self.processor.stop_sync(&mut self.term);
            if before != self.mouse_state() {
                self.motion.cancel();
                self.mouse_epoch = next_mouse_epoch();
            }
            self.trim();
            if !self.alternate() {
                self.retain_rows();
            }
            self.respond();
            self.revision += 1;
        }
    }
    // ConPTY repaints from the top when reflowing a not-yet-full console.
    // Alacritty anchors the bottom instead, pushing even a short prompt into
    // history when a line wraps. Pull back only newly displaced rows and
    // consume only unused space below the cursor before the repaint arrives.
    #[cfg(windows)]
    fn align_conpty_viewport(&mut self) {
        use alacritty_terminal::{grid::GridCell, index::Line};
        let grid = self.term.grid_mut();
        let rows = grid.screen_lines();
        let cols = grid.columns();
        let below = grid.cursor.point.line.0 as usize + 1;
        let spare = (below..rows)
            .rev()
            .take(grid.history_size())
            .take_while(|&r| grid[Line(r as i32)][..].iter().all(GridCell::is_empty))
            .count();
        if spare > 0 {
            // Shrink only the empty tail and pull the displaced rows from
            // history on grow. The final size and absolute rows stay fixed.
            grid.resize(false, rows - spare, cols);
            grid.resize(false, rows, cols);
        }
    }

    // ConPTY only owns the visible console. On growth its synchronous
    // repaint starts at the former screen top. Alacritty fills new space
    // from history instead, which would expose those rows to the repaint.
    // Rotate them back into scrollback before releasing the reader lock.
    fn restore_conpty_top(&mut self, top: usize, view: Option<usize>) {
        use alacritty_terminal::index::Line;
        let grid = self.term.grid_mut();
        let distance = top.saturating_sub(self.base + grid.history_size());
        let shift = distance.min(grid.cursor.point.line.0.max(0) as usize);
        if shift == 0 {
            return;
        }
        let rows = grid.screen_lines();
        grid.scroll_up(&(Line(0)..Line(rows as i32)), shift);
        for cursor in [&mut grid.cursor, &mut grid.saved_cursor] {
            cursor.point.line = Line((cursor.point.line.0 - shift as i32).max(0));
        }
        if let Some(view) = view {
            let target = (self.base + grid.history_size()).saturating_sub(view);
            grid.scroll_display(Scroll::Delta(target as i32 - grid.display_offset() as i32));
        }
        self.trim();
    }

    pub(crate) fn update(&mut self, event: Control) {
        self.update_inner(event, false);
    }

    pub(crate) fn resize_pty(&mut self, next: PtySize) {
        self.update_inner(Control::Resize(next), cfg!(windows));
    }

    fn update_inner(&mut self, event: Control, conpty: bool) {
        let before = self.mouse_state();
        match event {
            Control::Resize(next) => {
                self.motion.cancel();
                self.flush_sync();
                let width_change = self.term.columns() != usize::from(next.cols);
                let rows = usize::from(next.rows);
                if width_change || self.term.screen_lines() != rows {
                    self.navigated = None;
                    self.scrollback_epoch = next_mouse_epoch();
                    if self.alternate() {
                        // Match Grid::grow_lines / shrink_lines for the
                        // primary screen's original physical rows. Width
                        // reflow maps directory identities on return.
                        let growth = rows.saturating_sub(self.term.screen_lines());
                        let pulled = self.hidden_history.min(growth);
                        let pushed = (self.hidden_cursor + 1).saturating_sub(rows);
                        self.hidden_cursor = (self.hidden_cursor + pulled).min(rows - 1);
                        self.hidden_history = self.hidden_history + pushed - pulled;
                        self.cap_hidden_grid();
                    }
                }
                let reflow_directories = self.directories.mixed(self.base);
                let preserve_top = conpty
                    && !self.alternate()
                    && self.term.history_size() > 0
                    && (usize::from(next.rows) > self.term.screen_lines()
                        || usize::from(next.cols) > self.term.columns());
                let screen = self.base + self.term.history_size();
                let offset = self.term.grid().display_offset();
                let view = (offset > 0).then_some(screen.saturating_sub(offset));
                #[cfg(windows)]
                let pinned_top = self.term.columns() > usize::from(next.cols)
                    && !self.alternate()
                    && self.term.history_size() == 0;
                let reflow = (width_change
                    && !self.alternate()
                    && (preserve_top || !self.marks.is_empty() || reflow_directories))
                    .then(|| Reflow::capture(self.term.grid(), self.base));
                self.term.resize(Size(next.rows.into(), next.cols.into()));
                #[cfg(windows)]
                if pinned_top {
                    self.align_conpty_viewport();
                }
                self.trim();
                if let Some(old) = reflow {
                    let grid = self.term.grid();
                    let new = Reflow::capture(grid, self.base);
                    self.marks.after_resize(&old, &new);
                    if reflow_directories {
                        self.directories.reflow(grid, self.base, &old, &new);
                    }
                    if preserve_top {
                        let translate = |row| old.translate(&new, row, 0).map(|(r, _)| r);
                        if let Some(row) = translate(screen) {
                            self.restore_conpty_top(row, view.and_then(translate));
                        }
                    }
                } else if preserve_top {
                    self.restore_conpty_top(screen, view);
                } else if width_change && self.alternate() {
                    self.hidden_resize = true;
                    self.marks.clear();
                }
                if !self.alternate() {
                    self.retain_rows();
                }
                self.revision += 1;
            }
            Control::Reveal(top, revision) if self.revision == revision => {
                self.motion.cancel();
                let target = (self.base() + self.term.history_size()).saturating_sub(top);
                let delta = target as i32 - self.term.grid().display_offset() as i32;
                self.term.scroll_display(Scroll::Delta(delta));
            }
            Control::Scroll(delta) => {
                self.motion.cancel();
                self.move_view(delta);
                return;
            }
            Control::Clear => {
                self.motion.cancel();
                self.mouse_epoch = next_mouse_epoch();
                self.navigated = None;
                self.scrollback_epoch = next_mouse_epoch();
                self.flush_sync();
                self.term.clear_screen(ansi::ClearMode::All);
                if !self.alternate() {
                    self.base += self.term.history_size();
                    self.marks.clear();
                    self.directories.clear(self.base);
                    self.term.clear_screen(ansi::ClearMode::Saved);
                }
                self.term.goto(0, 0);
                self.term.scroll_display(Scroll::Bottom);
                self.revision += 1;
            }
            _ => {}
        }
        if before != self.mouse_state() {
            self.mouse_epoch = next_mouse_epoch();
        }
    }

    pub(crate) fn move_view(&mut self, delta: isize) -> bool {
        let max = self.term.history_size() as isize;
        let before = self.term.grid().display_offset();
        self.term
            .scroll_display(Scroll::Delta(delta.clamp(-max, max) as i32));
        let changed = before != self.term.grid().display_offset();
        if changed {
            self.mouse_epoch = next_mouse_epoch();
        }
        changed
    }
}

impl Buffer {
    /// Decode a standalone VT transcript using the same engine as a live PTY.
    pub fn from_ansi(
        rows: u16,
        cols: u16,
        history: usize,
        bytes: &[u8],
        base: usize,
        revision: u64,
    ) -> Self {
        let (tx, _) = mpsc::sync_channel(1);
        let mut display = Display::new(rows, cols, history, tx);
        display.base = base;
        display.process(bytes);
        display.flush_sync();
        display.revision = revision;
        display.capture()
    }
}

#[cfg(test)]
#[path = "engine_scrollback_tests.rs"]
mod scrollback_tests;

#[cfg(test)]
#[path = "engine_interaction_tests.rs"]
mod interaction_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conpty_growth_preserves_scrollback_and_command_boundaries_before_repaint() {
        let (tx, _) = mpsc::sync_channel(4);
        let mut d = Display::new(4, 12, 64, tx);
        d.process(b"\x1b]633;A\x07$ \x1b]633;B\x07show\r\n\x1b]633;C\x07first\r\nsecond\r\nthird\r\nfourth\r\nfifth\r\n\x1b]633;D;0\x07\x1b]633;A\x07$ \x1b]633;B\x07long_command_here\r\n\x1b]633;C\x07");
        // The last four physical rows start at "fifth". Widening also
        // unwraps the running command. ConPTY then paints at the old top.
        d.update(Control::Scroll(2));
        let view = d.frame().top;
        d.update_inner(Control::Resize(size(12, 32)), true);
        assert_eq!(d.frame().top, view);
        d.process(b"\x1b[Hfifth\r\n$ long_command_here\r\n\x1b[J");
        d.update_inner(Control::Resize(size(6, 22)), true);
        d.update_inner(Control::Resize(size(15, 22)), true);
        let mut b = d.capture();
        let entries = b.recent_commands();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0].command, "long_command_here");
        assert!(entries[0].running);
        assert_eq!(entries[1].command, "show");
        assert_eq!(
            b.command_output(&entries[1]),
            "first\nsecond\nthird\nfourth\nfifth"
        );
    }

    #[cfg(windows)]
    #[test]
    fn conpty_repaint_after_split_keeps_the_prompt_and_all_output_in_place() {
        let (tx, _) = mpsc::sync_channel(4);
        let mut d = Display::new(10, 60, 64, tx);
        d.process(b"\x1b]633;A\x07long-prompt> \x1b]633;B\x07show file\r\n\x1b]633;C\x07First\r\nSecond\r\nThird\r\n\x1b]633;D;0\x07\x1b]633;A\x07long-prompt> \x1b]633;B\x07");
        d.update(Control::Resize(size(9, 12)));
        assert_eq!(d.frame().top, 0);
        d.process(b"\x1b[Hlong-prompt> show file\r\nFirst\r\nSecond\r\nThird\r\nlong-prompt> ");
        let mut b = d.capture();
        let entries = b.recent_commands();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].command, "show file");
        assert_eq!(b.command_output(&entries[0]), "First\nSecond\nThird");
    }

    #[test]
    fn terminal_modes_replies_and_primary_grid_survive_alternate_screen() {
        let (tx, rx) = mpsc::sync_channel(16);
        let mut d = Display::new(3, 12, 5, tx);
        d.process(b"main\x1b[?1h\x1b[?2004h\x1b[?1049h\x1b[Halt\x1b[6n\x1b[18t\x1b[5n");
        assert!(
            d.term
                .mode()
                .contains(TermMode::BRACKETED_PASTE | TermMode::APP_CURSOR | TermMode::ALT_SCREEN)
        );
        assert_eq!(d.frame().lines[0][0].text, "alt");
        assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"\x1b[1;4R");
        assert_eq!(
            rx.try_recv().unwrap().into_bytes().unwrap(),
            b"\x1b[8;3;12t"
        );
        assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"\x1b[0n");
        d.process(b"\x1b[?1049l\x1b[?1l\x1b[?2004l\x1b]52;c;?\x07");
        assert!(
            !d.term.mode().intersects(
                TermMode::BRACKETED_PASTE | TermMode::APP_CURSOR | TermMode::ALT_SCREEN
            )
        );
        assert_eq!(d.frame().lines[0][0].text, "main");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn split_osc_and_utf8_observe_the_cursor_at_the_marker_not_at_end_of_read() {
        let (tx, _) = mpsc::sync_channel(1);
        let mut d = Display::new(6, 14, 3, tx);
        let bytes = "\x1b]133;A\x1b\\$ \x1b]133;B\x07echo 界\r\n\x1b]133;C\x07value\r\n\x1b]133;D;7\x1b\\$ ";
        for b in bytes.as_bytes() {
            d.process(std::slice::from_ref(b));
        }
        let mut buffer = d.capture();
        let entries = buffer.recent_commands();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].command, "echo 界");
        assert_eq!(entries[0].exit, Some(7));
        assert_eq!(buffer.command_output(&entries[0]), "value");
    }

    #[test]
    fn synchronized_output_flushes_and_overflow_preserves_absolute_rows() {
        let (tx, _) = mpsc::sync_channel(1);
        let mut d = Display::new(3, 20, 4, tx);
        d.process(b"\x1b[?2026hbuffered");
        assert!(d.frame().lines[0].is_empty());
        d.flush_sync();
        assert_eq!(d.frame().lines[0][0].text, "buffered");
        d.process(&b"\r\nline".repeat(3600));
        let frame = d.frame();
        assert_eq!(frame.base, 3594);
        assert_eq!(frame.top, 3598);
        d.update(Control::Scroll(isize::MAX));
        assert_eq!(d.frame().top, 3594);
        d.process(b"\r\nnext");
        assert_eq!(d.frame().top, 3595);
    }
}
