//! Minimum contrast for rendered terminal text. The PTY palette and the
//! original foreground/background pair remain unchanged.
use std::sync::LazyLock;

/// Box drawing, blocks and Powerline separators can be used as backgrounds.
/// Moving their foreground away from adjacent cells would create seams.
pub(crate) fn skip(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{259f}' | '\u{e0a4}'..='\u{e0d6}')
}

type Rgb = [u8; 3];

// Evaluate the sRGB transfer function just once per discrete channel value.
static LINEAR: LazyLock<[f64; 256]> = LazyLock::new(|| {
    std::array::from_fn(|channel| {
        let value = channel as f64 / 255.;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    })
});

fn luminance([r, g, b]: Rgb) -> f64 {
    let linear = &*LINEAR;
    linear[r as usize] * 0.2126 + linear[g as usize] * 0.7152 + linear[b as usize] * 0.0722
}

fn contrast(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn seek(bg: f64, mut fg: Rgb, ratio: f64, brighten: bool) -> (Rgb, f64) {
    let end = if brighten { [255; 3] } else { [0; 3] };
    loop {
        // Round each 10% step up, including the last step of a single unit.
        fg = fg.map(|c| {
            if brighten {
                c + (255u8 - c).div_ceil(10)
            } else {
                c - c.div_ceil(10)
            }
        });
        let achieved = contrast(bg, luminance(fg));
        if achieved >= ratio || fg == end {
            return (fg, achieved);
        }
    }
}

fn adjusted(bg: Rgb, fg: Rgb, ratio: f64) -> Rgb {
    let background = luminance(bg);
    let foreground = luminance(fg);
    if contrast(background, foreground) >= ratio {
        return fg;
    }
    let brighten = foreground >= background;
    let (first, achieved) = seek(background, fg, ratio, brighten);
    if achieved >= ratio {
        return first;
    }
    // Restart from the original foreground in the opposite direction.
    // Some backgrounds cannot reach the requested ratio even at an extreme.
    let (other, alternative) = seek(background, fg, ratio, !brighten);
    if alternative >= achieved {
        other
    } else {
        first
    }
}

const SLOTS: usize = 256;

#[derive(Clone, Copy)]
struct Entry {
    bg: Rgb,
    fg: Rgb,
    result: Rgb,
}

/// One fixed-size table per render pass. A collision replaces only that
/// slot, even for truecolor output with a different RGB pair in every cell.
pub(crate) struct Cache {
    ratio: f64,
    entries: [Option<Entry>; SLOTS],
}

impl Cache {
    pub(crate) fn new(ratio: f64) -> Self {
        let ratio = if ratio.is_finite() {
            ratio.clamp(1., 21.)
        } else {
            crate::colors::Settings::default().minimum_contrast_ratio
        };
        Self {
            ratio,
            entries: [None; SLOTS],
        }
    }

    pub(crate) fn adjust(&mut self, bg: Rgb, fg: Rgb) -> Rgb {
        if self.ratio == 1. {
            return fg;
        }
        let slot = &mut self.entries[index(bg, fg)];
        if let Some(entry) = *slot
            && entry.bg == bg
            && entry.fg == fg
        {
            return entry.result;
        }
        let result = adjusted(bg, fg, self.ratio);
        *slot = Some(Entry { bg, fg, result });
        result
    }
}

fn index([r, g, b]: Rgb, [x, y, z]: Rgb) -> usize {
    let key = u64::from_le_bytes([r, g, b, x, y, z, 0, 0]);
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (u64::BITS - SLOTS.ilog2())) as usize
}

#[cfg(test)]
#[path = "contrast_tests.rs"]
mod tests;
