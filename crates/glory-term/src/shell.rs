//! Shell markers are sampled at their position in the PTY stream, before
//! parsing the next prompt (several commands may arrive in one read).
use super::{Listener, Session};
use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Term, TermMode},
    vte::{Parser, Perform, ansi::Processor},
};
use std::{
    collections::VecDeque,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Decoder {
    pub ansi: Processor,
    osc: Parser,
}

#[derive(Default)]
struct Marker(Option<Message>, bool);
enum Message {
    Image(std::sync::Arc<[u8]>),
    Directory(Option<PathBuf>),
    Boundary(u8, Option<i32>),
}

fn directory(uri: &str) -> Option<PathBuf> {
    let (host, path) = uri.strip_prefix("file://")?.split_once('/')?;
    if !host.is_empty()
        && !host.eq_ignore_ascii_case("localhost")
        && !["COMPUTERNAME", "HOSTNAME"]
            .iter()
            .any(|name| std::env::var(name).is_ok_and(|s| s.eq_ignore_ascii_case(host)))
    {
        return None;
    }
    if path.contains(['?', '#', '\\'])
        || path.split('%').skip(1).any(|s| {
            !s.as_bytes()
                .get(..2)
                .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return None;
    }
    let path = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    if path.starts_with('/') || path.contains('\\') || path.chars().any(char::is_control) {
        return None;
    }
    #[cfg(windows)]
    {
        let bytes = path.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || &bytes[1..3] != b":/"
            || path[2..].contains(':')
        {
            return None;
        }
        Some(path.replace('/', "\\").into())
    }
    #[cfg(not(windows))]
    Some(Path::new("/").join(path.as_ref()))
}

impl Perform for Marker {
    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        self.0 = match params {
            [b"1337", rest @ ..] if self.1 => crate::images::candidate(rest).map(Message::Image),
            [b"7", rest @ ..] => Some(Message::Directory(
                std::str::from_utf8(&rest.join(&b';'))
                    .ok()
                    .and_then(directory),
            )),
            [b"133", [kind @ b'A'..=b'D'], rest @ ..] => Some(Message::Boundary(
                *kind,
                rest.first()
                    .and_then(|p| std::str::from_utf8(p).ok()?.parse().ok()),
            )),
            _ => None,
        };
    }
    fn terminated(&self) -> bool {
        self.0.is_some()
    }
}

#[derive(Default)]
struct Prompt {
    row: i64,
    input: Option<(i64, Column)>,
    output: Option<(i64, Column)>,
    status: Option<i32>,
}

#[derive(Default)]
pub(super) struct Shell {
    pub images_enabled: bool,
    pub image: Option<std::sync::Arc<[u8]>>,
    cwd: Option<PathBuf>,
    prompts: VecDeque<Prompt>,
    pub navigated: Option<i64>,
    status: Option<i32>,
    running: bool,
    pub origin: i64,
    pub epoch: u64,
    pub revision: u64,
}

pub(super) struct Model {
    pub term: Term<Listener>,
    pub shell: Shell,
}
impl Deref for Model {
    type Target = Term<Listener>;
    fn deref(&self) -> &Self::Target {
        &self.term
    }
}
impl DerefMut for Model {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.term
    }
}

impl Model {
    pub fn reset_positions(&mut self) {
        self.shell.epoch += 1;
        self.shell.revision += 1;
        self.shell.origin = 0;
        self.shell.prompts.clear();
        self.shell.navigated = None;
    }
    // At the history cap, history_size() alone no longer reports scrolls.
    // Alacritty rotates rows, so locate the old last history row by its
    // allocation. Never dereference saved addresses, or retain across reflow.
    fn update(&mut self, parse: impl FnOnce(&mut Term<Listener>)) {
        let old = self.history_size();
        let alt = self.mode().contains(TermMode::ALT_SCREEN);
        let id = |t: &Term<Listener>, n: i32| std::ptr::from_ref(&t.grid()[Line(-n)][Column(0)]);
        let anchor = (old > 0).then(|| id(self, 1));
        parse(&mut self.term);
        self.shell.revision += 1;
        let new = self.history_size();
        if alt != self.mode().contains(TermMode::ALT_SCREEN) || new < old {
            self.reset_positions();
        } else if let Some(anchor) = anchor {
            if let Some(n) = ((new - old + 1) as i32..=new as i32).find(|&n| id(self, n) == anchor)
            {
                self.shell.origin += i64::from(n - 1);
            } else {
                self.reset_positions();
            }
        } else {
            self.shell.origin += new as i64;
        }
        let first = self.shell.origin - new as i64;
        while self.shell.prompts.front().is_some_and(|p| p.row < first) {
            self.shell.prompts.pop_front();
        }
    }
    fn marker(&mut self, message: Message) {
        if self.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let cursor = self.grid().cursor.point;
        let row = self.shell.origin + i64::from(cursor.line.0);
        match message {
            Message::Directory(path) => self.shell.cwd = path,
            Message::Image(data) => self.shell.image = Some(data),
            Message::Boundary(b'A', _) => {
                while self.shell.prompts.back().is_some_and(|p| p.row >= row) {
                    self.shell.prompts.pop_back();
                }
                self.shell.prompts.push_back(Prompt {
                    row,
                    ..Default::default()
                });
                self.shell.running = false;
            }
            Message::Boundary(b'B', _) => {
                if let Some(mark) = self.shell.prompts.back_mut() {
                    mark.input = Some((row, cursor.column));
                }
            }
            Message::Boundary(b'C', _) => {
                self.shell.running = true;
                if let Some(mark) = self.shell.prompts.back_mut() {
                    mark.output = Some((row, cursor.column));
                }
            }
            Message::Boundary(b'D', code) => {
                self.shell.running = false;
                self.shell.status = code;
                if let Some(mark) = self.shell.prompts.back_mut() {
                    mark.status = code;
                }
            }
            _ => (),
        }
    }
    fn navigate(&mut self, previous: bool) -> bool {
        let top = self.shell.origin - self.grid().display_offset() as i64;
        let origin = self.shell.origin;
        let anchor = self
            .shell
            .navigated
            .filter(|&row| row.min(origin) == top)
            .unwrap_or_else(|| {
                if previous && top == origin {
                    self.shell.prompts.back().map_or(top, |p| p.row.max(top))
                } else {
                    top
                }
            });
        let target = if previous {
            self.shell.prompts.iter().rev().find(|p| p.row < anchor)
        } else {
            self.shell.prompts.iter().find(|p| p.row > anchor)
        };
        let Some(mark) = target else { return false };
        let row = mark.row;
        // B and C identify the exact command, excluding the prompt and output.
        // Without C (e.g. a prompt-only PowerShell hook), select its input line.
        let point = |(r, c): (i64, Column)| Point::new(Line((r - origin) as i32), c);
        let selection = mark.input.and_then(|start| {
            let start = point(start);
            let end = mark
                .output
                .map(point)
                .unwrap_or_else(|| self.line_search_right(start));
            if end <= start || end.line > self.bottommost_line() {
                return None;
            }
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(
                end,
                if mark.output.is_some() {
                    Side::Left
                } else {
                    Side::Right
                },
            );
            Some(selection)
        });
        self.shell.navigated = Some(row);
        self.selection = selection;
        self.scroll_display(Scroll::Delta((top - row) as i32));
        true
    }
}

