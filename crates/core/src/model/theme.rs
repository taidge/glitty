//! Workbench palette. Keep OSC changes in Alacritty's per-session Colors.
pub type Rgb = [u8; 3];
pub type Rgba = [u8; 4];

/// Terminal adornments can overlay arbitrary cell colors. Keep the alpha
/// channel until the native renderer knows the actual cell underneath.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Overlays {
    pub initial_hint: Rgba,
    pub hint_key: Rgba,
    pub hint_link: Rgba,
    pub widget_bg: Rgba,
    pub widget_fg: Rgba,
    pub widget_border: Rgba,
    pub input_bg: Rgba,
    pub input_fg: Rgba,
    pub input_border: Rgba,
    pub option_bg: Rgba,
    pub option_fg: Rgba,
    pub option_border: Rgba,
    pub focus: Rgba,
    pub error: Rgba,
    pub match_bg: Rgba,
    pub match_border: Rgba,
    pub other_bg: Rgba,
    pub other_border: Rgba,
    pub guide: Rgba,
    pub pending: Rgba,
    pub running: Rgba,
    pub passed: Rgba,
    pub failed: Rgba,
    pub ruler_border: Rgba,
    pub ruler_cursor: Rgba,
    pub hover: Rgba,
    pub bulb: Rgba,
}

impl Default for Overlays {
    fn default() -> Self {
        Self {
            initial_hint: 0xa2adbfffu32.to_be_bytes(),
            hint_key: 0xc2cdddffu32.to_be_bytes(),
            hint_link: 0x92bfffffu32.to_be_bytes(),
            widget_bg: 0x222b39ffu32.to_be_bytes(),
            widget_fg: 0xe1eaffffu32.to_be_bytes(),
            widget_border: 0x526078ffu32.to_be_bytes(),
            input_bg: 0x15171cffu32.to_be_bytes(),
            input_fg: 0xd4dceaffu32.to_be_bytes(),
            input_border: 0x425169ffu32.to_be_bytes(),
            option_bg: 0x334b73ffu32.to_be_bytes(),
            option_fg: 0xe0ebffffu32.to_be_bytes(),
            option_border: 0x6586bdffu32.to_be_bytes(),
            focus: 0x90b4ffffu32.to_be_bytes(),
            error: 0xea8b8bffu32.to_be_bytes(),
            match_bg: 0xfca63875u32.to_be_bytes(),
            match_border: 0xffc06effu32.to_be_bytes(),
            other_bg: 0xf7bd4b38u32.to_be_bytes(),
            other_border: 0x00000000u32.to_be_bytes(),
            guide: 0x8096b8ffu32.to_be_bytes(),
            pending: 0x8191a8ffu32.to_be_bytes(),
            running: 0x75a8ffffu32.to_be_bytes(),
            passed: 0x7bd4aaffu32.to_be_bytes(),
            failed: 0xff858fffu32.to_be_bytes(),
            ruler_border: 0x343e4dffu32.to_be_bytes(),
            ruler_cursor: 0xadcaffffu32.to_be_bytes(),
            hover: 0x77a5e633u32.to_be_bytes(),
            bulb: 0xffda73ffu32.to_be_bytes(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Palette {
    pub ansi: [Rgb; 16],
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub cursor_accent: Rgb,
    pub selection: Rgba,
    pub inactive_selection: Rgba,
    pub selection_foreground: Option<Rgb>,
    pub sticky: Rgb,
    pub sticky_hover: Rgb,
    pub border: Option<Rgb>,
    pub sticky_border: Option<Rgb>,
    pub overlays: Overlays,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            ansi: std::array::from_fn(|i| crate::indexed_rgb(i as u8).into()),
            foreground: [0xd4, 0xdc, 0xea],
            background: [0x13, 0x16, 0x1b],
            cursor: [0xad, 0xca, 0xff],
            cursor_accent: [0x13, 0x16, 0x1b],
            selection: [115, 165, 255, 89],
            inactive_selection: [115, 165, 255, 45],
            selection_foreground: None,
            sticky: [0x19, 0x1e, 0x27],
            sticky_hover: [0x24, 0x32, 0x47],
            border: None,
            sticky_border: None,
            overlays: Default::default(),
        }
    }
}

use alacritty_terminal::{
    term::color::Colors,
    vte::ansi::{NamedColor, Rgb as VtRgb},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overrides {
    foreground: Option<Rgb>,
    background: Option<Rgb>,
    cursor: Option<Rgb>,
}

impl Overrides {
    pub(crate) fn capture(colors: &Colors) -> Self {
        let get = |slot: NamedColor| colors[slot].map(|c| [c.r, c.g, c.b]);
        Self {
            foreground: get(NamedColor::Foreground),
            background: get(NamedColor::Background),
            cursor: get(NamedColor::Cursor),
        }
    }

    /// The rest of the OSC palette is already bound to the captured spans.
    pub fn apply(self, mut base: Palette) -> Palette {
        if let Some(color) = self.foreground {
            base.foreground = color;
        }
        if let Some(color) = self.background {
            if base.cursor_accent == base.background {
                base.cursor_accent = color;
            }
            base.background = color;
        }
        if let Some(color) = self.cursor {
            base.cursor = color;
        }
        base
    }
}

impl Palette {
    pub(crate) fn query(&self, index: usize) -> VtRgb {
        let [r, g, b] = match index {
            0..=15 => self.ansi[index],
            16..=255 => crate::indexed_rgb(index as u8).into(),
            i if i == NamedColor::Background as usize => self.background,
            i if i == NamedColor::Cursor as usize => self.cursor,
            _ => self.foreground,
        };
        VtRgb { r, g, b }
    }

    pub(crate) fn export(&self, mut colors: Colors) -> Colors {
        for i in 0..16usize {
            colors[i].get_or_insert_with(|| self.query(i));
        }
        for name in [NamedColor::Foreground, NamedColor::Background] {
            colors[name].get_or_insert_with(|| self.query(name as usize));
        }
        colors
    }
}

impl crate::Terminal {
    /// Change what future OSC queries and clipboard captures will observe.
    /// Painting a frozen grid is independent of the live display lock.
    pub fn set_palette(&self, palette: Palette) {
        if let Ok(mut display) = self.shared.source.0.lock() {
            display.palette = palette;
        }
    }
}

#[cfg(test)]
#[path = "theme_pty_tests.rs"]
mod pty_tests;
