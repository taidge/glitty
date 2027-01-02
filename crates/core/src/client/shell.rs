//! Glitty's prompt navigation over the shared OSC 7/133/633 model.
use super::Session;
use crate::{
    Directory, Display,
    marks::{CommandOutputError, Mark},
};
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

fn mark_output(display: &Display, mark: &Mark) -> Result<String, CommandOutputError> {
    let Some(executed_row) = mark.executed else {
        return Err(if mark.end.is_some() {
            CommandOutputError::EmptyOutput
        } else {
            CommandOutputError::NoMarkedCommand
        });
    };
    let Some(end_row) = mark.end else {
        return Err(CommandOutputError::CommandRunning);
    };
    crate::history::grid_output_text(
        display.grid(),
        display.base(),
        (executed_row, mark.executed_col),
        (end_row, mark.end_col),
    )
    .ok_or(CommandOutputError::EmptyOutput)
}

fn last_output(display: &Display) -> Result<String, CommandOutputError> {
    if display.mode().contains(TermMode::ALT_SCREEN) {
        return Err(CommandOutputError::AlternateScreen);
    }
    let mark = display
        .marks
        .latest_executed()
        .ok_or(CommandOutputError::NoMarkedCommand)?;
    mark_output(display, mark)
}

fn navigated_output(display: &Display) -> Result<String, CommandOutputError> {
    if display.mode().contains(TermMode::ALT_SCREEN) {
        return Err(CommandOutputError::AlternateScreen);
    }
    let origin = display.base() + display.history_size();
    let top = origin - display.grid().display_offset();
    let row = display
        .navigated
        .filter(|&row| row.min(origin) == top)
        .ok_or(CommandOutputError::NoNavigatedPrompt)?;
    let mark = display
        .marks
        .at_or_before(row)
        .filter(|m| m.row == row)
        .ok_or(CommandOutputError::NoNavigatedPrompt)?;
    mark_output(display, mark)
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
    /// Extract the output of the most recently executed OSC 133 / 633 command
    /// block without falling back to older commands when empty or still running.
    pub fn last_command_output(&self) -> Result<String, CommandOutputError> {
        last_output(&self.model())
    }
    /// Extract the output of the prompt block explicitly selected via
    /// [`Session::prompt`]. Manual scrolling never implicitly selects a block.
    pub fn navigated_command_output(&self) -> Result<String, CommandOutputError> {
        navigated_output(&self.model())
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

    #[test]
    fn command_output_separates_last_vs_navigated_and_never_leaks_older_blocks() {
        let mut display = fixture(100);
        assert_eq!(
            last_output(&display),
            Err(CommandOutputError::NoMarkedCommand)
        );
        assert_eq!(
            navigated_output(&display),
            Err(CommandOutputError::NoNavigatedPrompt)
        );

        // Command 1 produces sensitive output; Command 2 finishes with empty output.
        display.process(
            concat!(
                "\x1b]133;A\x07$ \x1b]133;B\x07cat token\x1b]133;C\x07\r\n",
                "secret-one\r\nsecret-two\r\n\x1b]133;D;0\x07",
                "\x1b]133;A\x07$ \x1b]133;B\x07echo latest\x1b]133;C\x07\r\n",
                "fresh-value\r\n\x1b]133;D;0\x07",
                "\x1b]133;A\x07$ "
            )
            .as_bytes(),
        );
        assert_eq!(last_output(&display).as_deref(), Ok("fresh-value"));
        assert_eq!(
            navigated_output(&display),
            Err(CommandOutputError::NoNavigatedPrompt)
        );

        // Manual scroll landing `top` directly on Command 1's prompt row (0)
        // must NOT count as prompt navigation and must NOT change last_output.
        display.move_view(100);
        assert_eq!(
            display.base() + display.history_size() - display.grid().display_offset(),
            0
        );
        assert_eq!(
            navigated_output(&display),
            Err(CommandOutputError::NoNavigatedPrompt)
        );
        assert_eq!(last_output(&display).as_deref(), Ok("fresh-value"));
        display.move_view(-100);

        // Explicit prompt navigation selects Command 2, then Command 1;
        // manual scrolling away invalidates navigated_output.
        assert!(navigate(&mut display, true));
        assert_eq!(navigated_output(&display).as_deref(), Ok("fresh-value"));
        assert!(navigate(&mut display, true));
        assert_eq!(
            navigated_output(&display).as_deref(),
            Ok("secret-one\nsecret-two")
        );
        assert_eq!(last_output(&display).as_deref(), Ok("fresh-value"));
        display.move_view(-1);
        assert_eq!(
            navigated_output(&display),
            Err(CommandOutputError::NoNavigatedPrompt)
        );
        display.move_view(-100);
        display.navigated = None;

        // Command 3 completes with NO output: last_output must report EmptyOutput
        // and never fall back to copying Command 2 or Command 1.
        display.process(b"true\x1b]133;C\x07\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ");
        assert_eq!(last_output(&display), Err(CommandOutputError::EmptyOutput));

        // Command 4 starts running (133;C without 133;D): last_output must report
        // CommandRunning rather than returning partial or previous output.
        display.process(b"\x1b]133;B\x07sleep 5\x1b]133;C\x07\r\npartial");
        assert_eq!(
            last_output(&display),
            Err(CommandOutputError::CommandRunning)
        );

        // Alternate screen rejects both queries cleanly.
        display.process(b"\x1b[?1049h");
        assert_eq!(
            last_output(&display),
            Err(CommandOutputError::AlternateScreen)
        );
        assert_eq!(
            navigated_output(&display),
            Err(CommandOutputError::AlternateScreen)
        );
    }
}
