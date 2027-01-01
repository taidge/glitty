use super::Geometry;
use alacritty_terminal::{
    event::EventListener,
    term::{
        Term,
        cell::Flags,
        color::{COUNT, Colors},
    },
    vte::ansi::{Color as Ansi, CursorShape, Rgb},
};
#[cfg(feature = "glory-view")]
use glory::prelude::*;

/// Theme defaults. Explicit true color, OSC overrides and the xterm color
/// cube are intentionally independent of the chosen appearance.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    ansi: [u32; 16],
    foreground: u32,
    background: u32,
    cursor: u32,
    selection: (u32, u32),
    highlight: (u32, u32),
}
pub const DARK: Palette = Palette {
    foreground: 0xdce3f2,
    background: 0x10131b,
    cursor: 0x72edc2,
    selection: (0x34567a, 0xffffff),
    highlight: (0x785620, 0xfff1c6),
    ansi: [
        0x232838, 0xff758a, 0x83dfae, 0xffcf83, 0x83acff, 0xc49aff, 0x68ddde, 0xd4d9e8, 0x768198,
        0xff9dae, 0xa2f1c4, 0xffdfa5, 0xa3c3ff, 0xdbc1ff, 0x98eeeb, 0xf8fbff,
    ],
};
pub const LIGHT: Palette = Palette {
    foreground: 0x242d3e,
    background: 0xfafbfd,
    cursor: 0x087966,
    selection: (0xb7d8ff, 0x123255),
    highlight: (0xffe092, 0x54370a),
    ansi: [
        0x1f2532, 0xb52943, 0x116c40, 0x87520a, 0x225bb6, 0x7542a2, 0x0e6779, 0x54637a, 0x67758d,
        0xca2545, 0x087542, 0x9b5c03, 0x155eca, 0x8841b4, 0x006f81, 0x3d4a60,
    ],
};
pub const DUSK: Palette = Palette {
    foreground: 0xe7e3fb,
    background: 0x1b1929,
    cursor: 0xc4afff,
    selection: (0x574577, 0xffffff),
    highlight: (0x79562f, 0xfff1d6),
    ansi: [
        0x302d42, 0xff819c, 0x91dfb6, 0xf4c48e, 0x95b6ff, 0xc3a6fa, 0x78d5ea, 0xd8d3ed, 0x89869f,
        0xffadbe, 0xaff4ca, 0xfddcab, 0xb7d1ff, 0xdac7ff, 0xb2ebfa, 0xfcfaff,
    ],
};
pub const FOREST: Palette = Palette {
    foreground: 0xdcece3,
    background: 0x101d1b,
    cursor: 0xb1df86,
    selection: (0x365c51, 0xffffff),
    highlight: (0x796132, 0xfff6e1),
    ansi: [
        0x233735, 0xf08c7e, 0xa5d985, 0xe8c883, 0x86bce4, 0xdba0ca, 0x70d3bf, 0xd4e4da, 0x7d9991,
        0xffb2a6, 0xc0ecac, 0xffdfa2, 0xb9daff, 0xf3c2df, 0x9bead8, 0xf8fff8,
    ],
};
fn rgb(n: u32) -> Rgb {
    Rgb {
        r: (n >> 16) as u8,
        g: (n >> 8) as u8,
        b: n as u8,
    }
}
impl Palette {
    pub fn ansi(&self) -> [u32; 16] {
        self.ansi
    }
    pub fn with_ansi(mut self, values: [u32; 16]) -> Self {
        self.ansi = values;
        self
    }
    fn dim(&self, c: Rgb) -> Rgb {
        let bg = rgb(self.background);
        let mix = |a: u8, b: u8| ((a as u16 * 2 + b as u16) / 3) as u8;
        Rgb {
            r: mix(c.r, bg.r),
            g: mix(c.g, bg.g),
            b: mix(c.b, bg.b),
        }
    }
    pub(super) fn color(&self, i: usize, colors: &Colors) -> Rgb {
        if i < COUNT
            && let Some(c) = colors[i]
        {
            return c;
        }
        match i {
            0..=15 => rgb(self.ansi[i]),
            16..=231 => {
                let v = i - 16;
                let scale = |i: usize| [0, 95, 135, 175, 215, 255][i % 6];
                Rgb {
                    r: scale(v / 36),
                    g: scale(v / 6),
                    b: scale(v),
                }
            }
            232..=255 => {
                let n = 8 + (i - 232) as u8 * 10;
                Rgb { r: n, g: n, b: n }
            }
            257 => rgb(self.background),
            258 => rgb(self.cursor),
            259..=266 => self.dim(rgb(self.ansi[i - 259])),
            267 => rgb(self.ansi[15]),
            268 => self.dim(rgb(self.foreground)),
            _ => rgb(self.foreground),
        }
    }
    fn resolve(&self, color: Ansi, palette_data: &Colors) -> Rgb {
        match color {
            Ansi::Spec(c) => c,
            Ansi::Named(n) => self.color(n as usize, palette_data),
            Ansi::Indexed(i) => self.color(i as usize, palette_data),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Paint {
    pub(crate) fg: Rgb,
    pub(crate) bg: Rgb,
    pub(crate) default_bg: bool,
    pub(crate) flags: Flags,
    pub(crate) cursor: CursorShape,
    pub(crate) hint: bool,
}

/// One contiguous, uniformly styled span. Coordinates are measured in cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub row: usize,
    pub col: usize,
    pub cells: usize,
    pub text: String,
    pub(crate) geometry: Geometry,
    pub(crate) paint: Paint,
}
impl Run {
    #[cfg(feature = "glory-view")]
    pub(crate) fn show_hint(&mut self, suffix: &str, palette: &Palette) -> Option<()> {
        use unicode_width::UnicodeWidthStr;
        let width = suffix.width();
        if width == 0 || self.col + width > usize::from(self.geometry.cols) || self.text != " " {
            return None;
        }
        self.cells = width;
        self.text = suffix.to_owned();
        self.paint.cursor = CursorShape::Beam;
        self.paint.hint = true;
        self.paint.bg = rgb(palette.cursor);
        self.paint.flags = Flags::ITALIC;
        self.paint.fg = palette.dim(rgb(palette.foreground));
        self.paint.default_bg = true;
        Some(())
    }

    /// A simple command hint can be drawn with dim fixed-pitch text and
    /// a separate caret. Real terminal italics and beam cursors still shape.
    pub fn grid_hint_caret(&self) -> Option<[u8; 3]> {
        (self.paint.hint
            && self.text.len() == self.cells
            && self.text.bytes().all(|b| matches!(b, 32..=126)))
        .then_some([self.paint.bg.r, self.paint.bg.g, self.paint.bg.b])
    }

    /// Colors for cells which need no shaping, decoration or synthetic weight.
    /// All other runs stay in the general-purpose viewport.
    pub fn grid_colors(&self) -> Option<([u8; 3], Option<[u8; 3]>)> {
        if !self.paint.flags.is_empty()
            || !matches!(self.paint.cursor, CursorShape::Hidden | CursorShape::Block)
        {
            return None;
        }
        let ascii =
            self.text.len() == self.cells && self.text.bytes().all(|b| matches!(b, 32..=126));
        let han = self.cells == 2
            && self.text.len() == 3
            && matches!(self.text.chars().next(), Some('\u{4e00}'..='\u{9fff}'));
        let rgb = |c: Rgb| [c.r, c.g, c.b];
        (ascii || han).then(|| {
            (
                rgb(self.paint.fg),
                (!self.paint.default_bg).then(|| rgb(self.paint.bg)),
            )
        })
    }
    /// Apace measures the configured font in the actual viewport clip.
    pub fn font_sample(&self, wide: bool) -> Self {
        let text = if wide { "中" } else { "MiM" };
        Self {
            geometry: self.geometry,
            row: 0,
            col: if wide { 3 } else { 0 },
            text: text.into(),
            cells: if wide { 2 } else { 3 },
            paint: Paint {
                fg: Rgb {
                    r: 1,
                    g: 2,
                    b: if wide { 4 } else { 3 },
                },
                bg: Rgb { r: 0, g: 0, b: 0 },
                default_bg: true,
                flags: Flags::empty(),
                cursor: CursorShape::Hidden,
                hint: false,
            },
        }
    }
    /// The native host positions the system input method at this cell.
    pub fn is_cursor(&self) -> bool {
        self.paint.cursor != CursorShape::Hidden
    }
    pub fn foreground(&self) -> [u8; 3] {
        let c = self.paint.fg;
        [c.r, c.g, c.b]
    }
    pub fn background(&self) -> Option<[u8; 3]> {
        let c = self.paint.bg;
        (!self.paint.default_bg).then_some([c.r, c.g, c.b])
    }
    #[cfg(feature = "glory-view")]
    pub(crate) fn style(&self) -> Style {
        let g = self.geometry;
        let color = |c: Rgb| Color(c.r, c.g, c.b, 255);
        Style::new()
            .position(Position::Absolute)
            .left(Length::Px(self.col as f64 * g.width))
            .top(Length::Px(self.row as f64 * g.height))
            .width(Length::Px(self.cells as f64 * g.width))
            .height(Length::Px(g.height))
            .color(color(self.paint.fg))
            .background(if self.paint.default_bg {
                Color(0, 0, 0, 0)
            } else {
                color(self.paint.bg)
            })
    }
    #[cfg(feature = "glory-view")]
    pub(crate) fn class(&self) -> String {
        let mut s = String::from("run");
        for (flag, class) in [
            (Flags::BOLD, " bold"),
            (Flags::ITALIC, " italic"),
            (Flags::ALL_UNDERLINES, " under"),
            (Flags::STRIKEOUT, " strike"),
        ] {
            if self.paint.flags.intersects(flag) {
                s.push_str(class)
            }
        }
        s.push_str(match self.paint.cursor {
            CursorShape::Beam => " cursor beam",
            CursorShape::Underline => " cursor line",
            CursorShape::HollowBlock => " cursor hollow",
            CursorShape::Block => " cursor block",
            CursorShape::Hidden => "",
        });
        s
    }
}

/// Plain text in visual row order, preserving gaps omitted from the DOM.
pub fn visible_text(runs: &[Run]) -> String {
    let (mut row, mut col) = (0, 0);
    let mut text = String::new();
    for run in runs {
        if run.row != row {
            text.extend(std::iter::repeat_n('\n', run.row - row));
            row = run.row;
            col = 0;
        }
        text.extend(std::iter::repeat_n(' ', run.col.saturating_sub(col)));
        text.push_str(&run.text);
        col = run.col + run.cells;
    }
    text
}

/// Keyed updates preserve unchanged Glory text widgets across frames.
#[cfg(feature = "glory-view")]
pub fn viewport(runs: impl Into<Vary<Vec<Run>>>) -> impl Widget {
    view()
        .class("viewport")
        .name("Terminal")
        .fill(crate::view::run_layer(runs.into(), false))
}

pub(super) fn runs<T: EventListener>(
    term: &Term<T>,
    geometry: Geometry,
    live: bool,
    theme: &Palette,
    mut matched: impl FnMut(alacritty_terminal::index::Point) -> bool,
) -> Vec<Run> {
    let content = term.renderable_content();
    let mut result: Vec<Run> = Vec::new();
    let mut mergeable = false;
    let base = rgb(theme.background);
    for cell in content.display_iter {
        let f = cell.flags;
        if f.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let cursor = if live && cell.point == content.cursor.point {
            content.cursor.shape
        } else {
            CursorShape::Hidden
        };
        let selected = content.selection.is_some_and(|s| s.contains(cell.point));
        let mut bg = theme.resolve(cell.bg, content.colors);
        let mut fg = theme.resolve(cell.fg, content.colors);
        if f.contains(Flags::DIM) {
            fg = theme.dim(fg)
        }
        if f.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg)
        }
        let highlighted = matched(cell.point);
        if highlighted {
            bg = rgb(theme.highlight.0);
            fg = rgb(theme.highlight.1);
        }
        if selected {
            bg = rgb(theme.selection.0);
            fg = rgb(theme.selection.1);
        }
        if cursor == CursorShape::Block {
            fg = base;
            bg = theme.color(258, content.colors);
        }
        let flags = f & (Flags::ALL_UNDERLINES | Flags::ITALIC | Flags::BOLD | Flags::STRIKEOUT);
        let hidden = f.contains(Flags::HIDDEN);
        let ch = if hidden || cell.c.is_control() {
            ' '
        } else {
            cell.c
        };
        let marks = if hidden { None } else { cell.zerowidth() };
        let col = cell.point.column.0;
        let row = (cell.point.line.0 + content.display_offset as i32) as usize;
        let paint = Paint {
            fg,
            bg,
            // Only the implicit canvas shows through. An explicit application
            // color remains solid even when it happens to match the theme.
            default_bg: cell.bg
                == Ansi::Named(alacritty_terminal::vte::ansi::NamedColor::Background)
                && content.colors[257].is_none()
                && !f.contains(Flags::INVERSE)
                && !highlighted
                && !selected
                && cursor != CursorShape::Block,
            flags,
            cursor,
            hint: false,
        };
        // Anchor wide and combining characters individually so font fallback cannot
        // move the cells that follow. Blank default cells need no widget.
        let wide = f.contains(Flags::WIDE_CHAR);
        let plain = cursor == CursorShape::Hidden && !wide && marks.is_none() && ch.is_ascii();
        // Defer default spaces until a following glyph needs them. This avoids
        // allocating and sending the entire right margin of every short line.
        if plain && ch == ' ' && paint.default_bg && flags.is_empty() {
            continue;
        }
        if plain
            && mergeable
            && let Some(last) = result.last_mut()
            && last.row == row
            && last.col + last.cells <= col
            && last.paint == paint
        {
            last.text
                .extend(std::iter::repeat_n(' ', col - last.col - last.cells));
            last.text.push(ch);
            last.cells = col + 1 - last.col;
            continue;
        }
        let mut text = ch.to_string();
        if let Some(m) = marks {
            text.extend(m);
        }
        result.push(Run {
            row,
            col,
            cells: if wide { 2 } else { 1 },
            text,
            geometry,
            paint,
        });
        mergeable = plain;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{event::VoidListener, vte::ansi::Processor};
    fn parse(s: &str) -> Vec<Run> {
        let g = Geometry::new(32, 4, 9., 18.);
        let mut t = Term::new(Default::default(), &g, VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut t, s.as_bytes());
        runs(&t, g, true, &DARK, |_| false)
    }
    #[test]
    fn reading_order_includes_wide_cells_and_blank_lines() {
        let runs = parse("  中  A\r\n\r\nnext\x1b[?25l");
        assert_eq!(visible_text(&runs), "  中  A\n\nnext");
    }
    #[test]
    fn skips_right_margin_but_preserves_spaces_and_background() {
        let lines = parse("a  b   \r\n\x1b[41m  \x1b[0m");
        assert_eq!((&*lines[0].text, lines[0].cells), ("a  b", 4));
        assert_eq!(lines[1].text, "  ");
    }
    #[test]
    fn themes_preserve_truecolor_and_overrides() {
        let mut colors = Colors::default();
        let c = rgb(0x7a95a1);
        assert_ne!(DARK.color(257, &colors), LIGHT.color(257, &colors));
        assert_ne!(LIGHT.color(1, &colors), DARK.color(1, &colors));
        assert_eq!(LIGHT.resolve(Ansi::Spec(c), &colors), c);
        colors[1] = Some(c);
        assert_eq!(LIGHT.color(1, &colors), c);
        assert_eq!(DARK.color(1, &colors), c);
    }
    #[test]
    fn transparent_canvas_keeps_explicit_backgrounds_solid() {
        let runs = parse("a\x1b[48;2;16;19;27m  \x1b[0m\x1b[7mb");
        assert!(runs[0].paint.default_bg);
        assert_eq!(runs[1].text, "  ");
        assert!(!runs[1].paint.default_bg);
        assert!(!runs[2].paint.default_bg);
        assert!(!runs[3].paint.default_bg);
    }
    #[test]
    fn cursor_and_overwrite() {
        let r = parse("hello\r\x1b[31mworld\x1b[0m");
        assert_eq!(r[0].text, "world");
        assert_eq!(r[0].paint.fg, rgb(DARK.ansi[1]));
        assert_eq!(r[1].col, 5);
        assert_eq!(r[1].paint.cursor, CursorShape::Block);
    }
    #[test]
    fn wide_and_combining() {
        let r = parse("中e\u{301}B");
        assert_eq!((r[0].cells, r[1].col, r[2].col), (2, 2, 3));
        assert_eq!(r[1].text, "e\u{301}");
    }
    #[test]
    fn colors_and_alt_screen() {
        let r = parse("\x1b[38;2;1;2;3;48;5;196mA\x1b[?1049hZ\x1b[?1049l\x1b[?25l");
        assert_eq!(r[0].text, "A");
        assert_eq!(r[0].paint.fg, rgb(0x010203));
        assert_eq!(r[0].paint.bg, rgb(0xff0000));
        assert!(r.iter().all(|r| r.paint.cursor == CursorShape::Hidden));
    }
}
