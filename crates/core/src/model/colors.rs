//! Render preferences apply to a copy. Copying, searching and OSC queries
//! continue to use the PTY's original cells, including in frozen previews.
use crate::{
    Frame,
    sticky_scroll::StickyScroll,
    theme::{Palette, Rgb},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub minimum_contrast_ratio: f64,
    pub draw_bold_text_in_bright_colors: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            minimum_contrast_ratio: 4.5,
            draw_bold_text_in_bright_colors: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    Slot(u8),
    Fixed(Rgb),
}

impl Source {
    fn resolve(self, palette: &Palette) -> Rgb {
        match self {
            Self::Slot(i) => palette.ansi[usize::from(i)],
            Self::Fixed(rgb) => rgb,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnderlineStyle {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rendition {
    pub italic: bool,
    pub strikeout: bool,
    pub underline: Option<UnderlineStyle>,
    /// An explicit SGR 58 color, otherwise inherit the painted foreground.
    pub underline_color: Option<Rgb>,
}

impl crate::Span {
    pub fn rendition(&self) -> Rendition {
        self.ink.map(|ink| ink.rendition).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ink {
    pub(crate) rendition: Rendition,
    pub(crate) underline_source: Option<Source>,
    pub(crate) fg: Option<Source>,
    pub(crate) bg: Option<Source>,
    pub(crate) bright: Option<Source>,
    pub(crate) inverse: bool,
    pub(crate) dim: bool,
    pub(crate) exact: bool,
}

// Leave unmodified runs inheriting .term-run in workbench.css.
const TEXT: Rgb = [0xd4, 0xdc, 0xea];

impl Ink {
    /// Faint text is drawn with half opacity *after* inverse and contrast.
    pub fn is_dim(self) -> bool {
        self.dim
    }
}

impl Settings {
    pub fn paint(self, frame: &mut Frame) {
        self.paint_with(frame, Palette::default());
    }

    pub fn paint_with(self, frame: &mut Frame, palette: Palette) {
        let palette = frame.overrides.apply(palette);
        self.rows(&mut frame.lines, &palette, palette.background);
    }

    pub fn paint_sticky(self, overlay: &mut StickyScroll, hovered: bool) {
        self.paint_sticky_with(overlay, hovered, Palette::default());
    }

    pub fn paint_sticky_with(self, overlay: &mut StickyScroll, hovered: bool, palette: Palette) {
        self.rows(
            &mut overlay.lines,
            &palette,
            if hovered {
                palette.sticky_hover
            } else {
                palette.sticky
            },
        );
    }

    fn rows(self, lines: &mut [Vec<crate::Span>], palette: &Palette, surface: Rgb) {
        let mut cache = crate::contrast::Cache::new(self.minimum_contrast_ratio);
        for span in lines.iter_mut().flatten() {
            let Some(ink) = span.ink.as_mut() else {
                continue;
            };
            ink.rendition.underline_color =
                ink.underline_source.map(|source| source.resolve(palette));
            let mut fg = if self.draw_bold_text_in_bright_colors {
                ink.bright.or(ink.fg)
            } else {
                ink.fg
            }
            .map(|c| c.resolve(palette));
            let mut bg = ink.bg.map(|c| c.resolve(palette));
            if ink.inverse {
                (fg, bg) = (
                    Some(bg.unwrap_or(surface)),
                    Some(fg.unwrap_or(palette.foreground)),
                );
            }
            let original = fg.unwrap_or(palette.foreground);
            let displayed = if ink.exact {
                original
            } else {
                cache.adjust(bg.unwrap_or(surface), original)
            };
            // Keep default runs inheriting the native text style when
            // possible. Faint text needs an explicit color for its alpha.
            let explicit = fg.is_some() || ink.dim || displayed != TEXT;
            assign(&mut span.color, explicit.then_some(displayed));
            assign(&mut span.background, bg);
        }
    }
}

// Reuse the frame's String allocations when updating a large colored run.
fn assign(dest: &mut String, value: Option<[u8; 3]>) {
    dest.clear();
    if let Some(bytes) = value {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        dest.reserve(7);
        dest.push('#');
        for b in bytes {
            dest.push(HEX[usize::from(b >> 4)] as char);
            dest.push(HEX[usize::from(b & 15)] as char);
        }
    }
}

#[cfg(test)]
#[path = "colors_tests.rs"]
mod tests;
