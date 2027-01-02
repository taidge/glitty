//! Deterministic terminal parser without a child, driver, UI or host callbacks.
use super::*;
use alacritty_terminal::grid::Dimensions;

pub struct TerminalModel {
    display: Display,
    replies: Receiver<input::Input>,
}

/// Live input protocols requested by the foreground application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputModes {
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub focus: bool,
    pub mouse: bool,
    pub sgr_mouse: bool,
    pub drag: bool,
    pub motion: bool,
}

impl TerminalModel {
    /// Record only the visible editable command. Call on an explicit Enter,
    /// before forwarding it, never for arbitrary text, paste or PTY output.
    pub fn remember_command(&self, history: &mut suggestions::History) -> bool {
        history.remember_prompt(&self.display)
    }

    /// An optional suffix for the live cursor. Recheck under the same lock
    /// immediately before accepting the displayed suffix, without a newline.
    pub fn command_suggestion(&self, history: &suggestions::History) -> Option<String> {
        history
            .suggest(&self.display)
            .map(|suggestion| suggestion.suffix)
    }

    pub fn input_modes(&self) -> InputModes {
        let m = self.display.term.mode();
        InputModes {
            application_cursor: m.contains(TermMode::APP_CURSOR),
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            focus: m.contains(TermMode::FOCUS_IN_OUT),
            mouse: m.intersects(TermMode::MOUSE_MODE),
            sgr_mouse: m.contains(TermMode::SGR_MOUSE),
            drag: m.contains(TermMode::MOUSE_DRAG),
            motion: m.contains(TermMode::MOUSE_MOTION),
        }
    }

    /// Encode a logical key press (1), repeat (2) or release (3) according
    /// to the active Kitty keyboard stack and application cursor mode.
    pub fn encode_key(
        &self,
        key: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
        event: u8,
    ) -> Option<String> {
        client::input::key_event(key, ctrl, alt, shift, event, *self.display.term.mode())
    }

