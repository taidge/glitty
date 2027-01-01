//! Measure the current Alacritty viewport for Terminal: Toggle Size to Content Width.
use super::*;
use crate::buffer::{glyphs, row_at, wrapped};
use alacritty_terminal::{
    grid::{Dimensions, Row},
    index::Column,
    term::cell::{Cell, Flags},
};

const MAX_CANVAS_WIDTH: f64 = 4096.;

impl Terminal {
    /// A new fixed column count only if the logical content is wider than
    /// the current PTY, within the render and PTY limits.
    pub fn content_columns(&self, cell_width: f64) -> Option<u16> {
        self.shared
            .source
            .0
            .lock()
            .ok()?
            .content_columns(cell_width)
    }
}

impl Display {
    fn content_columns(&self, cell_width: f64) -> Option<u16> {
        if !cell_width.is_finite() || cell_width <= 0. {
            return None;
        }
        let limit = ((MAX_CANVAS_WIDTH / cell_width).floor() as usize)
            .min(usize::from(size(1, u16::MAX).cols));
        let grid = self.term.grid();
        let cols = grid.columns();
        if cols >= limit || cols == 0 {
            return None;
        }

        // Scan from the live bottom to the viewport top. Continue into
        // older history only for the logical line crossing that boundary.
        // Row numbers here are relative to the oldest retained grid row.
        let first = grid.history_size().saturating_sub(grid.display_offset());
        let row = |i| row_at(grid, 0, i);
        let mut next = grid.total_lines();
        let mut longest = cols;
        while next > first {
            next -= 1;
            if next == 0 || !wrapped(row(next - 1)) {
                continue; // An unwrapped row already fits.
            }
            let mut width = occupied(row(next));
            while next > 0 && wrapped(row(next - 1)) {
                next -= 1;
                let prev = row(next);
                if width == 0 {
                    width = occupied(prev);
                } else {
                    // Alacritty may wrap a wide glyph early, leaving a
                    // synthetic spacer in the preceding row's last column.
                    let spacer = prev[Column(cols - 1)]
                        .flags
                        .contains(Flags::LEADING_WIDE_CHAR_SPACER);
                    width = width.saturating_add(cols - usize::from(spacer));
                }
                if width >= limit {
                    return Some(limit as u16);
                }
            }
            longest = longest.max(width);
        }
        (longest > cols).then_some(longest as u16)
    }
}

fn occupied(row: &Row<Cell>) -> usize {
    glyphs(row, 0..row.len())
        .rfind(|&(_, _, c, extra)| c != ' ' || extra.iter().any(|&ch| ch != ' '))
        .map_or(0, |(_, end, _, _)| end)
}

#[cfg(test)]
#[path = "fixed_dims_tests.rs"]
mod tests;
