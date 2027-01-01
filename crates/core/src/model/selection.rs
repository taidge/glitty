//! Frozen terminal selections use absolute, zero-based buffer coordinates.
use crate::{Buffer, Point};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Simple,
    Semantic,
    Lines,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub point: Point,
    pub right: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: Point,
    /// Exclusive column on the final row.
    pub end: Point,
    pub kind: Kind,
}

use crate::buffer::{glyphs, row_at, wrapped};
use alacritty_terminal::{
    grid::Dimensions,
    index::Column,
    term::cell::{Cell, Flags},
};

const PAIRS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];

impl Buffer {
    /// Resolve half-cell anchors against this snapshot. This only reads the
    /// grid, so drag updates neither copy the grid nor move its viewport.
    pub fn select_range(&mut self, kind: Kind, anchor: Anchor, end: Anchor) -> Option<Range> {
        let width = self.grid.columns();
        let clamp = |mut a: Anchor| {
            a.point = if a.point.0 < self.base() {
                (self.base(), 0)
            } else if a.point.0 > self.bottom() {
                (self.bottom(), width - 1)
            } else {
                (a.point.0, a.point.1.min(width - 1))
            };
            a
        };
        let (a, b) = (clamp(anchor), clamp(end));
        let (a, b) = if (a.point, a.right) <= (b.point, b.right) {
            (a, b)
        } else {
            (b, a)
        };
        let (mut start, mut end) = (a.point, b.point);
        match kind {
            Kind::Simple | Kind::Block => {
                start.1 += usize::from(a.right);
                end.1 += usize::from(b.right);
                if kind == Kind::Block {
                    // Sides determine the two vertical edges independently
                    // of whether the drag went up, down, left or right.
                    if start.1 > end.1 {
                        std::mem::swap(&mut start.1, &mut end.1);
                    }
                    return (start.1 < end.1).then_some(Range { start, end, kind });
                }
                if start >= end {
                    return None;
                }
                if start.1 == width {
                    start = (start.0 + 1, 0);
                }
                if end.1 == 0 {
                    end = (end.0 - 1, width);
                }
                if start >= end {
                    return None;
                }
                // The final column before a wrapped wide glyph is only a
                // placeholder. Its glyph actually lives on the next row.
                if let Some(head) = self.wrapped_head(start) {
                    start = head;
                }
                if let Some(head) = self.wrapped_head((end.0, end.1 - 1)) {
                    end = (head.0, 2);
                }
            }
            Kind::Lines => {
                while start.0 > self.base() && self.row_wraps(start.0 - 1) {
                    start.0 -= 1;
                }
                while end.0 < self.bottom() && self.row_wraps(end.0) {
                    end.0 += 1;
                }
                start.1 = 0;
                end.1 = width;
            }
            Kind::Semantic => {
                start = self.wrapped_head(start).unwrap_or(start);
                end = self.wrapped_head(end).unwrap_or(end);
                if start == end
                    && let Some(pair) = self.bracket(start)
                {
                    end = start.max(pair);
                    start = start.min(pair);
                } else {
                    start = self.word_edge(start, false);
                    end = self.word_edge(end, true);
                }
                end.1 += 1;
            }
        }
        // Canonicalize the endpoints too, so an endpoint reported by the
        // picker always describes the entire glyph painted in that row.
        let range = Range { start, end, kind };
        start.1 = self.selection_columns(range, start.0)?.0;
        end.1 = self.selection_columns(range, end.0)?.1;
        Some(Range { start, end, kind })
    }

    pub fn select_all_range(&self) -> Range {
        Range {
            start: (self.base(), 0),
            end: (self.bottom(), self.grid.columns()),
            kind: Kind::Simple,
        }
    }

    fn valid_range(&self, r: Range) -> bool {
        r.start.0 >= self.base()
            && r.end.0 <= self.bottom()
            && r.start < r.end
            && r.start.1 < self.grid.columns()
            && r.end.1 > 0
            && r.end.1 <= self.grid.columns()
            && (r.kind != Kind::Block || r.start.1 < r.end.1)
    }

