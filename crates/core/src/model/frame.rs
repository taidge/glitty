//! Project just the visible Alacritty grid into the native terminal's text runs.
use crate::GridCursorShape as CursorShape;
use crate::{CursorStyle, Frame, Span, indexed_rgb};
use alacritty_terminal::{
    Grid,
    grid::Dimensions,
    index::{Column, Line},
    term::{
        TermMode,
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::ansi::{Color, NamedColor, Rgb},
};

// Leave normal default colors unset so the workbench stylesheet owns them.
// Inverse video needs an actual color for each half of the swap.
pub(super) const FOREGROUND: Rgb = Rgb {
    r: 213,
    g: 217,
    b: 227,
};
pub(super) const BACKGROUND: Rgb = Rgb {
    r: 21,
    g: 23,
    b: 28,
};

fn indexed(n: u8, colors: &Colors) -> Rgb {
    colors[usize::from(n)].unwrap_or_else(|| {
        let (r, g, b) = indexed_rgb(n);
        Rgb { r, g, b }
    })
}

fn dim(rgb: Rgb) -> Rgb {
    let scale = |v: u8| (u16::from(v) * 2 / 3) as u8;
    Rgb {
        r: scale(rgb.r),
        g: scale(rgb.g),
        b: scale(rgb.b),
    }
}

pub(super) fn resolve(color: Color, colors: &Colors) -> Option<Rgb> {
    match color {
        Color::Spec(rgb) => Some(rgb),
        Color::Indexed(index) => Some(indexed(index, colors)),
        Color::Named(name) => colors[name].or_else(|| match name {
            NamedColor::Foreground | NamedColor::Background => None,
            NamedColor::BrightForeground => colors[NamedColor::Foreground].or(Some(FOREGROUND)),
            NamedColor::DimForeground => {
                Some(dim(colors[NamedColor::Foreground].unwrap_or(FOREGROUND)))
            }
            NamedColor::Cursor => Some(FOREGROUND),
            _ if (name as usize) < 16 => Some(indexed(name as u8, colors)),
            _ => Some(dim(indexed(name.to_bright() as u8, colors))),
        }),
    }
}

fn hex(color: Option<Rgb>) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    match color {
        Some(Rgb { r, g, b }) => {
            let bytes = [
                b'#',
                HEX[usize::from(r >> 4)],
                HEX[usize::from(r & 15)],
                HEX[usize::from(g >> 4)],
                HEX[usize::from(g & 15)],
                HEX[usize::from(b >> 4)],
                HEX[usize::from(b & 15)],
            ];
            String::from_utf8(bytes.to_vec()).unwrap()
        }
        None => String::new(),
    }
}

