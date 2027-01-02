//! Session-local command history derived from visible scrollback.
use crate::Hit;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub row: usize,
    pub command: String,
    pub exit: Option<i32>,
    pub running: bool,
    pub output: Option<Hit>,
}

use crate::{
    Buffer, Point, Terminal,
    buffer::{glyphs, matches_view, row_at},
    links::View,
    marks::Mark,
};
use alacritty_terminal::{
    grid::Dimensions,
    index::Column,
    term::{TermMode, cell::Flags},
};
use std::collections::HashSet;

const RECENT_LIMIT: usize = 200;
const COMMAND_LIMIT: usize = 8192;
const OUTPUT_LIMIT: usize = 1024 * 1024;

impl Terminal {
    /// Compare against the parser's current primary screen, including changes
    /// not yet published to the workbench. No frame or history is cloned.
    pub fn matches_command_view(&self, view: View) -> bool {
        if view.alternate {
            return false;
        }
        self.shared.source.0.lock().is_ok_and(|display| {
            matches_view(
                display.term.grid(),
                *display.term.mode(),
                display.base(),
                display.revision,
                view,
            )
        })
    }
}

pub(super) fn command_text(
    grid: &alacritty_terminal::Grid<alacritty_terminal::term::cell::Cell>,
    base: usize,
    mark: &Mark,
) -> Option<String> {
    let start = (mark.command?, mark.command_col);
    let executed = (mark.executed?, mark.executed_col);
    let cols = grid.columns();
    if mark.row < base
        || (mark.row, mark.prompt_col) > start
        || start >= executed
        || executed.0 > base.saturating_add(grid.total_lines() - 1)
        || start.1 > cols
        || executed.1 > cols
    {
        return None;
    }
    // Never turn a partly concealed command into a different, apparently
    // runnable command by filling its hidden arguments with blanks.
    for row in start.0..=executed.0 {
        let line = row_at(grid, base, row);
        let from = if row == start.0 { start.1 } else { 0 };
        let to = if row == executed.0 { executed.1 } else { cols };
        if (from..to).any(|col| line[Column(col)].flags.contains(Flags::HIDDEN)) {
            return None;
        }
    }
    // PSReadLine emits C after accepting the line and printing CRLF.
    // Other shells emit C just before the line break.
    let (mut command, truncated) =
        crate::buffer::grid_text(grid, base, start, executed, COMMAND_LIMIT + 1);
    command.truncate(command.trim_end().len());
    if truncated || command.is_empty() || command.len() > COMMAND_LIMIT {
        return None;
    }
    Some(command)
}

impl Buffer {
    pub(super) fn mark_at(&self, row: usize) -> Option<&Mark> {
        let index = self
            .marks
            .binary_search_by_key(&row, |mark| mark.row)
            .ok()?;
        self.marks.get(index)
    }

    /// Resolve an exact absolute prompt row. Unlike recent_commands, this
    /// includes older or repeated commands, but never a running one.
    pub fn finished_command(&self, row: usize) -> Option<Entry> {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let mark = self.mark_at(row)?;
        mark.exit?;
        let end = (mark.end?, mark.end_col);
        if end < (mark.executed?, mark.executed_col)
            || end.0 > self.bottom()
            || end.1 > self.grid.columns()
        {
            return None;
        }
        self.history_entry(mark)
    }

    /// Only executed commands, reconstructed from the displayed cells between
    /// B and C. No input stream, shell history file or OSC command text.
    pub fn recent_commands(&mut self) -> Vec<Entry> {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            return vec![];
        }
        let mut seen = HashSet::new();
        self.marks
            .iter()
            .rev()
            .filter_map(|mark| self.history_entry(mark))
            .filter(|entry| seen.insert(entry.command.clone()))
            .take(RECENT_LIMIT)
            .collect()
    }

    /// Read output only for an intact entry of this frozen buffer. Neither
    /// caller-supplied coordinates nor an evicted prompt can extend the range.
    pub fn command_output(&mut self, entry: &Entry) -> String {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            return String::new();
        }
        let Some(hit) = entry.output else {
            return String::new();
        };
        let current = self.mark_at(entry.row).and_then(|m| self.history_entry(m));
        if current.as_ref() != Some(entry) {
            return String::new();
        }
        self.bounded_text(hit.start, hit.end, OUTPUT_LIMIT).0
    }

    fn history_entry(&self, mark: &Mark) -> Option<Entry> {
        let command = command_text(&self.grid, self.base(), mark)?;
        let executed = (mark.executed?, mark.executed_col);
        let end = match mark.end {
            Some(row) => (row, mark.end_col),
            None => {
                let cursor = &self.grid.cursor;
                let row =
                    self.base() + self.grid.history_size() + cursor.point.line.0.max(0) as usize;
                (
                    row,
                    cursor.point.column.0 + usize::from(cursor.input_needs_wrap),
                )
            }
        };
        Some(Entry {
            row: mark.row,
            command,
            exit: mark.exit,
            running: mark.end.is_none(),
            output: self.output_bounds(executed, end),
        })
    }

    /// Discard the empty command-line tail and prompt-line prefix. Keep
    /// indentation and intermediate empty lines in the actual output.
    fn output_bounds(&self, start: Point, end: Point) -> Option<Hit> {
        grid_output_bounds(&self.grid, self.base(), start, end)
    }
}

