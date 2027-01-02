//! A frozen view of a terminal. Inspect the native grid directly, without
//! scrolling it or retaining a second copy of its text and cell mappings.
pub use crate::cwd::{PathFlavor, ReportedDirectory, ReportedLocation};
use crate::{
    Frame, Hit, Point,
    links::{self, Link, View},
    marks::Mark,
    snapshot,
};
use alacritty_terminal::{
    Grid,
    grid::{Dimensions, Row, Scroll},
    index::{Column, Line},
    term::{
        TermMode,
        cell::{Cell, Flags, LineLength},
        color::Colors,
    },
};
use std::{fmt, ops::Range};

/// The absolute row identity survives scrolling this snapshot independently
/// of both the running PTY and the live viewport.
pub struct Buffer {
    pub(super) grid: Grid<Cell>,
    pub(super) mode: TermMode,
    pub(super) colors: Colors,
    pub(super) palette: crate::theme::Palette,
    pub(super) html_font: Option<crate::html::HtmlFont>,
    pub(super) interaction: crate::Interaction,
    base: usize,
    revision: u64,
    pub(super) marks: Vec<Mark>,
    pub(super) directories: crate::directory_rows::Directories,
}

/// Index into one logical line. A UTF-8 scalar inside a combining cluster and
/// all of its bytes map to the same cell. Consecutive ASCII cells share a run.
pub struct Cells {
    first: usize,
    cols: usize,
    bytes: usize,
    offsets: Vec<(u32, u32)>,
}

// Reserve two flag bits even when the longest logical line wraps across
// every retained row and every screen row at the maximum PTY width.
const _: () = assert!((crate::Scrollback::MAX + 300) * 600 <= Cells::POSITION as usize);

impl Cells {
    const ASCII: u32 = 1 << 31;
    const WIDE: u32 = 1 << 30;
    const POSITION: u32 = !(Self::ASCII | Self::WIDE);

    fn push(&mut self, byte: usize, row: usize, left: usize, right: usize, glyph: &str) {
        let pos = (row - self.first) * self.cols + left;
        let flags = if right - left == 2 {
            Self::WIDE
        } else if glyph.len() == 1 {
            if let Some(&(start, previous)) = self.offsets.last()
                && previous & Self::ASCII != 0
                && (previous & Self::POSITION) as usize + (byte - start as usize) == pos
            {
                return;
            }
            Self::ASCII
        } else {
            0
        };
        self.offsets.push((byte as u32, flags | pos as u32));
    }

    /// Return the full cell containing a byte of the visitor's line.
    /// Match endpoints can be mapped with hit(start) and hit(end - 1).
    pub fn hit(&self, byte: usize) -> Hit {
        if byte >= self.bytes {
            return Hit::default();
        }
        let i = self
            .offsets
            .partition_point(|&(offset, _)| offset as usize <= byte);
        let (start, packed) = self.offsets[i - 1];
        let mut position = (packed & Self::POSITION) as usize;
        if packed & Self::ASCII != 0 {
            position += byte - start as usize;
        }
        let row = self.first + position / self.cols;
        let col = position % self.cols;
        Hit {
            start: (row, col),
            end: (row, col + 1 + usize::from(packed & Self::WIDE != 0)),
        }
    }
}

impl fmt::Debug for Buffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Buffer")
            .field("base", &self.base)
            .field("top", &self.top())
            .field("bottom", &self.bottom())
            .field("revision", &self.revision)
            .field("marks", &self.marks.len())
            .finish_non_exhaustive()
    }
}

impl Buffer {
    pub fn new(
        grid: Grid<Cell>,
        mode: TermMode,
        colors: Colors,
        base: usize,
        revision: u64,
        marks: Vec<Mark>,
    ) -> Self {
        Self {
            grid,
            mode,
            colors,
            palette: Default::default(),
            html_font: None,
            interaction: Default::default(),
            base,
            revision,
            marks,
            directories: Default::default(),
        }
    }

    pub fn base(&self) -> usize {
        self.base
    }

    /// Resolve against this snapshot, even after a live shell changes cwd.
    pub fn directory_at(&self, row: usize) -> Option<crate::Directory> {
        (self.base..=self.bottom())
            .contains(&row)
            .then(|| self.directories.at(row))
    }

    /// Most recently reported shell location, preserving remote SSH hosts
    /// and POSIX/Windows syntax independently of the local host OS.
    pub fn reported_directory(&self) -> &ReportedDirectory {
        self.directories.current_reported()
    }