pub(crate) fn parse_hex(s: &str) -> Option<crate::theme::Rgb> {
    let value = s.strip_prefix('#')?;
    if value.len() != 6 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(value, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

impl Span {
    /// Parse literal `#RRGGBB` foreground and background fields into RGB bytes
    /// (including values rewritten by [`crate::colors::Settings::paint_with`]).
    pub fn literal_colors(&self) -> (Option<crate::theme::Rgb>, Option<crate::theme::Rgb>) {
        (parse_hex(&self.color), parse_hex(&self.background))
    }

    /// Resolve foreground and optional background RGB bytes directly from
    /// captured cell [`crate::colors::Ink`] against `palette` without hex parsing,
    /// falling back to literal `#RRGGBB` strings on synthetic host spans.
    pub fn resolved_colors(
        &self,
        palette: &crate::theme::Palette,
    ) -> (crate::theme::Rgb, Option<crate::theme::Rgb>) {
        use crate::colors::Source;
        let resolve = |source| match source {
            Source::Fixed(rgb) => rgb,
            Source::Slot(slot) => palette.ansi[usize::from(slot)],
        };
        let (fg, bg) = if let Some(ink) = self.ink {
            let fg = ink.fg.map(resolve).unwrap_or(palette.foreground);
            let bg = ink.bg.map(resolve);
            if ink.inverse {
                (bg.unwrap_or(palette.background), Some(fg))
            } else {
                (fg, bg)
            }
        } else {
            let (fg, bg) = self.literal_colors();
            (fg.unwrap_or(palette.foreground), bg)
        };
        let foreground = if self.ink.is_some_and(|ink| ink.is_dim()) {
            let base = bg.unwrap_or(palette.background);
            std::array::from_fn(|i| u8::midpoint(fg[i], base[i]))
        } else {
            fg
        };
        (foreground, bg)
    }
}

pub(super) fn cell_colors(cell: &Cell, colors: &Colors) -> (Option<Rgb>, Option<Rgb>) {
    raw_colors(cell, resolve(cell.fg, colors), resolve(cell.bg, colors))
}

fn raw_colors(cell: &Cell, mut fg: Option<Rgb>, bg: Option<Rgb>) -> (Option<Rgb>, Option<Rgb>) {
    if cell.flags.contains(Flags::DIM) {
        fg = Some(dim(fg.unwrap_or(FOREGROUND)));
    }
    if cell.flags.contains(Flags::INVERSE) {
        (
            Some(bg.unwrap_or(BACKGROUND)),
            Some(fg.unwrap_or(FOREGROUND)),
        )
    } else {
        (fg, bg)
    }
}

fn underline_style(flags: Flags) -> Option<crate::colors::UnderlineStyle> {
    use crate::colors::UnderlineStyle::*;
    if !flags.intersects(Flags::ALL_UNDERLINES) {
        return None;
    }
    Some(if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Double
    } else if flags.contains(Flags::UNDERCURL) {
        Curly
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Dashed
    } else {
        Single
    })
}

pub(super) fn line(cells: &[Cell], colors: &Colors) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut previous = None;
    let mut next_col = 0;
    for (col, cell) in cells.iter().enumerate() {
        let flags = cell.flags;
        if flags.contains(Flags::WIDE_CHAR_SPACER) {
            // After a fallback font drew a wide glyph, start the next
            // run at its grid coordinate instead of trusting its advance.
            previous = None;
            continue;
        }
        let hidden = flags.contains(Flags::HIDDEN);
        let gap = flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) || cell.c.is_control();
        let glyph = if hidden || gap { ' ' } else { cell.c };
        let marks = if hidden || gap {
            &[][..]
        } else {
            cell.zerowidth().unwrap_or_default()
        };
        let base = resolve(cell.fg, colors);
        let ground = resolve(cell.bg, colors);
        let (fg, bg) = raw_colors(cell, base, ground);
        let visible = !hidden && !gap;
        let underline = visible.then(|| underline_style(flags)).flatten();
        let strikeout = visible && flags.contains(Flags::STRIKEOUT);
        let ruled = underline.is_some() || strikeout;
        if glyph == ' ' && marks.is_empty() && !hidden && bg.is_none() && !ruled {
            // Defer blank columns. Preserve interior spaces of a run, but
            // don't allocate spans for empty padding or erased rows.
            continue;
        }
        let bold = flags.contains(Flags::BOLD);
        // Preserve slot identity even when a true-color cell, OSC override
        // and theme slot happen to be identical on the day of capture.
        let slot = |color: Color| match color {
            Color::Named(n) if (n as usize) < 16 => Some(n as u8),
            Color::Indexed(i) if i < 16 => Some(i),
            _ => None,
        };
        let source = |id: Option<u8>, rgb: Option<Rgb>| {
            use crate::colors::Source;
            match id {
                Some(i) if colors[i as usize].is_none() => Some(Source::Slot(i)),
                _ => rgb.map(|c| Source::Fixed([c.r, c.g, c.b])),
            }
        };
        let index = slot(cell.fg);
        let bright = index
            .filter(|n| bold && *n < 8)
            .and_then(|n| source(Some(n + 8), colors[n as usize + 8]));
        let raw_line = underline.and_then(|_| cell.underline_color());
        let resolved_line = raw_line.and_then(|c| resolve(c, colors));
        let ink = crate::colors::Ink {
            rendition: crate::colors::Rendition {
                italic: visible && flags.contains(Flags::ITALIC),
                strikeout,
                underline,
                underline_color: resolved_line.map(|rgb| [rgb.r, rgb.g, rgb.b]),
            },
            underline_source: source(raw_line.and_then(slot), resolved_line),
            fg: source(index, base),
            bg: source(slot(cell.bg), ground),
            bright,
            inverse: flags.contains(Flags::INVERSE),
            dim: flags.contains(Flags::DIM),
            exact: crate::contrast::skip(glyph),
        };
        let style = (ink, bold);
        // Never extend a line or a background through an unpainted gap.
        if previous != Some(style) || ((bg.is_some() || ruled) && col != next_col) {
            spans.push(Span {
                col,
                text: String::new(),
                color: hex(fg),
                background: hex(bg),
                bold,
                ink: Some(ink),
            });
            previous = Some(style);
            next_col = col;
        }
        let text = &mut spans.last_mut().unwrap().text;
        text.extend(std::iter::repeat_n(' ', col - next_col));
        text.push(glyph);
        if hidden && flags.contains(Flags::WIDE_CHAR) {
            text.push(' ');
        }
        text.extend(marks.iter().copied());
        next_col = col + 1;
    }
    spans
}

