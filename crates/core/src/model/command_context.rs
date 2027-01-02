//! Bounded command and screen output extraction from shell integration marks.
use crate::{
    Buffer, Terminal,
    buffer::{grid_text, matches_view, row_at, wrapped},
    history::command_text,
    links::View,
    marks::Mark,
};
use alacritty_terminal::{
    Grid,
    grid::Dimensions,
    index::Column,
    term::{
        TermMode,
        cell::{Cell, Flags},
    },
};

impl Terminal {
    /// Resolve the absolute prompt row only if the supplied primary view
    /// still describes the live grid. Return owned data to release the lock.
    pub fn command_context(&self, view: View, row: usize) -> Option<CommandContext> {
        let display = self.shared.source.0.lock().ok()?;
        let grid = display.term.grid();
        if view.alternate
            || !matches_view(
                grid,
                *display.term.mode(),
                display.base(),
                display.revision,
                view,
            )
        {
            return None;
        }
        let mark = display
            .marks
            .at_or_before(row)
            .filter(|mark| mark.row == row)?;
        CommandContext::read(grid, display.base(), mark)
    }
}

impl Buffer {
    /// Read a completed command by absolute prompt row in this frozen buffer.
    pub fn command_context(&self, row: usize) -> Option<CommandContext> {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            return None;
        }
        CommandContext::read(&self.grid, self.base(), self.mark_at(row)?)
    }
}

const LINES: usize = 30;
const LINE_BYTES: usize = 8192;
const TAIL_BYTES: usize = 64 * 1024;

/// Single-line command and the last 30 logical lines of its output (64 KiB
/// total). Hidden lines are blank. An oversized line ends extraction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContext {
    pub command: String,
    pub success: bool,
    /// Newest first, including the final empty row if D follows a newline.
    pub tail: Vec<String>,
}

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

impl CommandContext {
    pub(crate) fn read(grid: &Grid<Cell>, base: usize, mark: &Mark) -> Option<Self> {
        let success = mark.exit? == 0;
        let start = (mark.executed?, mark.executed_col);
        let end = (mark.end?, mark.end_col);
        let cols = grid.columns();
        if cols == 0 || end <= start || end.0.checked_sub(base)? >= grid.total_lines()
            || end.1 > cols
            // A single command can include the prompt and a final CRLF.
            // Reserve one column per soft wrap for a wide-glyph spacer.
            || start.0.checked_sub(mark.command?)? > 2 + LINE_BYTES / cols.saturating_sub(1).max(1)
        {
            return None;
        }
        let command = command_text(grid, base, mark)?;
        if command.chars().any(unsafe_char) {
            return None;
        }

        // Join soft wraps before applying line offsets. Never inspect a
        // prompt after D or the command itself before C, even on one row.
        let mut tail = Vec::new();
        let mut last = end.0;
        let mut budget = TAIL_BYTES;
        while tail.len() < LINES {
            let mut first = last;
            while first > start.0 && wrapped(row_at(grid, base, first - 1)) {
                first -= 1;
                if last - first > LINE_BYTES / cols {
                    // No whole bounded match can be made on this line.
                    return Some(Self {
                        command,
                        success,
                        tail,
                    });
                }
            }
            let left = if first == start.0 { start.1 } else { 0 };
            let right = if last == end.0 { end.1 } else { cols };
            let hidden = (first..=last).any(|row| {
                let cells = row_at(grid, base, row);
                let from = if row == first { left } else { 0 };
                let to = if row == last { right } else { cols };
                (from..to).any(|col| cells[Column(col)].flags.contains(Flags::HIDDEN))
            });
            let (mut line, truncated) = grid_text(
                grid,
                base,
                (first, left),
                (last, right),
                budget.min(LINE_BYTES),
            );
            if truncated {
                break;
            }
            budget -= line.len();
            if hidden || line.chars().any(unsafe_char) {
                // Keep the line's place in the matching window. A hidden
                // suffix must not turn a branch or URL into a shorter one.
                line.clear();
            }
            line.truncate(line.trim_end().len());
            tail.push(line);
            if first == start.0 || budget == 0 {
                break;
            }
            last = first - 1;
        }
        Some(Self {
            command,
            success,
            tail,
        })
    }
}

#[cfg(test)]
#[path = "command_context_tests.rs"]
mod tests;