    /// Selection rectangles may intersect different halves of wide glyphs
    /// on different rows. Both painting and copying use these same edges.
    pub fn selection_columns(&self, range: Range, row: usize) -> Option<(usize, usize)> {
        if !self.valid_range(range) || !(range.start.0..=range.end.0).contains(&row) {
            return None;
        }
        let width = self.grid.columns();
        let line = row_at(&self.grid, self.base(), row);
        let mut left = if row == range.start.0 || range.kind == Kind::Block {
            range.start.1
        } else {
            0
        };
        let mut right = if row == range.end.0 || range.kind == Kind::Block {
            range.end.1
        } else {
            width
        };
        if left > 0 && line[Column(left)].flags.contains(Flags::WIDE_CHAR_SPACER) {
            left -= 1;
        }
        if right < width && line[Column(right - 1)].flags.contains(Flags::WIDE_CHAR) {
            right += 1;
        }
        if line[Column(right - 1)]
            .flags
            .contains(Flags::LEADING_WIDE_CHAR_SPACER)
        {
            right -= 1;
        }
        (left < right).then_some((left, right))
    }

    pub fn selection_text(&self, range: Range) -> String {
        let mut text = String::new();
        self.visit_selection(range, |_, c| {
            text.push(c);
            true
        });
        text
    }

    /// Share row boundaries, concealed glyphs and rectangle trimming with
    /// the rich clipboard, including the final newline of line selections.
    pub(super) fn visit_selection(
        &self,
        range: Range,
        mut emit: impl FnMut(Option<&Cell>, char) -> bool,
    ) {
        if !self.valid_range(range) {
            return;
        }
        for row in range.start.0..=range.end.0 {
            let line = row_at(&self.grid, self.base(), row);
            if let Some((left, mut right)) = self.selection_columns(range, row) {
                if range.kind == Kind::Block {
                    // Find the final nonblank glyph without buffering the row.
                    right = glyphs(line, left..right)
                        .rfind(|&(_, _, c, extra)| {
                            !c.is_whitespace() || extra.iter().any(|x| !x.is_whitespace())
                        })
                        .map_or(left, |(_, end, _, _)| end);
                }
                for (col, end, c, mut extra) in glyphs(line, left..right) {
                    let cell = Some(&line[Column(col)]);
                    if !emit(cell, c) {
                        return;
                    }
                    if range.kind == Kind::Block && end == right {
                        while extra.last().is_some_and(|c| c.is_whitespace()) {
                            extra = &extra[..extra.len() - 1];
                        }
                    }
                    for &mark in extra {
                        if !emit(cell, mark) {
                            return;
                        }
                    }
                }
            }
            if row < range.end.0
                && (range.kind == Kind::Block || !wrapped(line))
                && !emit(None, '\n')
            {
                return;
            }
        }
        if range.kind == Kind::Lines {
            emit(None, '\n');
        }
    }

    fn row_wraps(&self, row: usize) -> bool {
        wrapped(row_at(&self.grid, self.base(), row))
    }

    fn selection_cell(&self, (row, col): Point) -> &Cell {
        &row_at(&self.grid, self.base(), row)[Column(col)]
    }

    fn wrapped_head(&self, p: Point) -> Option<Point> {
        if p.0 < self.bottom()
            && self
                .selection_cell(p)
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
            && self.row_wraps(p.0)
            && self
                .selection_cell((p.0 + 1, 0))
                .flags
                .contains(Flags::WIDE_CHAR)
        {
            Some((p.0 + 1, 0))
        } else {
            None
        }
    }

    /// Bracket pairs may span hard lines. A semantic word can continue
    /// across a row boundary only when the previous row wraps.
    fn adjacent(&self, (row, col): Point, forward: bool, hard: bool) -> Option<Point> {
        let width = self.grid.columns();
        if forward {
            if col + 1 < width {
                Some((row, col + 1))
            } else if row < self.bottom() && (hard || self.row_wraps(row)) {
                Some((row + 1, 0))
            } else {
                None
            }
        } else if col > 0 {
            Some((row, col - 1))
        } else if row > self.base() && (hard || self.row_wraps(row - 1)) {
            Some((row - 1, width - 1))
        } else {
            None
        }
    }

    fn word_edge(&self, mut p: Point, forward: bool) -> Point {
        let mut edge = p;
        while let Some(next) = self.adjacent(p, forward, false) {
            p = next;
            let cell = self.selection_cell(p);
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            if cell.flags.contains(Flags::HIDDEN)
                || self.interaction.word_separators.contains(cell.c)
            {
                break;
            }
            edge = p;
        }
        edge
    }

