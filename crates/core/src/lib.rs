//! A native PTY with independent input, output and lifecycle workers. The
//! workbench receives immutable frames. Local scroll operations share the
//! grid lock with parsing, and the PTY worker schedules visible updates.

use std::io;
#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender, SyncSender},
};
use std::thread;
use std::time::{Duration, Instant};
#[path = "model/activity.rs"]
pub mod activity;
#[path = "model/auto_replies.rs"]
pub mod auto_replies;
#[cfg(all(test, feature = "pty-portable"))]
#[path = "model/auto_replies_pty_tests.rs"]
mod auto_replies_pty_tests;

#[cfg(test)]
#[path = "model/bell_stream_tests.rs"]
mod bell_stream_tests;
#[path = "model/cwd.rs"]
mod cwd;
#[path = "model/input.rs"]
mod input;
pub use cwd::Directory;
#[path = "model/directory_rows.rs"]
mod directory_rows;
#[path = "model/engine.rs"]
mod engine;
#[path = "model/fixed_dims.rs"]
mod fixed_dims;

#[path = "model/frame.rs"]
mod frame;
#[path = "model/replay.rs"]
mod replay;

#[path = "model/interaction.rs"]
mod interaction;
#[path = "model/scrollback.rs"]
mod scrollback;
pub use interaction::{CursorShape as GridCursorShape, CursorStyle, Interaction};
pub use scrollback::Scrollback;
#[path = "model/scrolling.rs"]
mod scrolling;
#[path = "model/smooth.rs"]
mod smooth;
#[path = "model/title.rs"]
mod title;
use alacritty_terminal::term::TermMode;
use engine::Display;
use frame::snapshot;
pub use title::clean_title;

const PAINT_INTERVAL: Duration = Duration::from_millis(16);
const HISTORY: usize = Scrollback::MAX;

#[path = "model/buffer.rs"]
pub mod buffer;
#[path = "model/colors.rs"]
pub mod colors;
#[path = "model/completion.rs"]
pub mod completion;
#[path = "model/contrast.rs"]
mod contrast;
#[path = "model/decorations.rs"]
pub mod decorations;
#[path = "model/submit.rs"]
mod submit;

#[path = "model/history.rs"]
pub mod history;
#[path = "model/html.rs"]
mod html;
#[path = "model/suggestions.rs"]
pub mod suggestions;

#[path = "model/links.rs"]
pub mod links;
#[path = "model/marks.rs"]
pub mod marks;
#[path = "model/mouse.rs"]
pub mod mouse;
#[cfg(test)]
#[path = "model/mouse_tests.rs"]
mod mouse_tests;
#[path = "model/notification_stream.rs"]
mod notification_stream;
#[path = "model/osc99.rs"]
pub mod osc99;
#[path = "model/paste.rs"]
pub mod paste;

#[path = "model/command_context.rs"]
pub mod command_context;
#[path = "model/row_diff.rs"]
pub mod row_diff;
#[path = "model/search.rs"]
pub mod search;
#[path = "model/selection.rs"]
pub mod selection;

#[path = "model/sticky_scroll.rs"]
pub mod sticky_scroll;
#[path = "model/theme.rs"]
pub mod theme;
pub use buffer::Buffer;
pub use html::HtmlMetrics;
pub use row_diff::RowDiffCache;
pub use scrolling::{ScrollViewport, WheelMovement};

/// Zero-based absolute buffer row and terminal column. A wide glyph spans
/// two columns, independent of its UTF-8 byte length.
pub type Point = (usize, usize);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Hit {
    pub start: Point,
    /// Exclusive end on the last row containing a matched glyph.
    pub end: Point,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub col: usize,
    pub text: String,
    pub color: String,
    pub background: String,
    pub bold: bool,
    /// Palette at capture time for workbench rendering of live and frozen rows.
    pub ink: Option<colors::Ink>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub cols: usize,
    pub top: usize,
    pub base: usize,
    pub revision: u64,
    pub alternate: bool,
    pub marks: Vec<marks::Mark>,
    pub lines: Vec<Vec<Span>>,
    /// A soft wrap continues on the next screen row without a newline.
    pub wrapped: Vec<bool>,
    pub cursor: Option<(usize, usize)>,
    pub cursor_style: CursorStyle,
    pub cursor_cells: u8,
    pub overrides: theme::Overrides,
    pub scrollback: usize,
}

