//! Glitty's prompt navigation over the shared OSC 7/133/633 model.
use super::Session;
use crate::{Directory, Display, marks::Mark};
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::TermMode,
};
use std::path::{Path, PathBuf};

fn directory(location: &Directory) -> Option<PathBuf> {
    match location {
        Directory::Local(path) => Some(path.as_ref().clone()),
        Directory::Launch | Directory::Unavailable => None,
    }
}

fn command_selection(display: &Display, mark: &Mark, origin: usize) -> Option<Selection> {
    // OSC columns are boundaries. A deferred wrap places a boundary one
    // past the last cell, which must be represented by its right side.
    let boundary = |row: usize, col: usize| {
        if row < display.base() || row >= origin + display.screen_lines() || col > display.columns()
        {
            return None;
        }
        let line = Line((row as i64 - origin as i64) as i32);
        Some(if col == display.columns() {
            (Point::new(line, display.last_column()), Side::Right)
        } else {
            (Point::new(line, Column(col)), Side::Left)
        })
    };
    let (start, from) = boundary(mark.command?, mark.command_col)?;
    let (end, to) = match mark.executed {
        Some(row) => boundary(row, mark.executed_col)?,
        // Prompt-only hooks give us B but not C. Select the input line.
        None => (display.line_search_right(start), Side::Right),
    };
    if end < start || end == start && (from == Side::Right || to == Side::Left) {
        return None;
    }
    let mut selection = Selection::new(SelectionType::Simple, start, from);
    selection.update(end, to);
    Some(selection)
}

fn navigate(display: &mut Display, previous: bool) -> bool {
    if display.mode().contains(TermMode::ALT_SCREEN) {
        return false;
    }
    let origin = display.base() + display.history_size();
    let top = origin - display.grid().display_offset();
    let anchor = display
        .navigated
        .filter(|&row| row.min(origin) == top)
        .unwrap_or_else(|| {
            if previous && top == origin {
                display.marks.latest().map_or(top, |m| m.row.max(top))
            } else {
                top
            }
        });
    let target = if previous {
        anchor
            .checked_sub(1)
            .and_then(|row| display.marks.at_or_before(row))
    } else {
        display.marks.after(anchor)
    };
    let Some(mark) = target else { return false };
    let row = mark.row;
    if row < display.base() || row >= origin + display.screen_lines() {
        return false;
    }
    let selection = command_selection(display, mark, origin);
    display.motion.cancel();
    display.navigated = Some(row);
    display.selection = selection;
    display.move_view(top as isize - row as isize);
    true
}

fn status(display: &Display) -> Option<i32> {
    if let Some(row) = display.navigated
        && let Some(mark) = display.marks.at_or_before(row).filter(|m| m.row == row)
    {
        return mark.exit;
    }
    // A shell can report a completed command before its first prompt.
    display.last_command_status
}

impl Session {
    pub fn directory(&self) -> Option<PathBuf> {
        directory(self.model().directory())
    }
    pub fn child_directory(&self, fallback: &Path) -> PathBuf {
        self.directory()
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| fallback.to_owned())
    }
    pub fn exit_status(&self) -> Option<i32> {
        status(&self.model())
    }
    pub fn prompt(&self, previous: bool) -> bool {
        self.invalidate();
        let mut display = self.model();
        if !navigate(&mut display, previous) {
            return false;
        }
        self.terminal.shared.replace_frame(&display);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::fixture;

    fn location(uri: &str) -> Option<PathBuf> {
        directory(&crate::cwd::parse(&[b"7", uri.as_bytes()])?)
    }

    #[test]
    fn only_local_absolute_directories() {
        let url = if cfg!(windows) {
            "file://localhost/D:/%E4%B8%AD%20abc"
        } else {
            "file:///tmp/%E4%B8%AD%20abc"
        };
        assert!(location(url).unwrap().ends_with("中 abc"));
        for bad in [
            "file://not-local.invalid/c:/tmp",
            "file:////remote/path",
            "file:///%5c%5cserver/share",
            "file:///a%00",
            "file:///x%FZ",
            "https://localhost/c:/",
        ] {
            assert_eq!(location(bad), None);
        }
    }
    #[test]
    fn navigate_and_select_commands_on_the_same_screen() {
        let mut model = fixture(100);
        model.process(b"\x1b]133;A\x07$ \x1b]133;B\x07echo test\x1b]133;C\x07\r\n\x1b]133;D;2\x07\x1b]133;A\x07$ ");
        assert!(navigate(&mut model, true));
        assert_eq!(model.selection_to_string().as_deref(), Some("echo test"));
        assert_eq!(status(&model), Some(2));
        assert!(navigate(&mut model, false));
        assert_eq!(model.grid().display_offset(), 0);
    }
    #[test]
    fn fragmented_markers_and_scroll_history() {
        let mut model = fixture(5);
        for bytes in b"\x1b]133;A\x07$ cmd\x1b]133;B\x07\r\n\x1b]133;C\x07a\r\nb\r\n\x1b]133;D;7\x1b\\\x1b]133;A\x07$ \r\nc\r\nd\r\ne".chunks(3) {
            model.process(bytes);
        }
        assert_eq!(status(&model), Some(7));
        assert!(navigate(&mut model, true));
        assert_eq!(model.grid().display_offset(), 1);
        assert!(navigate(&mut model, true));
        assert_eq!(model.grid().display_offset(), 4);
        assert!(navigate(&mut model, false));
        assert_eq!(model.grid().display_offset(), 1);
        model.process(b"\r\nf\r\ng");
        assert_eq!(model.marks.visible(model.base(), usize::MAX).len(), 1);
    }

    #[test]
    fn completed_without_a_prompt_and_alternate_screen_navigation() {
        let mut display = fixture(100);
        display.process(b"\x1b]133;D;42\x07\x1b]133;A\x07$ ");
        assert_eq!(status(&display), Some(42));
        display.process(b"\x1b]133;B\x07echo\x1b]133;C\x07");
        assert_eq!(status(&display), None);
        display.process(b"\r\n\x1b]133;D;3\x07\x1b]133;A\x07$ \x1b[?1049h");
        assert!(!navigate(&mut display, true));
        display.process(b"\x1b[?1049l");
        assert!(navigate(&mut display, true));
        assert_eq!(display.selection_to_string().as_deref(), Some("echo"));
        assert_eq!(status(&display), Some(3));
    }
}