impl Decoder {
    pub fn push(&mut self, model: &mut Model, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let mut marker = Marker(None, model.shell.images_enabled);
            let n = self.osc.advance_until_terminated(&mut marker, bytes);
            model.update(|term| self.ansi.advance(term, &bytes[..n]));
            if let Some(msg) = marker.0 {
                model.marker(msg);
            }
            bytes = &bytes[n..];
        }
    }
    pub fn timeout(&mut self, model: &mut Model) {
        model.update(|term| self.ansi.stop_sync(term));
    }
}

impl Session {
    pub fn directory(&self) -> Option<PathBuf> {
        self.term.lock().shell.cwd.clone()
    }
    pub fn child_directory(&self, fallback: &Path) -> PathBuf {
        self.directory()
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| fallback.to_owned())
    }
    pub fn exit_status(&self) -> Option<i32> {
        let model = self.term.lock();
        if let Some(row) = model.shell.navigated
            && let Ok(i) = model.shell.prompts.binary_search_by_key(&row, |m| m.row)
        {
            return model.shell.prompts[i].status;
        }
        model.shell.status.filter(|_| !model.shell.running)
    }
    pub fn prompt(&self, previous: bool) -> bool {
        self.invalidate();
        self.term.lock().navigate(previous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_local_absolute_directories() {
        let url = if cfg!(windows) {
            "file://localhost/D:/%E4%B8%AD%20abc"
        } else {
            "file:///tmp/%E4%B8%AD%20abc"
        };
        assert!(directory(url).unwrap().ends_with("中 abc"));
        for bad in [
            "file://not-local.invalid/c:/tmp",
            "file:////remote/path",
            "file:///%5c%5cserver/share",
            "file:///a%00",
            "file:///x%FZ",
            "https://localhost/c:/",
        ] {
            assert_eq!(directory(bad), None);
        }
    }
    #[test]
    fn navigate_and_select_commands_on_the_same_screen() {
        let mut model = crate::fixture(100);
        let mut d = Decoder::default();
        d.push(&mut model,b"\x1b]133;A\x07$ \x1b]133;B\x07echo test\x1b]133;C\x07\r\n\x1b]133;D;2\x07\x1b]133;A\x07$ ");
        assert!(model.navigate(true));
        assert_eq!(model.selection_to_string().as_deref(), Some("echo test"));
        assert_eq!(model.shell.prompts[0].status, Some(2));
        assert!(model.navigate(false));
        assert_eq!(model.grid().display_offset(), 0);
    }
    #[test]
    fn fragmented_markers_and_scroll_history() {
        let mut model = crate::fixture(5);
        let mut d = Decoder::default();
        for bytes in b"\x1b]133;A\x07$ cmd\x1b]133;B\x07\r\n\x1b]133;C\x07a\r\nb\r\n\x1b]133;D;7\x1b\\\x1b]133;A\x07$ \r\nc\r\nd\r\ne".chunks(3) {
            d.push(&mut model,bytes);
        }
        assert_eq!(model.shell.status, Some(7));
        assert!(model.navigate(true));
        assert_eq!(model.grid().display_offset(), 1);
        assert!(model.navigate(true));
        assert_eq!(model.grid().display_offset(), 4);
        assert!(model.navigate(false));
        assert_eq!(model.grid().display_offset(), 1);
        d.push(&mut model, b"\r\nf\r\ng");
        assert_eq!(model.shell.prompts.len(), 1);
    }
}