#[derive(Debug)]
pub enum Event {
    Changed,
    AutoRepliesStopped,
    PasteCancelled,
    Process(Foreground),
    Exit(String),
}

/// Shared by the terminal and the debug console. The first 16 slots use
/// the workbench palette, followed by the xterm cube and grayscale ramp.
pub fn indexed_rgb(index: u8) -> (u8, u8, u8) {
    const ANSI: [u32; 16] = [
        0x20232B, 0xEE7884, 0x9CD38A, 0xE9BD73, 0x80A7F5, 0xBA96ED, 0x6AD0CA, 0xD5D9E3, 0x78849A,
        0xFF93A0, 0xB7E99C, 0xFFD790, 0xA5C6FF, 0xDAB7FF, 0x94EBDE, 0xFFFFFF,
    ];
    match index {
        n @ 0..=15 => {
            let [_, r, g, b] = ANSI[n as usize].to_be_bytes();
            (r, g, b)
        }
        n @ 16..=231 => {
            let i = n - 16;
            let channel = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (channel(i / 36), channel(i / 6 % 6), channel(i % 6))
        }
        n => {
            let value = 8 + (n - 232) * 10;
            (value, value, value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_hands_pending_wheel_to_the_retained_grid_only_on_normal_exit() {
        for closing in [false, true] {
            let harness = mouse_tests::Harness::new(8);
            let term = &harness.term;
            let state = harness.feed(&b"line\r\n".repeat(30));
            term.scroll_wheel(state, 12, WheelMovement::Smooth);
            assert!(term.smooth_scrolling());
            assert!(term.history_scroll_deadline().is_none());
            term.tick_history_scroll(Instant::now() + Duration::from_secs(1));
            assert_eq!(term.mouse_state().offset, 0);

            term.shared.closing.store(closing, Ordering::Release);
            term.shared.exited.store(true, Ordering::Release);
            term.shared.finish_output();
            assert!(term.frame().cursor.is_none());
            assert_eq!(term.smooth_scrolling(), !closing);
            assert_eq!(term.history_scroll_deadline().is_some(), !closing);
            term.tick_history_scroll(Instant::now() + Duration::from_secs(1));
            assert_eq!(term.mouse_state().offset, if closing { 0 } else { 12 });
            assert!(term.history_scroll_deadline().is_none());
            assert!(term.frame().cursor.is_none());
            assert!(term.write(b"input").is_err());
            assert!(term.paste("input").is_err());
            harness.expect(&[]);
        }
    }

    fn display() -> Display {
        let (tx, _) = mpsc::sync_channel(8);
        Display::new(3, 30, 10, tx)
    }

    #[test]
    fn command_rows_and_reveals_follow_eviction_and_reject_old_revisions() {
        let mut d = display();
        for i in 0..16 {
            d.process(
                format!(
                    "\x1b]633;A\x07PS> \x1b]633;B\x07test {i}\x1b]633;C\x07\r\n\x1b]633;D;0\x07"
                )
                .as_bytes(),
            );
        }
        let current = d.frame();
        assert_eq!((current.base, current.top), (4, 14));
        assert_eq!(current.marks.first().unwrap().row, 4);
        assert_eq!(current.marks.last().unwrap().exit, Some(0));
        d.update(Control::Reveal(5, current.revision));
        assert_eq!(d.frame().top, 5);
        d.process(b"new");
        d.update(Control::Reveal(12, current.revision));
        assert_eq!(d.frame().top, 5);
        d.process(b"\x1b[?1049h\x1b]133;A\x07");
        assert!(d.frame().marks.is_empty());
        d.process(b"\x1b[?1049l");
        assert_eq!(d.frame().marks, current.marks);
        d.process(b"\x1b[3J\x1b[H\x1b]633;A\x07\x1b]633;B\x07");
        assert_eq!(d.frame().marks.len(), 1);
        assert_eq!(d.frame().marks[0].row, d.frame().base);
        d.update(Control::Clear);
        assert!(d.frame().marks.is_empty());
    }

    #[test]
    fn color_runs_wide_cells_and_cursor() {
        let mut display = display();
        let first = "A界".as_bytes();
        display.process(&first[..2]); // UTF-8 may cross a read boundary.
        display.process(&first[2..]);
        display.process(b"\x1b[1;38;2;1;2;3;48;5;196mxy\x1b[7mz");
        let frame = display.frame();
        assert_eq!(frame.cursor, Some((0, 6)));
        assert_eq!(frame.lines[0].len(), 3);
        assert_eq!(frame.lines[0][0].text, "A界");
        let span = &frame.lines[0][1];
        assert_eq!(span.col, 3);
        assert_eq!(span.text, "xy");
        assert!(span.bold);
        assert_eq!(span.color, "#010203");
        assert_eq!(span.background, "#FF0000");
        assert_eq!(frame.lines[0][2].background, "#010203");
        display.process(b"\x1b[?25l");
        assert!(display.frame().cursor.is_none());
        assert_eq!(indexed_rgb(255), (238, 238, 238));
    }

    #[test]
    fn viewport_scroll_resize_and_clear() {
        let mut display = display();
        display.process(b"one\r\ntwo\r\nthree\r\nfour");
        display.update(Control::Scroll(100));
        let frame = display.frame();
        assert_eq!(frame.scrollback, 1);
        assert_eq!(frame.lines[0][0].text, "one");
        assert_eq!(frame.cursor, None);
        display.update(Control::Scroll(isize::MIN));
        assert_eq!(display.frame().lines[0][0].text, "two");
        display.update(Control::Resize(size(5, 20)));
        display.update(Control::Clear);
        let frame = display.frame();
        assert_eq!(frame.cursor, Some((0, 0)));
        assert_eq!(frame.lines.len(), 5);
        assert!(frame.lines.iter().all(Vec::is_empty));
        assert_eq!(frame.scrollback, 0);
    }

    #[test]
    fn answers_cursor_position_queries() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut display = Display::new(3, 30, 10, tx);
        display.process(b"\x1b[2;8H\x1b[6n");
        assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"\x1b[2;8R");
    }

    #[test]
    fn inactive_screen_retains_scrollback_while_another_is_cleared() {
        let mut one = display();
        let mut two = display();
        one.process(b"one\r\ntwo\r\nthree\r\nfour");
        one.update(Control::Scroll(1));
        two.process(b"other session");
        let before = one.frame();
        two.update(Control::Clear);
        two.update(Control::Resize(size(5, 40)));
        assert_eq!(before, one.frame());
        assert_eq!(before.scrollback, 1);
        assert_eq!(two.frame().scrollback, 0);
    }

    #[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
    #[test]
    #[ignore = "starts two independent interactive shells in temporary directories"]
    fn multiple_real_ptys_keep_input_output_and_history_separate() {
        let folder_a = tempfile::tempdir().unwrap();
        let folder_b = tempfile::tempdir().unwrap();
        for (dir, marker) in [
            (folder_a.path(), "DEVET-FIRST-PTY"),
            (folder_b.path(), "DEVET-SECOND-PTY"),
        ] {
            let lines = format!("{}{marker}\n", "history\n".repeat(32));
            std::fs::write(dir.join("proof.txt"), lines).unwrap();
        }
        let first = Terminal::spawn(folder_a.path(), 12, 120, |_| {}).unwrap();
        let second = Terminal::spawn(folder_b.path(), 14, 110, |_| {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let wait = |term: &Terminal, done: &dyn Fn(&Frame, &str) -> bool| {
            loop {
                let frame = term.frame();
                let text = frame
                    .lines
                    .iter()
                    .flatten()
                    .map(|s| s.text.as_str())
                    .collect::<String>();
                if done(&frame, &text) {
                    return text;
                }
                assert!(Instant::now() < deadline, "PTY timed out: {text:?}");
                thread::sleep(Duration::from_millis(25));
            }
        };
        #[cfg(windows)]
        let read = b"Get-Content -LiteralPath proof.txt\r";
        #[cfg(unix)]
        let read = b"cat proof.txt\r";
        for terminal in [&first, &second] {
            wait(terminal, &|_, s| !s.trim().is_empty());
            terminal.write(read).unwrap();
        }
        let a = wait(&first, &|_, s| s.contains("DEVET-FIRST-PTY"));
        let b = wait(&second, &|_, s| s.contains("DEVET-SECOND-PTY"));
        assert!(!a.contains("DEVET-SECOND-PTY") && !b.contains("DEVET-FIRST-PTY"));
        first.scroll(3);
        wait(&first, &|f, _| f.scrollback > 0);
        assert_eq!(second.frame().scrollback, 0);
        second.resize(16, 96);
        wait(&second, &|f, _| f.lines.len() == 16);
        assert_eq!(first.frame().lines.len(), 12);
        let closed = [first.close(), second.close()];
        for receipt in closed {
            receipt
                .recv_timeout(Duration::from_secs(8))
                .expect("PTY was not reaped");
        }
    }

    #[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
    #[test]
    #[ignore = "starts a real interactive shell in a temporary workspace"]
    fn real_pty_smoke() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("proof.txt"), "DEVET-PTY-OUTPUT").unwrap();
        let (tx, rx) = mpsc::channel();
        let terminal = Terminal::spawn(workspace.path(), 12, 96, move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        terminal.resize(14, 108);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut typed = false;
        let mut found = false;
        loop {
            let event = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("timed out waiting for the shell");
            if let Event::Exit(message) = event {
                assert!(found, "shell exited before sending output: {message}");
                assert!(message.ends_with("code 7"), "{message}");
                break;
            }
            let frame = terminal.frame();
            let output = frame
                .lines
                .iter()
                .flatten()
                .map(|span| span.text.as_str())
                .collect::<String>();
            if !typed && frame.lines.len() == 14 && !output.trim().is_empty() {
                #[cfg(windows)]
                terminal
                    .write(b"Get-Content -LiteralPath proof.txt\r")
                    .unwrap();
                #[cfg(unix)]
                terminal.write(b"cat proof.txt\r").unwrap();
                typed = true;
            } else if typed && !found && output.contains("DEVET-PTY-OUTPUT") {
                found = true;
                terminal.write(b"exit 7\r").unwrap();
            }
        }
        assert!(terminal.write(b"ignored").is_err());
        // Resizing an exited pane must reflow its last frame locally.
        terminal.resize(8, 62);
        let frame = terminal.frame();
        assert_eq!((frame.lines.len(), frame.cols), (8, 62));
        assert!(frame.cursor.is_none());
    }
}

mod client;
pub use alacritty_terminal::vte::ansi::CursorShape;
pub use client::{
    Command, DARK, DUSK, FOREST, Geometry, LIGHT, Palette, Run, Search, SearchResult, Session,
    SessionOptions, visible_text,
};
#[cfg(feature = "glory-view")]
pub use client::{VIEWPORT_CSS, viewport};
#[cfg(feature = "glory-view")]
pub mod view;
#[cfg(feature = "glory-view")]
pub use view::TerminalView;
mod runtime;
#[cfg(feature = "pty-portable")]
use portable_pty::PtySize;
#[cfg(test)]
use runtime::Shared;
#[cfg(all(
    test,
    windows,
    any(feature = "pty-alacritty", feature = "pty-portable")
))]
use runtime::default_shell as shell;
pub use runtime::{BufferSource, SpawnOptions, Terminal, default_shell};
use runtime::{Control, size};
#[cfg(not(feature = "pty-portable"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PtySize {
    rows: u16,
    cols: u16,
    pixel_width: u16,
    pixel_height: u16,
}
mod api;
pub use api::*;
pub mod foreground;
pub mod layout;
pub mod profiles;
pub mod transport;
pub use foreground::Foreground;
pub use transport::{Transport, TransportRead, TransportWaker, WakeSignal};
mod headless;
pub use headless::{InputModes, TerminalModel};

#[cfg(all(test, any(feature = "pty-portable", feature = "pty-alacritty")))]
fn fixture_env() -> std::collections::BTreeMap<String, Option<String>> {
    // Portable can unset variables. Alacritty can only override them.
    let value = (!cfg!(feature = "pty-portable")).then(String::new);
    [("ENV".into(), value.clone()), ("BASH_ENV".into(), value)].into()
}

#[cfg(all(test, any(feature = "pty-portable", feature = "pty-alacritty")))]
fn check_fixture(term: &Terminal) {
    if let Some(reason @ (ExitReason::StartupFailed(_) | ExitReason::IoError(_))) =
        term.end_reason()
    {
        panic!("PTY fixture failed: {reason:?}");
    }
}