    /// Resolve a platform-neutral reported location for an absolute row.
    pub fn reported_directory_at(&self, row: usize) -> Option<ReportedDirectory> {
        (self.base..=self.bottom())
            .contains(&row)
            .then(|| self.directories.reported_at(row))
    }

    fn latest(&self) -> usize {
        self.base.saturating_add(self.grid.history_size())
    }

    /// The final row, inclusive, even when it is currently scrolled offscreen.
    pub fn bottom(&self) -> usize {
        self.base.saturating_add(self.grid.total_lines() - 1)
    }

    pub fn top(&self) -> usize {
        self.latest().saturating_sub(self.grid.display_offset())
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Only an on-screen cell can initiate a link. The returned logical
    /// range may extend beyond either edge of this particular viewport.
    pub fn link_at(&mut self, view: View, point: Point) -> Option<Link> {
        link_line(&self.grid, self.mode, self.base, self.revision, view, point)?.resolve()
    }

    pub fn frame(&mut self, top: usize) -> Frame {
        let offset = self.latest() - top.clamp(self.base, self.latest());
        self.grid.scroll_display(Scroll::Delta(
            offset as i32 - self.grid.display_offset() as i32,
        ));
        let mut frame = snapshot(&self.grid, self.mode, &self.colors, self.interaction.cursor);
        frame.top = self.top();
        frame.base = self.base;
        frame.revision = self.revision;
        frame.alternate = self.mode.contains(TermMode::ALT_SCREEN);
        if !frame.alternate {
            frame.marks.clone_from(&self.marks);
        }
        frame
    }

    /// Both endpoints are absolute terminal coordinates, with the later one
    /// exclusive. Selecting either half of a wide cell includes the full glyph.
    pub fn text(&mut self, start: Point, end: Point) -> String {
        self.bounded_text(start, end, usize::MAX).0
    }

    /// A selection never changes display_offset. Stop before a partial glyph
    /// when extracting history previews from potentially very long output.
    pub(super) fn bounded_text(&self, start: Point, end: Point, limit: usize) -> (String, bool) {
        grid_text(&self.grid, self.base, start, end, limit)
    }

    /// Stream complete logical lines in buffer order, stopping when the
    /// visitor returns false. Only the longest logical line needs storage.
    pub fn for_each_line(&mut self, mut visit: impl FnMut(&str, &Cells) -> bool) {
        let cols = self.grid.columns();
        let bottom = self.bottom();
        let mut text = String::new();
        let mut points = Cells {
            first: self.base,
            cols,
            bytes: 0,
            offsets: Vec::new(),
        };
        for absolute in self.base..=bottom {
            let row = row_at(&self.grid, self.base, absolute);
            cells(row, 0..cols, |left, right, glyph| {
                points.push(text.len(), absolute, left, right, glyph);
                text.push_str(glyph);
            });
            if absolute < bottom && wrapped(row) {
                continue;
            }
            let line = text.trim_end_matches(' ');
            points.bytes = line.len();
            if !visit(line, &points) {
                break;
            }
            text.clear();
            points.offsets.clear();
            points.first = absolute.saturating_add(1);
        }
    }
}

/// Grid lines are relative to the live viewport, including negative history
/// indices. Subtract base before converting to avoid narrowing an absolute ID.
pub(super) fn row_at(grid: &Grid<Cell>, base: usize, absolute: usize) -> &Row<Cell> {
    &grid[Line((absolute - base) as i32 - grid.history_size() as i32)]
}

pub(super) fn wrapped(row: &Row<Cell>) -> bool {
    row[Column(row.len() - 1)].flags.contains(Flags::WRAPLINE)
}

pub(super) struct LogicalLine {
    text: String,
    points: Cells,
    byte: usize,
}

impl LogicalLine {
    pub(super) fn resolve(self) -> Option<Link> {
        let (range, target) = links::parse(&self.text, self.byte)?;
        let start = self.points.hit(range.start).start;
        let end = self.points.hit(range.end.checked_sub(1)?).end;
        Some(Link {
            hit: Hit { start, end },
            target,
        })
    }
}

pub(super) fn matches_view(
    grid: &Grid<Cell>,
    mode: TermMode,
    base: usize,
    revision: u64,
    view: View,
) -> bool {
    view.revision == revision
        && view.base == base
        && view.rows == grid.screen_lines()
        && view.cols == grid.columns()
        && view.alternate == mode.contains(TermMode::ALT_SCREEN)
        && base
            .checked_add(grid.history_size())
            .and_then(|n| n.checked_sub(grid.display_offset()))
            == Some(view.top)
}

/// Read one complete line around the pointer, without cloning the live
/// terminal or walking from the oldest line on each mouse movement.
pub(super) fn link_line(
    grid: &Grid<Cell>,
    mode: TermMode,
    base: usize,
    revision: u64,
    view: View,
    point: Point,
) -> Option<LogicalLine> {
    const MAX_CELLS: usize = 32 * 1024;
    const MAX_BYTES: usize = 128 * 1024;
    if !matches_view(grid, mode, base, revision, view)
        || point.0.checked_sub(view.top)? >= view.rows
        || point.1 >= view.cols
    {
        return None;
    }
    let latest = base.checked_add(grid.history_size())?;
    let bottom = latest.checked_add(view.rows - 1)?;
    let mut first = point.0;
    while first > base {
        let row = row_at(grid, base, first - 1);
        if !wrapped(row) {
            break;
        }
        first -= 1;
        if (point.0 - first + 1) * view.cols > MAX_CELLS {
            return None;
        }
    }
    let mut text = String::with_capacity(view.cols);
    let mut points = Cells {
        first,
        cols: view.cols,
        bytes: 0,
        offsets: Vec::new(),
    };
    let mut byte = None;
    for absolute in first..=bottom {
        if (absolute - first + 1) * view.cols > MAX_CELLS {
            return None;
        }
        let row = row_at(grid, base, absolute);
        cells(row, 0..view.cols, |left, right, glyph| {
            if absolute == point.0 && (left..right).contains(&point.1) {
                byte = Some(text.len());
            }
            points.push(text.len(), absolute, left, right, glyph);
            text.push_str(glyph);
        });
        if text.len() > MAX_BYTES {
            return None;
        }
        if !wrapped(row) {
            break;
        }
    }
    text.truncate(text.trim_end_matches(' ').len());
    points.bytes = text.len();
    Some(LogicalLine {
        text,
        points,
        byte: byte?,
    })
}

pub(super) fn grid_text(
    grid: &Grid<Cell>,
    base: usize,
    start: Point,
    end: Point,
    limit: usize,
) -> (String, bool) {
    let cols = grid.columns();
    let first = start.min(end).max((base, 0));
    let last = start
        .max(end)
        .min((base.saturating_add(grid.total_lines() - 1), cols));
    let mut result = String::new();
    if first >= last {
        return (result, false);
    }
    for absolute in first.0..=last.0 {
        let row = row_at(grid, base, absolute);
        let left = if absolute == first.0 {
            first.1.min(cols)
        } else {
            0
        };
        let right = if absolute == last.0 {
            last.1.min(cols)
        } else {
            cols
        };
        for (_, _, c, extra) in glyphs(row, left..right) {
            // A single cell can hold arbitrarily many combining marks.
            // Avoid building a temporary cluster larger than the budget.
            let before = result.len();
            for ch in std::iter::once(c).chain(extra.iter().copied()) {
                if ch.len_utf8() > limit - result.len() {
                    result.truncate(before);
                    return (result, true);
                }
                result.push(ch);
            }
        }
        if absolute < last.0 && !wrapped(row) {
            result.truncate(result.trim_end_matches(' ').len());
            if result.len() == limit {
                return (result, true);
            }
            result.push('\n');
        }
    }
    (result, false)
}

// Alacritty uses a spacer for the second column of a wide glyph, and
// another at a soft break where the glyph no longer fits. Neither is
// printed. Concealed cells contribute only their blank display width.
pub(super) fn glyphs(
    row: &Row<Cell>,
    columns: Range<usize>,
) -> impl DoubleEndedIterator<Item = (usize, usize, char, &[char])> {
    let first = columns.start.saturating_sub(1);
    let last = if columns.is_empty() {
        first
    } else {
        columns.end.min(row.line_length().0)
    };
    (first..last).filter_map(move |col| {
        let cell = &row[Column(col)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            return None;
        }
        let end = (col + 1 + usize::from(cell.flags.contains(Flags::WIDE_CHAR))).min(row.len());
        if end <= columns.start {
            return None;
        }
        if cell.flags.contains(Flags::HIDDEN) || cell.c.is_control() {
            let extra: &[char] = if end - col == 2 { &[' '] } else { &[] };
            Some((col, end, ' ', extra))
        } else {
            Some((col, end, cell.c, cell.zerowidth().unwrap_or_default()))
        }
    })
}

pub(super) fn cells(
    row: &Row<Cell>,
    columns: Range<usize>,
    mut emit: impl FnMut(usize, usize, &str),
) {
    let mut cluster = String::new();
    for (col, end, c, extra) in glyphs(row, columns) {
        if extra.is_empty() {
            emit(col, end, c.encode_utf8(&mut [0; 4]));
        } else {
            cluster.clear();
            cluster.push(c);
            cluster.extend(extra);
            emit(col, end, &cluster);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frozen(rows: u16, cols: u16, content: &str) -> Buffer {
        Buffer::from_ansi(rows, cols, 100, content.as_bytes(), 40, 7)
    }

    #[test]
    fn maximum_history_maps_wrapped_unicode_and_absolute_rows_without_narrowing() {
        let first = 2_000_000_000;
        let last = first + crate::Scrollback::MAX + 299;
        let mut cells = Cells {
            first,
            cols: 600,
            bytes: 4,
            offsets: Vec::new(),
        };
        cells.push(0, last, 597, 598, "a");
        cells.push(1, last, 598, 600, "界");
        assert_eq!(
            cells.hit(0),
            Hit {
                start: (last, 597),
                end: (last, 598)
            }
        );
        assert_eq!(
            cells.hit(3),
            Hit {
                start: (last, 598),
                end: (last, 600)
            }
        );

        // Exercise the real grid above 16-bit line numbers without allocating
        // a wide screen for all 100,000 rows.
        let count = crate::Scrollback::MAX;
        let mut data = b"old\r\n".to_vec();
        data.extend_from_slice(&b"r\r\n".repeat(count + 1));
        data.extend_from_slice(b"end");
        let mut history = Buffer::from_ansi(2, 4, usize::MAX, &data, first, 1);
        assert_eq!(history.base(), first + 1);
        assert_eq!(history.frame(first).scrollback, count);
        let bottom = history.bottom();
        assert_eq!(history.text((bottom, 0), (bottom, 3)), "end");
    }

    #[test]
    fn scrollback_is_read_once_and_snapshot_scroll_is_preserved() {
        let mut buffer = frozen(3, 8, "zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix");
        buffer.frame(42);
        let mark = Mark {
            row: 41,
            ..Default::default()
        };
        buffer.marks.push(mark.clone());
        assert_eq!((buffer.base(), buffer.top(), buffer.bottom()), (40, 42, 46));
        assert_eq!(buffer.revision(), 7);
        let oldest = buffer.frame(0);
        assert_eq!(
            (oldest.base, oldest.top, oldest.scrollback, oldest.revision),
            (40, 40, 4, 7)
        );
        assert_eq!(oldest.lines[0][0].text, "zero");
        assert_eq!(oldest.marks, [mark]);
        assert!(oldest.cursor.is_none());
        let newest = buffer.frame(usize::MAX);
        assert_eq!((newest.top, newest.scrollback), (44, 0));
        assert_eq!(newest.lines[2][0].text, "six");
        assert_eq!(buffer.frame(41).top, 41);
        let mut rows = Vec::new();
        buffer.for_each_line(|text, positions| {
            assert_eq!(positions.hit(0).start, (40 + rows.len(), 0));
            rows.push(text.to_owned());
            true
        });
        assert_eq!(rows, ["zero", "one", "two", "three", "four", "five", "six"]);
        assert_eq!(buffer.top(), 41);
        let mut count = 0;
        buffer.for_each_line(|_, _| {
            count += 1;
            count < 2
        });
        assert_eq!(count, 2);
        assert_eq!(buffer.top(), 41);
    }

    #[test]
    fn reverse_selection_and_partial_wide_cells_cross_the_live_boundary() {
        let mut buffer = frozen(2, 6, "A界e\u{301}xy012345Z\r\n  tail");
        assert_eq!(buffer.top(), 42);
        let selection = "界e\u{301}xy012345Z\n  ta";
        assert_eq!(buffer.text((40, 2), (43, 4)), selection);
        assert_eq!(buffer.text((43, 4), (40, 2)), selection);
        assert_eq!(buffer.text((40, 1), (40, 2)), "界");
        assert_eq!(buffer.text((40, 2), (40, 3)), "界");
        assert_eq!(buffer.text((40, 2), (40, 2)), "");
        assert_eq!(buffer.text((0, 0), (39, 3)), "");
        assert_eq!(buffer.text((50, 0), (55, 1)), "");
        assert_eq!(
            buffer.text((0, 0), (usize::MAX, usize::MAX)),
            "A界e\u{301}xy012345Z\n  tail"
        );
        assert_eq!(buffer.top(), 42);
    }

    #[test]
    fn exact_width_wide_glyph_wrap_and_combining_offsets() {
        let mut buffer = frozen(2, 4, "ab界e\u{301}X\r\nx");
        let mut lines = Vec::new();
        buffer.for_each_line(|s, points| {
            lines.push((
                s.to_owned(),
                (0..s.len())
                    .map(|byte| points.hit(byte))
                    .collect::<Vec<_>>(),
            ));
            true
        });
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].0, "ab界e\u{301}X");
        let points = &lines[0].1;
        assert_eq!(
            points[2],
            Hit {
                start: (40, 2),
                end: (40, 4)
            }
        );
        assert_eq!(points[2], points[4]);
        assert_eq!(
            points[5],
            Hit {
                start: (41, 0),
                end: (41, 1)
            }
        );
        assert_eq!(points[5], points[7]);
        assert_eq!(points[8].start, (41, 1));
        assert_eq!(lines[1].0, "x");
    }

    #[test]
    fn internal_gaps_blank_rows_and_hard_line_padding() {
        let mut buffer = frozen(2, 10, "a\x1b[5Gb  \r\n\r\nx ");
        assert_eq!(buffer.text((40, 0), (42, 10)), "a   b\n\nx");
        assert_eq!(buffer.text((40, 4), (40, 8)), "b");
        assert_eq!(buffer.text((40, 10), (41, 0)), "\n");
        let mut lines = Vec::new();
        buffer.for_each_line(|s, points| {
            assert_eq!(points.hit(s.len()), Hit::default());
            if s.starts_with('a') {
                assert_eq!(points.hit(4).start, (40, 4));
            }
            lines.push(s.to_owned());
            true
        });
        assert_eq!(lines, ["a   b", "", "x"]);
    }

    #[test]
    fn ascii_across_soft_wraps_uses_one_index_entry() {
        let mut buffer = frozen(2, 5, "abcdefghijklmnop");
        buffer.for_each_line(|line, cells| {
            assert_eq!(line, "abcdefghijklmnop");
            assert_eq!(cells.offsets.len(), 1);
            assert_eq!(cells.hit(14).end, (42, 5));
            assert_eq!(cells.hit(15).start, (43, 0));
            true
        });
        let mut wrapped = frozen(2, 5, "abcd日x");
        assert_eq!(wrapped.text((40, 3), (41, 3)), "d日x");
        wrapped.for_each_line(|text, points| {
            assert_eq!(text, "abcd日x");
            assert_eq!(
                points.hit(4),
                Hit {
                    start: (41, 0),
                    end: (41, 2)
                }
            );
            true
        });
        // The same glyphs on either side of an explicit hard break.
        let mut buffer = frozen(2, 5, "abcd\r\n日x");
        assert_eq!(buffer.text((40, 3), (41, 3)), "d\n日x");
    }

    #[test]
    fn alternate_screen_does_not_expose_the_primary_history() {
        let mut buffer = frozen(2, 10, "old\r\ntext\r\nhere\x1b[?1049h\x1b[Halt");
        let frame = buffer.frame(0);
        assert!(frame.alternate);
        assert_eq!((buffer.top(), buffer.bottom()), (0, 1));
        assert_eq!(buffer.text((0, 0), (0, 10)), "alt");
    }

    #[test]
    fn hidden_cells_mask_combining_and_wide_content_across_consumers() {
        let mut buffer = frozen(2, 32, "a\x1b[8m界e\u{301}hidden.rs\x1b[28mb");
        let view = View::from(&buffer.frame(40));
        let visible = format!("a{}b", " ".repeat(12));
        assert_eq!(buffer.text((40, 0), (40, 32)), visible);
        assert!(buffer.link_at(view, (40, 7)).is_none());
        buffer.for_each_line(|s, points| {
            assert_eq!(s, visible);
            assert_eq!(points.hit(s.len() - 1).start, (40, 13));
            false
        });
    }
}