pub(crate) fn snapshot(
    grid: &Grid<Cell>,
    mode: TermMode,
    colors: &Colors,
    cursor_style: CursorStyle,
) -> Frame {
    let rows = grid.screen_lines();
    let cols = grid.columns();
    let scrollback = grid.display_offset();
    let mut lines = Vec::with_capacity(rows);
    let mut wrapped = Vec::with_capacity(rows);
    for n in 0..rows {
        // Alacritty addresses saved lines with negative indices.
        let row = &grid[Line(n as i32 - scrollback as i32)];
        let cells = &row[..];
        wrapped.push(
            cells
                .last()
                .is_some_and(|c| c.flags.contains(Flags::WRAPLINE)),
        );
        lines.push(line(cells, colors));
    }
    let point = grid.cursor.point;
    let mut cursor_cells = 1;
    let cursor = if scrollback == 0
        && mode.contains(TermMode::SHOW_CURSOR)
        && cursor_style.shape != CursorShape::Hidden
        && (point.line.0 as usize) < rows
        && cols > 0
    {
        let mut col = point.column.0.min(cols - 1);
        let line = &grid[point.line];
        if col > 0
            && line[Column(col)].flags.contains(Flags::WIDE_CHAR_SPACER)
            && line[Column(col - 1)].flags.contains(Flags::WIDE_CHAR)
        {
            col -= 1;
        }
        if col + 1 < cols && line[Column(col)].flags.contains(Flags::WIDE_CHAR) {
            cursor_cells = 2;
        }
        Some((point.line.0 as usize, col))
    } else {
        None
    };
    Frame {
        cols,
        top: grid.history_size().saturating_sub(scrollback),
        alternate: mode.contains(TermMode::ALT_SCREEN),
        lines,
        wrapped,
        cursor,
        cursor_style,
        cursor_cells,
        overrides: crate::theme::Overrides::capture(colors),
        scrollback,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::grid::Scroll;

    #[test]
    fn named_indexed_and_truecolor_use_live_overrides_and_restore_defaults() {
        let mut g = Grid::<Cell>::new(2, 9, 10);
        let cells = &mut g[Line(0)];
        cells[Column(0)].c = 'r';
        cells[Column(0)].fg = Color::Named(NamedColor::Red);
        cells[Column(1)].c = 'R';
        cells[Column(1)].fg = Color::Indexed(1);
        cells[Column(2)].c = 'b';
        cells[Column(2)].bg = Color::Indexed(196);
        cells[Column(2)].flags = Flags::BOLD;
        cells[Column(2)].fg = Color::Spec(Rgb { r: 1, g: 2, b: 3 });
        cells[Column(3)].c = 'x';
        cells[Column(3)].flags = Flags::INVERSE;
        cells[Column(5)].bg = Color::Indexed(255);
        let mut colors = Colors::default();
        let frame = snapshot(&g, TermMode::SHOW_CURSOR, &colors, CursorStyle::default());
        let row = &frame.lines[0];
        assert_eq!(row[0].text, "rR");
        assert_eq!(row[0].color, "#EE7884");
        assert_eq!(row[1].color, "#010203");
        assert_eq!(row[1].background, "#FF0000");
        assert!(row[1].bold);
        assert_eq!(row[2].color, "#15171C");
        assert_eq!(row[2].background, "#D5D9E3");
        assert_eq!(row[3].background, "#EEEEEE");
        assert_eq!(row[3].text, " ");
        assert_eq!(row[3].col, 5);
        assert!(frame.lines[1].is_empty());
        colors[NamedColor::Red] = Some(Rgb { r: 4, g: 5, b: 6 });
        colors[NamedColor::Foreground] = Some(Rgb { r: 7, g: 8, b: 9 });
        colors[NamedColor::Background] = Some(Rgb {
            r: 10,
            g: 11,
            b: 12,
        });
        let frame = snapshot(&g, TermMode::empty(), &colors, CursorStyle::default());
        assert_eq!(frame.lines[0][0].color, "#040506");
        assert_eq!(frame.lines[0][2].color, "#0A0B0C");
        assert_eq!(frame.lines[0][2].background, "#070809");
        assert_eq!(frame.lines[1][0].background, "#0A0B0C");
        colors[NamedColor::Red] = None;
        assert_eq!(
            snapshot(&g, TermMode::empty(), &colors, CursorStyle::default()).lines[0][0].color,
            "#EE7884"
        );
    }

    #[test]
    fn wide_and_hidden_cells_keep_grid_columns_without_leaking_combining_marks() {
        let mut g = Grid::<Cell>::new(2, 8, 0);
        let cells = &mut g[Line(0)];
        cells[Column(0)].c = 'a';
        cells[Column(0)].push_zerowidth('\u{301}');
        cells[Column(1)].c = '界';
        cells[Column(1)].flags = Flags::WIDE_CHAR;
        cells[Column(2)].flags = Flags::WIDE_CHAR_SPACER;
        cells[Column(3)].c = '私';
        cells[Column(3)].flags = Flags::HIDDEN | Flags::WIDE_CHAR;
        cells[Column(3)].push_zerowidth('\u{308}');
        cells[Column(4)].flags = Flags::WIDE_CHAR_SPACER;
        cells[Column(5)].c = '!';
        cells[Column(7)].flags = Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE;
        g.cursor.point.column = Column(2);
        let f = snapshot(
            &g,
            TermMode::SHOW_CURSOR | TermMode::ALT_SCREEN,
            &Colors::default(),
            CursorStyle::default(),
        );
        assert_eq!(f.cursor, Some((0, 1)));
        assert_eq!(f.cursor_cells, 2);
        assert!(f.alternate);
        assert_eq!(f.wrapped, [true, false]);
        assert_eq!(f.lines[0].len(), 3);
        assert_eq!(f.lines[0][0].text, "a\u{301}界");
        assert_eq!(f.lines[0][1].text, "  ");
        assert_eq!(f.lines[0][2].text, "!");
        assert_eq!(f.lines[0][2].col, 5);
    }

    #[test]
    fn scrolling_uses_the_saved_rows_and_suppresses_the_live_cursor() {
        let mut g = Grid::<Cell>::new(2, 6, 8);
        g[Line(0)][Column(0)].c = 'a';
        g[Line(0)][Column(2)].c = 'b';
        g[Line(1)][Column(0)].c = 'c';
        g.scroll_up(&(Line(0)..Line(2)), 1);
        let colors = Colors::default();
        let mode = TermMode::SHOW_CURSOR;
        let live = snapshot(&g, mode, &colors, CursorStyle::default());
        assert_eq!(live.top, 1);
        assert_eq!(live.lines[0][0].text, "c");
        assert!(live.cursor.is_some());
        assert!(
            snapshot(&g, TermMode::empty(), &colors, CursorStyle::default())
                .cursor
                .is_none()
        );
        g.scroll_display(Scroll::Top);
        let saved = snapshot(&g, mode, &colors, CursorStyle::default());
        assert_eq!((saved.top, saved.scrollback, saved.cursor), (0, 1, None));
        assert_eq!(saved.lines[0][0].text, "a b");
        assert_eq!(saved.lines[1][0].text, "c");
    }

    #[test]
    fn span_rgb_accessors_resolve_slots_dim_inverse_and_strict_hex_literals() {
        let mut g = Grid::<Cell>::new(1, 6, 0);
        g[Line(0)][Column(0)].c = 'r';
        g[Line(0)][Column(0)].fg = Color::Named(NamedColor::Red);
        g[Line(0)][Column(1)].c = 'd';
        g[Line(0)][Column(1)].fg = Color::Spec(Rgb {
            r: 100,
            g: 120,
            b: 140,
        });
        g[Line(0)][Column(1)].flags = Flags::DIM;
        g[Line(0)][Column(2)].c = 'i';
        g[Line(0)][Column(2)].flags = Flags::INVERSE;

        let mut frame = snapshot(
            &g,
            TermMode::empty(),
            &Colors::default(),
            CursorStyle::default(),
        );
        let mut palette = crate::theme::Palette::default();
        palette.ansi[1] = [12, 200, 90];
        assert_eq!(
            frame.lines[0][0].resolved_colors(&palette),
            ([12, 200, 90], None)
        );
        let expected_dim =
            std::array::from_fn(|i| u8::midpoint([100, 120, 140][i], palette.background[i]));
        assert_eq!(
            frame.lines[0][1].resolved_colors(&palette),
            (expected_dim, None)
        );
        assert_eq!(
            frame.lines[0][2].resolved_colors(&palette),
            (palette.background, Some(palette.foreground))
        );

        crate::colors::Settings::default().paint_with(&mut frame, palette);
        assert!(frame.lines[0][0].literal_colors().0.is_some());

        let synthetic = Span {
            col: 0,
            text: "x".into(),
            color: "#1a2B3c".into(),
            background: "#+12345".into(),
            bold: false,
            ink: None,
        };
        assert_eq!(synthetic.literal_colors(), (Some([0x1a, 0x2b, 0x3c]), None));
        assert_eq!(
            synthetic.resolved_colors(&palette),
            ([0x1a, 0x2b, 0x3c], None)
        );
    }
}
