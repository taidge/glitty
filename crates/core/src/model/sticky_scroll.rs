//! A projection of retained prompt and command cells for one exact viewport.
use crate::{
    BufferSource, Span,
    buffer::{glyphs, matches_view, row_at},
    frame, history,
    links::View,
};
use alacritty_terminal::{
    Grid,
    grid::{Dimensions, Row},
    index::Column,
    term::cell::Cell,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StickyScroll {
    pub view: View,
    /// Only visible rows, after clipping and the outgoing command's shift.
    pub lines: Vec<Vec<Span>>,
    pub truncated: bool,
    /// Inclusive absolute bounds of the original prompt and command.
    pub reveal: (usize, usize),
}

impl BufferSource {
    pub fn sticky_scroll(
        &self,
        view: View,
        max_lines: usize,
        ignored: &[String],
    ) -> Option<StickyScroll> {
        if view.alternate || max_lines == 0 || view.top <= view.base {
            return None;
        }
        let display = self.0.lock().ok()?;
        let grid = display.term.grid();
        if !matches_view(
            grid,
            *display.term.mode(),
            display.base(),
            display.revision,
            view,
        ) {
            return None;
        }
        let cap = max_lines.min(view.rows * 2 / 5);
        if cap == 0 {
            return None;
        }
        // The last prompt at or before the viewport owns this position.
        // Never fall back to an earlier command for an idle or lost prompt.
        let mark = display.marks.at_or_before(view.top)?;
        let command = mark.command?;
        let executed = mark.executed?;
        let bottom = view.base + grid.total_lines() - 1;
        if mark.row < view.base
            || mark.row >= view.top
            || executed > bottom
            || mark
                .end
                .is_some_and(|end| end < executed || end > bottom || end <= view.top)
        {
            return None;
        }
        let live = view.base + grid.history_size();
        if mark.end.is_none() && view.top == live && pager(grid) {
            return None;
        }

        // Read visible B..C cells, including soft wraps, never an OSC
        // command payload. Reject hidden, empty or incomplete commands.
        let text = history::command_text(grid, view.base, mark)?;
        if !ignored.is_empty() {
            let name = text.trim().to_lowercase();
            if ignored.iter().any(|other| other.to_lowercase() == name) {
                return None;
            }
        }
        let mut first = mark.row;
        while first < command && text_end(row_at(grid, view.base, first), view.cols) == 0 {
            first += 1;
        }
        if view.top <= first {
            return None;
        }
        // PSReadLine announces C after the CRLF, other shells immediately
        // before it. Keep the entire original interval for reveal, even
        // when only its last sticky row is still visible.
        let last = executed.checked_sub(usize::from(mark.executed_col == 0))?;
        let total = last.checked_sub(first)? + 1;
        let count = total.min(cap);
        let truncated = count < total;
        let visible = if let Some(end) = mark.end {
            let cursor = live + grid.cursor.point.line.0.max(0) as usize;
            count.min(end.min(cursor).saturating_sub(view.top))
        } else {
            count
        };
        if visible == 0 {
            return None;
        }

        let mut lines = Vec::with_capacity(visible);
        let stop = first + count;
        for row in stop - visible..stop {
            let cells = row_at(grid, view.base, row);
            // Output can start on the same line as the C marker.
            let width = if row == executed {
                mark.executed_col
            } else {
                view.cols
            };
            let ellipsis = truncated && row + 1 == stop;
            let right = if ellipsis {
                text_end(cells, width.saturating_sub(2))
            } else {
                width
            };
            let mut spans = frame::line(&cells[..Column(right)], display.term.colors());
            if ellipsis {
                spans.push(Span {
                    col: right,
                    text: " …".to_owned(),
                    color: String::new(),
                    background: String::new(),
                    ink: None,
                    bold: false,
                });
            }
            lines.push(spans);
        }
        Some(StickyScroll {
            view,
            lines,
            truncated,
            reveal: (first, last),
        })
    }
}

/// End column of the final visible glyph that fits, never half a wide cell.
fn text_end(row: &Row<Cell>, width: usize) -> usize {
    glyphs(row, 0..width)
        .rev()
        .find(|(_, end, c, extra)| *end <= width && (*c != ' ' || extra.iter().any(|c| *c != ' ')))
        .map_or(0, |(_, end, _, _)| end)
}

fn pager(grid: &Grid<Cell>) -> bool {
    let cursor = &grid.cursor;
    if cursor.point.line.0 != grid.screen_lines() as i32 - 1 {
        return false;
    }
    let column = cursor.point.column.0 + usize::from(cursor.input_needs_wrap);
    let marker = match column {
        1 => ":",
        5 => "(END)",
        _ => return false,
    };
    glyphs(&grid[cursor.point.line], 0..column)
        .map(|(_, _, c, _)| c)
        .eq(marker.chars())
}

#[cfg(test)]
#[path = "sticky_scroll_tests.rs"]
mod tests;
