//! Convert immutable visible cells, never scrollback or a live grid lock.
use crate::{
    Frame, Geometry, GridCursorShape, Point, Run, Span,
    client::screen::Paint,
    colors::Source,
    theme::{Palette, Rgb},
};
use alacritty_terminal::{
    term::cell::Flags,
    vte::ansi::{CursorShape, Rgb as AnsiRgb},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Colors a host can change for selection, matches and diagnostic ranges.
/// The cursor is composited after this layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellPaint {
    pub foreground: Rgb,
    pub background: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
}

fn rgb([r, g, b]: Rgb) -> AnsiRgb {
    AnsiRgb { r, g, b }
}

fn hex(s: &str) -> Option<Rgb> {
    let value = s.strip_prefix('#')?;
    if value.len() != 6 {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(value, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

impl CellPaint {
    fn plain(palette: &Palette) -> Self {
        Self {
            foreground: palette.foreground,
            background: None,
            bold: false,
            italic: false,
            underline: false,
            strikeout: false,
        }
    }

    fn from_span(s: &Span, palette: &Palette) -> Self {
        let resolve = |source| match source {
            Source::Fixed(rgb) => rgb,
            Source::Slot(slot) => palette.ansi[usize::from(slot)],
        };
        let (fg, bg) = if let Some(ink) = s.ink {
            let fg = ink.fg.map(resolve).unwrap_or(palette.foreground);
            let bg = ink.bg.map(resolve);
            if ink.inverse {
                (bg.unwrap_or(palette.background), Some(fg))
            } else {
                (fg, bg)
            }
        } else {
            // Legacy or host-built frames may carry only literal colors.
            (
                hex(&s.color).unwrap_or(palette.foreground),
                hex(&s.background),
            )
        };
        let foreground = if s.ink.is_some_and(|ink| ink.is_dim()) {
            let base = bg.unwrap_or(palette.background);
            std::array::from_fn(|i| u8::midpoint(fg[i], base[i]))
        } else {
            fg
        };
        let style = s.rendition();
        Self {
            foreground,
            background: bg,
            bold: s.bold,
            italic: style.italic,
            underline: style.underline.is_some(),
            strikeout: style.strikeout,
        }
    }

    fn finish(self, cursor: CursorShape, palette: &Palette) -> Paint {
        let mut flags = Flags::empty();
        flags.set(Flags::BOLD, self.bold);
        flags.set(Flags::ITALIC, self.italic);
        flags.set(Flags::UNDERLINE, self.underline);
        flags.set(Flags::STRIKEOUT, self.strikeout);
        let block = cursor == CursorShape::Block;
        Paint {
            fg: rgb(if block {
                palette.cursor_accent
            } else {
                self.foreground
            }),
            bg: rgb(if block {
                palette.cursor
            } else {
                self.background.unwrap_or(palette.background)
            }),
            default_bg: !block && self.background.is_none(),
            flags,
            cursor,
            hint: false,
        }
    }
}

/// Project visible text with the default theme. The source is not modified.
pub fn project(frame: &Frame, geometry: Geometry) -> Vec<Run> {
    plain_runs(frame, geometry, Palette::default(), true)
}

pub(super) fn plain_runs(
    frame: &Frame,
    geometry: Geometry,
    palette: Palette,
    focused: bool,
) -> Vec<Run> {
    collect(frame, geometry, palette, focused, false, |_, _| {})
}

/// `decorate` receives absolute buffer coordinates (row, column), including
/// unpainted spaces. A wide character is decorated once at its leading cell.
pub fn project_with(
    frame: &Frame,
    geometry: Geometry,
    palette: Palette,
    focused: bool,
    decorate: impl FnMut(Point, &mut CellPaint),
) -> Vec<Run> {
    collect(frame, geometry, palette, focused, true, decorate)
}

fn collect(
    frame: &Frame,
    geometry: Geometry,
    palette: Palette,
    focused: bool,
    visit_blanks: bool,
    mut decorate: impl FnMut(Point, &mut CellPaint),
) -> Vec<Run> {
    let palette = frame.overrides.apply(palette);
    let shape = if focused {
        frame.cursor_style.shape
    } else {
        frame.cursor_style.inactive
    };
    let shape = match shape {
        GridCursorShape::Line => CursorShape::Beam,
        GridCursorShape::Underline => CursorShape::Underline,
        GridCursorShape::Block => CursorShape::Block,
        GridCursorShape::Outline => CursorShape::HollowBlock,
        GridCursorShape::Hidden => CursorShape::Hidden,
    };
    let (cols, height) = geometry.size();
    let width = frame.cols.min(usize::from(cols));
    let mut out: Vec<Run> = Vec::new();
    for (row, line) in frame.lines.iter().take(usize::from(height)).enumerate() {
        let mut adjacent_ascii = false;
        let mut emit = |col: usize, glyph: &str, cells: usize, mut style: CellPaint| {
            decorate((frame.top.saturating_add(row), col), &mut style);
            let cursor = if frame.cursor == Some((row, col)) {
                shape
            } else {
                CursorShape::Hidden
            };
            let paint = style.finish(cursor, &palette);
            let ascii = cells == 1 && glyph.len() == 1 && cursor == CursorShape::Hidden;
            if ascii && glyph == " " && paint.default_bg && paint.flags.is_empty() {
                return;
            }
            if ascii
                && adjacent_ascii
                && let Some(last) = out.last_mut()
                && last.paint == paint
                && (last.col + last.cells == col || paint.default_bg && paint.flags.is_empty())
            {
                last.text
                    .extend(std::iter::repeat_n(' ', col - last.col - last.cells));
                last.text.push_str(glyph);
                last.cells = col + 1 - last.col;
                return;
            }
            out.push(Run {
                row,
                col,
                cells,
                text: glyph.into(),
                geometry,
                paint,
            });
            adjacent_ascii = ascii;
        };
        let blank = CellPaint::plain(&palette);
        // Normal snapshots omit large runs of default cells. Only synthesize
        // those cells for a custom painter or the actual cursor position.
        let gap = |start: usize, end: usize| {
            if visit_blanks {
                start..end
            } else if let Some((r, c)) = frame.cursor
                && r == row
                && (start..end).contains(&c)
            {
                c..c + 1
            } else {
                end..end
            }
        };
        let mut column = 0;
        for span in line {
            if column >= width {
                break;
            }
            for c in gap(column, span.col.min(width)) {
                emit(c, " ", 1, blank);
            }
            column = column.max(span.col);
            let style = CellPaint::from_span(span, &palette);
            for glyph in span.text.graphemes(true) {
                if column >= width {
                    break;
                }
                let cells = glyph.width().clamp(1, 2);
                if column + cells <= width {
                    emit(column, glyph, cells, style);
                }
                column += cells;
            }
        }
        for c in gap(column, width) {
            emit(c, " ", 1, blank);
        }
    }
    out
}