    /// Emit focus transitions only when DECSET 1004 is currently active.
    pub fn encode_focus(&self, focused: bool) -> Option<&'static [u8]> {
        self.display
            .term
            .mode()
            .contains(TermMode::FOCUS_IN_OUT)
            .then_some(if focused { b"\x1b[I" } else { b"\x1b[O" })
    }

    /// Check multiline clipboard input against live bracketed-paste state.
    pub fn check_paste(&self, text: &str, warning: paste::Warning) -> paste::PasteCheck {
        let bracketed = self.display.term.mode().contains(TermMode::BRACKETED_PASTE);
        paste::check_paste(text, bracketed, warning)
    }

    /// Format approved clipboard text for the active paste mode, stripping
    /// embedded escapes so a bracketed paste cannot terminate early.
    pub fn encode_paste(&self, text: &str) -> String {
        client::input::paste(text, *self.display.term.mode())
    }

    /// Encode a pointer event at zero-based `(column, row)` in the live
    /// viewport. Returns `None` while scrolled back or outside mouse mode.
    pub fn encode_mouse(&self, event: mouse::Event) -> Option<Vec<u8>> {
        self.display.mouse_state().report(event)
    }

    /// Encode wheel motion when mouse reporting or alternate scroll owns it.
    pub fn encode_wheel(
        &self,
        column: usize,
        row: usize,
        lines: isize,
        modifiers: mouse::Modifiers,
    ) -> Option<Vec<u8>> {
        self.display
            .mouse_state()
            .wheel(column, row, lines, modifiers)
    }

    pub fn view(&self) -> links::View {
        let grid = self.display.term.grid();
        let base = self.display.base();
        links::View {
            top: base + grid.history_size().saturating_sub(grid.display_offset()),
            base,
            revision: self.display.revision,
            cols: grid.columns(),
            rows: grid.screen_lines(),
            alternate: self.display.term.mode().contains(TermMode::ALT_SCREEN),
        }
    }

    /// Jump to an absolute buffer row only if `revision` still matches.
    pub fn reveal(&mut self, top: usize, revision: u64) {
        self.display.update(Control::Reveal(top, revision));
    }

    /// Extract a completed command and bounded output tail without cloning
    /// scrollback. Returns `None` on the alternate screen or for running rows.
    pub fn command_context(&self, row: usize) -> Option<command_context::CommandContext> {
        if self.display.term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let mark = self
            .display
            .marks
            .at_or_before(row)
            .filter(|mark| mark.row == row)?;
        command_context::CommandContext::read(self.display.term.grid(), self.display.base(), mark)
    }

    /// Extract the most recent completed command block on the primary screen.
    pub fn latest_command_context(&self) -> Option<command_context::CommandContext> {
        if self.display.term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let grid = self.display.term.grid();
        let base = self.display.base();
        let bottom = base + grid.total_lines().saturating_sub(1);
        self.display
            .marks
            .visible(base, bottom)
            .iter()
            .rev()
            .find_map(|mark| command_context::CommandContext::read(grid, base, mark))
    }

    /// Resolve a URL or `file:line:col` link at an absolute `(row, column)`
    /// inside the current viewport without cloning the retained scrollback.
    pub fn link_at(&self, point: Point) -> Option<links::Link> {
        buffer::link_line(
            self.display.term.grid(),
            *self.display.term.mode(),
            self.display.base(),
            self.display.revision,
            self.view(),
            point,
        )?
        .resolve()
    }

    /// Project sticky prompt and command header lines for the scrolled view.
    pub fn sticky_scroll(
        &self,
        max_lines: usize,
        ignored: &[String],
    ) -> Option<sticky_scroll::StickyScroll> {
        sticky_scroll::project(&self.display, self.view(), max_lines, ignored)
    }

    /// Positive values move towards older output.
    pub fn scroll(&mut self, lines: i32) {
        self.display.update(Control::Scroll(lines as isize));
    }

    pub fn clear(&mut self) {
        self.display.update(Control::Clear);
    }

    pub fn set_palette(&mut self, palette: theme::Palette) {
        self.display.palette = palette;
    }

    pub fn set_kitty_keyboard(&mut self, enabled: bool) {
        self.display.set_kitty_keyboard(enabled);
    }

    pub fn synchronizing(&self) -> bool {
        self.display.synchronizing()
    }

    pub fn new(geometry: Geometry, options: SessionOptions) -> Self {
        let (input, replies) = mpsc::sync_channel(256);
        let w = geometry.window();
        let mut display = Display::new(w.num_lines, w.num_cols, options.history, input);
        display.cell_size = (w.cell_width, w.cell_height);
        options.apply(&mut display);
        Self { display, replies }
    }

    /// Only sanitized display history is imported. Terminal requests and
    /// side effects in saved transcripts are discarded before live parsing.
    pub fn with_replay(geometry: Geometry, options: SessionOptions, history: &str) -> Self {
        let mut model = Self::new(geometry, options);
        model.display.restore_replay(history);
        model
    }

    /// Matching is opt-in and applies only to future live input.
    pub fn set_auto_replies(&mut self, rules: auto_replies::Rules) {
        self.display.automatic.replace(rules);
    }
    pub fn enable_notifications(&mut self, enabled: bool) {
        self.display.notifications.configure(enabled);
    }
    pub fn take_notifications(&mut self) -> Result<Vec<String>, String> {
        self.display.notifications.drain()
    }
    /// Return responses in stream order, independently of frame consumption.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in bytes.chunks(512) {
            self.display.process_live(chunk);
            self.drain(&mut out);
        }
        out
    }
    fn drain(&self, out: &mut Vec<u8>) {
        for message in self.replies.try_iter().filter_map(input::Input::into_bytes) {
            out.extend(message);
        }
    }
    pub fn resize(&mut self, geometry: Geometry) {
        let w = geometry.window();
        self.display.cell_size = (w.cell_width, w.cell_height);
        self.display
            .update(Control::Resize(size(w.num_lines, w.num_cols)));
    }
    pub fn flush_expired_sync(&mut self) -> Vec<u8> {
        self.display.flush_expired_sync();
        let mut out = Vec::new();
        self.drain(&mut out);
        out
    }
    pub fn finish(&mut self) -> Vec<u8> {
        self.display.flush_sync();
        let mut out = Vec::new();
        self.drain(&mut out);
        out
    }
    pub fn snapshot_frame(&self) -> Frame {
        self.display.frame()
    }
    pub fn capture(&self) -> Buffer {
        self.display.capture()
    }
    pub fn title(&self) -> Option<&str> {
        self.display.title.as_deref()
    }
    pub fn directory(&self) -> &Directory {
        self.display.directory()
    }
    pub fn take_bell(&self) -> Option<Instant> {
        self.display.take_bell()
    }
    pub fn command_status(&self) -> Option<i32> {
        self.display.last_command_status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_controls_live_grid_and_reads_input_modes() {
        let mut model = TerminalModel::new(Geometry::new(80, 4, 8., 16.), Default::default());
        model.feed(b"\x1b[?1;1004;1002;1006;2004h");
        let modes = model.input_modes();
        assert!(modes.application_cursor && modes.focus && modes.bracketed_paste);
        assert!(modes.mouse && modes.sgr_mouse && modes.drag && !modes.motion);
        model.feed(&b"row\r\n".repeat(20));
        model.scroll(3);
        assert_eq!(model.snapshot_frame().scrollback, 3);
        model.clear();
        let frame = model.snapshot_frame();
        assert_eq!(frame.scrollback, 0);
        assert!(frame.lines.iter().all(Vec::is_empty));
    }

    #[test]
    fn fragments_match_stream_and_preserve_geometry() {
        let input = "a界e\u{301}\x1b]2;title\x07\x1b[6n\x1b[14t\x1b]133;D;12\x07";
        for cols in [500, 512, 513, 600] {
            let g = Geometry::new(cols, 4, 9., 18.);
            let mut single = TerminalModel::new(g, Default::default());
            let mut split = TerminalModel::new(g, Default::default());
            let reply = single.feed(input.as_bytes());
            let fragmented: Vec<u8> = input
                .as_bytes()
                .chunks(1)
                .flat_map(|b| split.feed(b))
                .collect();
            assert_eq!(reply, fragmented);
            assert_eq!(
                reply,
                format!("\x1b[1;5R\x1b[4;72;{}t", 9 * cols).as_bytes()
            );
            let frame = single.snapshot_frame();
            assert_eq!(frame.lines, split.snapshot_frame().lines);
            assert_eq!(frame.cursor, Some((0, 4)));
            assert_eq!(split.title(), Some("title"));
            assert_eq!(split.command_status(), Some(12));
            split.resize(Geometry::new(80, 5, 8., 16.));
            assert_eq!(split.feed(b"\x1b[14t"), b"\x1b[4;80;640t");
        }
    }

    #[test]
    fn reply_order_survives_every_split() {
        for input in [
            b"Ready\x1b[6nSecondFirst\x1b[5n".as_slice(),
            b"\x1b[?2026hReady\x1b[6n\x1b[?2026lSecondFirst\x1b[5n",
        ] {
            for cut in 0..=input.len() {
                let mut model =
                    TerminalModel::new(Geometry::new(80, 6, 8., 16.), Default::default());
                model.set_auto_replies(
                    auto_replies::Rules::new([
                        ("First", "1"),
                        ("Second", "2"),
                        ("Ready", "OK"),
                        ("dy", "!"),
                    ])
                    .unwrap(),
                );
                let mut result = model.feed(&input[..cut]);
                result.extend(model.feed(&input[cut..]));
                assert_eq!(result, b"OK!\x1b[1;6R21\x1b[0n", "split {cut}");
            }
        }
    }
    #[test]
    fn live_replies_and_notifications_require_opt_in() {
        let mut model = TerminalModel::new(Geometry::new(80, 6, 8., 16.), Default::default());
        let notice = b"\x1b]99;i=test;hello\x07";
        assert!(model.feed(b"question?").is_empty());
        model.feed(notice);
        assert!(model.take_notifications().unwrap().is_empty());
        model.set_auto_replies(auto_replies::Rules::new([("question?", "yes\r")]).unwrap());
        model.enable_notifications(true);
        assert!(model.feed(b"ques").is_empty());
        assert_eq!(model.feed(b"tion?"), b"yes\r");
        model.feed(notice);
        assert_eq!(model.take_notifications().unwrap().len(), 1);
        model.set_auto_replies(Default::default());
        assert!(model.feed(b"question?").is_empty());
    }

    #[test]
    fn replay_has_no_live_effects() {
        let mut model = TerminalModel::with_replay(
            Geometry::new(80, 6, 8., 16.),
            Default::default(),
            "old text\x07\x1b[6n\x1b]2;bad\x07\x1b]133;D;7\x07\x1b]7;file:///C:/malicious\x07\x1b[?1049h",
        );
        assert!(model.finish().is_empty());
        assert_eq!(model.directory(), &Directory::Launch);
        assert_eq!(model.command_status(), None);
        assert_eq!(model.title(), None);
        assert!(model.take_bell().is_none());
        assert!(!model.snapshot_frame().alternate);
        assert_eq!(model.feed(b"\x1b[5n"), b"\x1b[0n");
    }

    #[test]
    fn encodes_keys_focus_paste_and_mouse_against_live_protocols() {
        let mut model = TerminalModel::new(Geometry::new(80, 6, 8., 16.), Default::default());
        assert_eq!(
            model.encode_key("Tab", false, false, true, 1).as_deref(),
            Some("\x1b[Z")
        );
        assert_eq!(
            model
                .encode_key("ArrowUp", false, false, false, 1)
                .as_deref(),
            Some("\x1b[A")
        );
        assert_eq!(model.encode_focus(true), None);
        assert!(matches!(
            model.check_paste("one\ntwo", paste::Warning::Auto),
            paste::PasteCheck::Ask { count: 2, .. }
        ));
        assert_eq!(model.encode_paste("one\r\ntwo"), "one\rtwo");

        model.feed(b"\x1b[?1;1000;1004;1006;2004h\x1b[>3u");
        assert_eq!(
            model
                .encode_key("ArrowUp", false, false, false, 1)
                .as_deref(),
            Some("\x1b[A")
        );
        assert_eq!(
            model.encode_key("c", true, false, false, 1).as_deref(),
            Some("\x1b[99;5u")
        );
        assert_eq!(
            model.encode_key("c", true, false, false, 3).as_deref(),
            Some("\x1b[99;5:3u")
        );
        assert_eq!(model.encode_focus(true), Some(b"\x1b[I".as_slice()));
        assert_eq!(model.encode_focus(false), Some(b"\x1b[O".as_slice()));
        assert_eq!(
            model.check_paste("one\ntwo", paste::Warning::Auto),
            paste::PasteCheck::Paste("one\ntwo".into())
        );
        assert_eq!(
            model.encode_paste("a\r\nb\x1b[201~"),
            "\x1b[200~a\nb[201~\x1b[201~"
        );
        let click = mouse::Event {
            button: mouse::Button::Left,
            action: mouse::Action::Down,
            column: 4,
            row: 2,
            modifiers: Default::default(),
        };
        assert_eq!(
            model.encode_mouse(click).as_deref(),
            Some(b"\x1b[<0;5;3M".as_slice())
        );

        model.feed(&b"line\r\n".repeat(12));
        model.scroll(2);
        assert_eq!(model.encode_mouse(click), None);
        model.scroll(-10);

        model.feed(b"\x1b[<1u\x1b[?1000l\x1b[?1049;1007h");
        assert_eq!(
            model.encode_wheel(0, 0, 2, Default::default()).as_deref(),
            Some(b"\x1bOA\x1bOA".as_slice())
        );
    }

    #[test]
    fn inspects_command_blocks_links_sticky_headers_and_reveals_live_rows() {
        let mut model = TerminalModel::new(Geometry::new(40, 5, 8., 16.), Default::default());
        model.feed(
            concat!(
                "\x1b]133;A\x07$ \x1b]133;B\x07cargo test\x1b]133;C\x07\r\n",
                "ok 1\r\nhttps://example.com/docs\r\n\x1b]133;D;0\x07",
                "\x1b]133;A\x07$ \x1b]133;B\x07cargo check\x1b]133;C\x07\r\n",
                "err 1\r\nerr 2\r\nerr 3\r\nerr 4\r\nerr 5\r\n\x1b]133;D;101\x07",
                "\x1b]133;A\x07$ "
            )
            .as_bytes(),
        );

        let latest = model.latest_command_context().unwrap();
        assert_eq!(latest.command, "cargo check");
        assert!(!latest.success);
        assert!(latest.tail.iter().any(|line| line == "err 5"));

        let first = model.command_context(0).unwrap();
        assert_eq!(first.command, "cargo test");
        assert!(first.success);

        model.scroll(1);
        assert_eq!(model.sticky_scroll(2, &[]).unwrap().reveal, (3, 3));
        model.scroll(2);
        let sticky = model.sticky_scroll(2, &[]).unwrap();
        assert_eq!(sticky.reveal, (0, 0));
        let stale_rev = sticky.view.revision;
        model.reveal(sticky.reveal.0, stale_rev);
        assert_eq!(model.view().top, 0);
        let link = model.link_at((2, 4)).unwrap();
        assert_eq!(
            link.target,
            links::Target::Web("https://example.com/docs".into())
        );

        model.feed(b"echo");
        model.reveal(3, stale_rev);
        assert_ne!(model.view().top, 3);

        model.feed(b"\x1b[?1049h");
        assert!(model.latest_command_context().is_none());
        assert!(model.sticky_scroll(2, &[]).is_none());
    }
}