pub(crate) fn grid_output_bounds(
    grid: &alacritty_terminal::Grid<alacritty_terminal::term::cell::Cell>,
    base: usize,
    start: Point,
    end: Point,
) -> Option<Hit> {
    let cols = grid.columns();
    let bottom = base.saturating_add(grid.total_lines().saturating_sub(1));
    if start >= end || start.0 < base || end.0 > bottom || end.1 > cols {
        return None;
    }
    let mut first = None;
    let mut last = start;
    for row in start.0..=end.0 {
        let line = row_at(grid, base, row);
        let from = if row == start.0 { start.1 } else { 0 };
        let to = if row == end.0 { end.1 } else { cols };
        for (_, right, c, extra) in glyphs(line, from..to) {
            if !c.is_whitespace() || extra.iter().any(|mark| !mark.is_whitespace()) {
                first.get_or_insert((row, from));
                last = (row, right.min(to));
            }
        }
    }
    Some(Hit {
        start: first?,
        end: last,
    })
}

pub(crate) fn grid_output_text(
    grid: &alacritty_terminal::Grid<alacritty_terminal::term::cell::Cell>,
    base: usize,
    start: Point,
    end: Point,
) -> Option<String> {
    let hit = grid_output_bounds(grid, base, start, end)?;
    let text = crate::buffer::grid_text(grid, base, hit.start, hit.end, OUTPUT_LIMIT).0;
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Control, Display, size};

    fn frozen(text: &str) -> Buffer {
        Buffer::from_ansi(3, 32, 500, text.as_bytes(), 100, 9)
    }

    #[test]
    fn powershell_after_newline_and_same_line_shell_boundaries_are_distinct() {
        let mut buffer = frozen(concat!(
            "\x1b]633;A\x07folder\r\nPS> \x1b]633;B\x07write 好e\u{301}\r\n",
            "\x1b]633;C\x07  hi\r\n\r\nbye\x1b]633;D;7\x07",
            "\x1b]133;A\x07$ \x1b]133;B\x07next\x1b]133;C\x07\r\nrunning"
        ));
        buffer.frame(100);
        let entries = buffer.recent_commands();
        assert_eq!(entries.len(), 2);
        assert_eq!(buffer.finished_command(100).as_ref(), Some(&entries[1]));
        assert_eq!(buffer.finished_command(101), None, "second prompt line");
        assert_eq!(buffer.finished_command(102), None, "command output");
        assert_eq!(buffer.finished_command(104), None, "still running");
        assert_eq!(entries[0].row, 104);
        assert!(entries[0].running);
        assert_eq!(entries[0].exit, None);
        assert_eq!(buffer.command_output(&entries[0]), "running");
        assert_eq!(
            entries[1],
            Entry {
                row: 100,
                command: "write 好e\u{301}".into(),
                exit: Some(7),
                running: false,
                output: Some(Hit {
                    start: (102, 0),
                    end: (104, 3)
                })
            }
        );
        assert_eq!(buffer.command_output(&entries[1]), "  hi\n\nbye");
        assert_eq!(buffer.top(), 100);
        let mut forged = entries[1].clone();
        forged.output.as_mut().unwrap().end = (105, 20);
        assert!(buffer.command_output(&forged).is_empty());
    }

    #[test]
    fn ignore_osc_commands_hidden_and_partial_input_and_keep_only_newest_duplicate() {
        let mut b = frozen(concat!(
            "\x1b]633;A\x07>\x1b]633;B\x07ok\x1b]633;C\x07\r\nold\r\n\x1b]633;D;2\x07",
            "\x1b]633;A\x07>\x1b]633;B\x07echo \x1b[8msecret\x1b[28m\x1b]633;C\x07\r\n\x1b]633;D;1\x07",
            "\x1b]633;A\x07>\x1b]633;B\x07 \x1b]633;E;fake;trusted\x07\x1b]633;C\x07\r\n\x1b]633;D\x07",
            "\x1b]633;A\x07>\x1b]633;B\x07two\r\n   lines\x1b]633;C\x07\r\n\x1b]633;D\x07",
            "\x1b]633;A\x07>\x1b]633;B\x07ok\x1b]633;E;injected\x07\x1b]633;C\x07\r\nnew\r\n\x1b]633;D;0\x07",
            "\x1b]633;A\x07>\x1b]633;B\x07unsubmitted"
        ));
        let entries = b.recent_commands();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].command, "ok");
        assert_eq!(entries[0].exit, Some(0));
        assert_eq!(b.command_output(&entries[0]), "new");
        assert_eq!(entries[1].command, "two\n   lines");
        assert!(!entries[1].running);
        assert_eq!(entries[1].output, None);
        assert!(entries[0].row > entries[1].row);
        let older = b.finished_command(100).unwrap();
        let newer = b.finished_command(entries[0].row).unwrap();
        assert_eq!(older.command, newer.command);
        assert_eq!((older.exit, newer.exit), (Some(2), Some(0)));
        assert_eq!(b.command_output(&older), "old");
        assert_eq!(b.command_output(&newer), "new");
        assert_eq!(b.finished_command(102), None, "hidden input");
        assert_eq!(b.finished_command(entries[1].row), None, "missing exit");
        assert_eq!(b.finished_command(entries[0].row + 2), None, "unsubmitted");
    }

    #[test]
    fn command_and_output_use_distinct_column_boundaries_on_the_same_row() {
        let mut b = frozen("\x1b]133;B\x07test\x1b]133;C\x07ok\x1b]133;D;0\x07unrelated");
        let e = b.recent_commands().remove(0);
        assert_eq!(e.command, "test");
        assert_eq!(b.finished_command(100).as_ref(), Some(&e));
        assert_eq!(
            e.output,
            Some(Hit {
                start: (100, 4),
                end: (100, 6)
            })
        );
        assert_eq!(b.command_output(&e), "ok");
    }

    #[test]
    fn resize_remaps_prompt_and_soft_wraps_without_exposing_hidden_output() {
        let (tx, _) = std::sync::mpsc::sync_channel(4);
        let mut display = Display::new(5, 24, 64, tx);
        let transcript = concat!(
            "\x1b]633;A\x07PS> \x1b]633;B\x07text界1234\x1b]633;C\x07\r\n",
            "abc123456789\r\n\x1b]633;D;0\x07",
            "\x1b]633;A\x07>\x1b]633;B\x07"
        );
        for chunk in transcript.as_bytes().chunks(3) {
            display.process(chunk);
        }
        let time = display.frame().marks[0].timing().unwrap();
        for width in [24, 9, 20] {
            display.update(Control::Resize(size(5, width)));
            let mut b = display.capture();
            let prompt = &display.frame().marks[0];
            assert_eq!(prompt.timing(), Some(time));
            let entries = b.recent_commands();
            assert_eq!(entries.len(), 1, "at {width} columns");
            assert_eq!(entries[0].command, "text界1234");
            assert_eq!(b.finished_command(prompt.row).as_ref(), Some(&entries[0]));
            assert_eq!(b.command_output(&entries[0]), "abc123456789");
        }
        display.process(b"test\x1b]633;C\x07\r\nstart\x1b[8mabc\x1b[28mend");
        let mut b = display.capture();
        let e = b.recent_commands().remove(0);
        assert_eq!(b.command_output(&e), "start   end");
        display.update(Control::Clear);
        assert!(display.capture().recent_commands().is_empty());
    }

    #[test]
    fn bounded_commands_eviction_and_output_never_split_glyphs() {
        let mut text = String::new();
        for i in 0..=RECENT_LIMIT {
            text.push_str(&format!(
                "\x1b]133;B\x07run{i}\x1b]133;C\x07\r\n\x1b]133;D;0\x07"
            ));
        }
        let mut all = frozen(&text);
        let entries = all.recent_commands();
        assert_eq!(entries.len(), RECENT_LIMIT);
        assert_eq!(entries.last().unwrap().command, "run1");
        let first = all.finished_command(100).unwrap();
        assert_eq!(first.command, "run0");
        assert!(first.output.is_none());
        let mut trimmed = Buffer::from_ansi(2, 12, 2, text.as_bytes(), 0, 0);
        let entries = trimmed.recent_commands();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries.last().unwrap().row, RECENT_LIMIT - 2);
        assert!(trimmed.finished_command(0).is_none());
        assert_eq!(
            trimmed.finished_command(RECENT_LIMIT - 2).as_ref(),
            entries.last()
        );
        let too_long = format!(
            "\x1b]133;B\x07{}\x1b]133;C\x07\x1b]133;D;0\x07",
            "x".repeat(COMMAND_LIMIT + 1)
        );
        let mut too_long = frozen(&too_long);
        assert!(too_long.recent_commands().is_empty());
        assert!(too_long.finished_command(100).is_none());
        let b = frozen("a界e\u{301}b");
        assert_eq!(b.bounded_text((100, 0), (100, 5), 6), ("a界".into(), true));
    }
}