    fn bracket(&self, mut p: Point) -> Option<Point> {
        let cell = self.selection_cell(p);
        if cell.flags.contains(Flags::HIDDEN) {
            return None;
        }
        let first = cell.c;
        let (open, close) = PAIRS.into_iter().find(|&(a, b)| a == first || b == first)?;
        let forward = first == open;
        let other = if forward { close } else { open };
        let mut depth = 0usize;
        while let Some(next) = self.adjacent(p, forward, true) {
            p = next;
            let cell = self.selection_cell(p);
            if cell.flags.contains(Flags::HIDDEN) {
                continue;
            }
            if cell.c == first {
                depth += 1;
            } else if cell.c == other {
                if depth == 0 {
                    return Some(p);
                }
                depth -= 1;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frozen(cols: u16, text: &str) -> Buffer {
        Buffer::from_ansi(2, cols, 100, text.as_bytes(), 40, 1)
    }
    fn left(row: usize, col: usize) -> Anchor {
        Anchor {
            point: (row, col),
            right: false,
        }
    }
    fn right(row: usize, col: usize) -> Anchor {
        Anchor {
            point: (row, col),
            right: true,
        }
    }

    fn both(b: &mut Buffer, kind: Kind, a: Anchor, z: Anchor, expected: &str) -> Range {
        let selection = b.select_range(kind, a, z).unwrap();
        assert_eq!(b.select_range(kind, z, a), Some(selection));
        assert_eq!(b.selection_text(selection), expected);
        selection
    }

    #[test]
    fn half_cells_and_hard_row_edges_are_direction_independent() {
        let mut b = frozen(5, "abcde\r\nfghij");
        assert_eq!(
            b.select_range(Kind::Simple, right(40, 1), right(40, 1)),
            None
        );
        assert_eq!(
            b.select_range(Kind::Simple, right(40, 1), left(40, 2)),
            None
        );
        both(&mut b, Kind::Simple, left(40, 1), right(40, 1), "b");
        both(&mut b, Kind::Simple, left(40, 0), left(40, 2), "ab");
        both(&mut b, Kind::Simple, right(40, 2), right(41, 1), "de\nfg");
        let r = both(&mut b, Kind::Simple, left(40, 3), left(41, 0), "de");
        assert_eq!(r.end, (40, 5));
        assert_eq!(b.selection_columns(r, 41), None);
        let r = both(&mut b, Kind::Simple, right(40, 4), left(41, 3), "fgh");
        assert_eq!(r.start, (41, 0));
        both(
            &mut b,
            Kind::Simple,
            left(0, 0),
            right(usize::MAX, usize::MAX),
            "abcde\nfghij",
        );
    }

    #[test]
    fn semantic_words_follow_wraps_and_preserve_shell_path_punctuation() {
        let mut b = frozen(10, "abcdefghiJKL\r\nM src/a-b.rs:2\r\nlast");
        let top = b.top();
        let r = both(
            &mut b,
            Kind::Semantic,
            left(41, 0),
            left(41, 0),
            "abcdefghiJKL",
        );
        assert_eq!((r.start, r.end), ((40, 0), (41, 2)));
        assert_eq!(b.selection_columns(r, 40), Some((0, 10)));
        assert_eq!(b.selection_columns(r, 41), Some((0, 2)));
        both(
            &mut b,
            Kind::Semantic,
            right(42, 4),
            left(42, 4),
            "src/a-b.rs:2",
        );
        both(
            &mut b,
            Kind::Semantic,
            left(41, 1),
            right(42, 3),
            "abcdefghiJKL\nM src/a-b.rs:2",
        );
        assert_eq!(b.top(), top);
        for d in crate::Interaction::default().word_separators.chars() {
            let mut b = frozen(32, &format!("before{d}word{d}after"));
            both(&mut b, Kind::Semantic, left(40, 0), right(40, 0), "before");
        }
    }

    #[test]
    fn matching_brackets_cross_hard_breaks_and_skip_concealed_pairs() {
        for (a, z) in PAIRS {
            let mut b = frozen(16, &format!("x{a}a{a}b{z}\r\nc{z}y"));
            let expected = format!("{a}a{a}b{z}\nc{z}");
            let r = both(&mut b, Kind::Semantic, left(40, 1), left(40, 1), &expected);
            assert_eq!(
                b.select_range(Kind::Semantic, right(41, 1), right(41, 1)),
                Some(r)
            );
            both(
                &mut b,
                Kind::Semantic,
                left(40, 3),
                left(40, 3),
                &format!("{a}b{z}"),
            );
        }
        let mut b = frozen(20, "(\x1b[8m)secret\x1b[28mX)");
        both(
            &mut b,
            Kind::Semantic,
            left(40, 0),
            left(40, 0),
            "(       X)",
        );
        let mut b = frozen(16, "left(unmatched");
        both(
            &mut b,
            Kind::Semantic,
            left(40, 4),
            left(40, 4),
            "left(unmatched",
        );
    }

    #[test]
    fn lines_have_one_extra_newline_and_select_all_includes_scrollback() {
        let mut b = frozen(4, "first\r\nabcdefghi\r\n\r\nend");
        b.frame(41);
        let r = both(
            &mut b,
            Kind::Lines,
            right(43, 2),
            right(43, 2),
            "abcdefghi\n",
        );
        assert_eq!((r.start, r.end), ((42, 0), (44, 4)));
        both(
            &mut b,
            Kind::Lines,
            left(41, 1),
            left(43, 0),
            "first\nabcdefghi\n",
        );
        both(&mut b, Kind::Lines, left(45, 0), right(45, 1), "\n");
        let all = b.select_all_range();
        assert_eq!(
            all,
            Range {
                start: (40, 0),
                end: (46, 4),
                kind: Kind::Simple
            }
        );
        assert_eq!(b.selection_text(all), "first\nabcdefghi\n\nend");
        assert_eq!(b.top(), 41);
    }

    #[test]
    fn blocks_trim_individual_rows_even_when_they_wrap_or_are_empty() {
        let mut b = frozen(5, "abcd 12  z\r\n\r\nABCDE");
        let r = both(
            &mut b,
            Kind::Block,
            right(40, 3),
            left(43, 1),
            "bcd\n2\n\nBCD",
        );
        assert_eq!(b.selection_columns(r, 42), Some((1, 4)));
        assert_eq!(b.selection_columns(r, 44), None);
        both(&mut b, Kind::Block, right(40, 0), left(41, 3), "bc\n2");
        both(&mut b, Kind::Block, right(40, 1), left(41, 1), "b\n2");
        assert_eq!(b.select_range(Kind::Block, right(40, 1), left(43, 2)), None);
        assert_eq!(b.select_range(Kind::Block, left(43, 1), left(40, 1)), None);
    }

    #[test]
    fn wide_glyphs_are_highlighted_and_copied_once_even_across_leading_spacers() {
        let mut b = frozen(5, "abcd界e\u{301}x\r\nz");
        let r = both(&mut b, Kind::Simple, left(41, 1), right(41, 1), "界");
        assert_eq!((r.start, r.end), ((41, 0), (41, 2)));
        assert_eq!(
            both(&mut b, Kind::Simple, left(40, 4), right(40, 4), "界"),
            r
        );
        let word = both(
            &mut b,
            Kind::Semantic,
            left(41, 1),
            left(41, 1),
            "abcd界e\u{301}x",
        );
        assert_eq!(b.selection_columns(word, 40), Some((0, 4)));
        assert_eq!(b.selection_columns(word, 41), Some((0, 4)));
        both(
            &mut b,
            Kind::Lines,
            left(40, 3),
            left(40, 3),
            "abcd界e\u{301}x\n",
        );
        let mut b = frozen(12, "a界b\r\n01界\r\nxyz");
        let block = both(&mut b, Kind::Block, left(40, 2), right(42, 2), "界\n界\nz");
        assert_eq!(b.selection_columns(block, 40), Some((1, 3)));
        assert_eq!(b.selection_columns(block, 41), Some((2, 4)));
        assert_eq!(b.selection_columns(block, 42), Some((2, 3)));
    }

    #[test]
    fn invalid_ranges_do_not_read_outside_the_frozen_grid() {
        let b = frozen(8, "visible");
        for (start, end) in [
            ((39, 0), (40, 1)),
            ((40, 1), (usize::MAX, 1)),
            ((40, 0), (40, 9)),
            ((41, 1), (40, 1)),
            ((40, 2), (40, 2)),
            ((40, 3), (41, 1)),
        ] {
            let r = Range {
                start,
                end,
                kind: Kind::Block,
            };
            assert_eq!(b.selection_columns(r, 40), None);
            assert!(b.selection_text(r).is_empty());
        }
    }
}
