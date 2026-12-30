//! Compare complete Apace paint lists, including the old coverage of erased text.
//! A full-width strip preserves shaping and doesn't split wide or combining glyphs.
use super::rows::Document as Renderer;
use anyrender::{Scene, recording::RenderCommand as Cmd};
use kurbo::Shape;
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};
use std::ops::Range;

#[derive(Default)]
pub(super) struct Frames {
    #[cfg(test)]
    pub partial: usize,
    #[cfg(test)]
    pub grid: usize,
    #[cfg(test)]
    pub paints: usize,
    #[cfg(test)]
    pub scrolls: usize,
    generation: u64,
    previous: Scene,
    pub current: Scene,
    last: Option<glory::apace::FrameInfo>,
    fonts: Fonts,
}

#[derive(Debug, PartialEq)]
pub(super) enum Damage {
    Full,
    Rows(Range<u32>),
    Unchanged,
}

impl Frames {
    pub fn record(&mut self, doc: &Renderer) -> Damage {
        if self.last == Some(doc.frame_info()) && self.generation == doc.generation {
            return Damage::Unchanged;
        }
        std::mem::swap(&mut self.previous, &mut self.current);
        #[cfg(test)]
        {
            self.paints += 1;
        }
        self.generation = doc.generation;
        let frame = doc.record(&mut self.current);
        if self.last.replace(frame).is_none_or(|p| {
            (p.document, p.runtime, p.width, p.height, p.scale)
                != (
                    frame.document,
                    frame.runtime,
                    frame.width,
                    frame.height,
                    frame.scale,
                )
        }) {
            self.previous.commands.clear();
            self.fonts.clear();
            return Damage::Full;
        }
        self.damage(frame.height)
    }
    pub fn invalidate(&mut self) {
        self.last = None;
    }

    fn damage(&mut self, h: u32) -> Damage {
        let old = &self.previous.commands;
        let new = &self.current.commands;
        let first = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        if first == old.len() && first == new.len() {
            return Damage::Unchanged;
        }
        // Effects can spread damage outside the bounds of their input.
        if new.iter().any(
            |c| matches!(c,Cmd::PushLayer(l) if l.filter.is_some() || l.backdrop_filter.is_some()),
        ) {
            return Damage::Full;
        }
        let (old, new) = (&old[first..], &new[first..]);
        let suffix = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let mut top = h as f64;
        let mut bottom = 0_f64;
        for c in old[..old.len() - suffix]
            .iter()
            .chain(&new[..new.len() - suffix])
        {
            let Some((a, b)) = bounds(&mut self.fonts, c) else {
                return Damage::Full;
            };
            top = top.min(a);
            bottom = bottom.max(b);
            if bottom - top > h as f64 * 0.4 {
                return Damage::Full;
            }
        }
        // Keep strip origins aligned to Vello's tiles. Quantizing height lets
        // the software renderer keep its scratch buffer across cursor moves.
        let start = (top.max(0.) as u32 / 16) * 16;
        let end = (bottom.ceil() as u32).min(h).next_multiple_of(16).min(h);
        if start >= end {
            Damage::Unchanged
        } else {
            Damage::Rows(start..end)
        }
    }

    pub fn visible<'a>(
        &'a mut self,
        rows: Option<&'a Range<u32>>,
    ) -> impl Iterator<Item = &'a Cmd> {
        let fonts = &mut self.fonts;
        self.current.commands.iter().filter(move |cmd| {
            rows.is_none_or(|r| {
                bounds(fonts, cmd).is_none_or(|(lo, hi)| lo < r.end as f64 && hi > r.start as f64)
            })
        })
    }
}
type Fonts = rustc_hash::FxHashMap<(u64, u32), (f64, f64)>;

fn bounds(fonts: &mut Fonts, c: &Cmd) -> Option<(f64, f64)> {
    match c {
        Cmd::Fill(fill) => {
            let rect = fill
                .transform
                .transform_rect_bbox(fill.shape.bounding_box());
            Some((rect.y0 - 2., rect.y1 + 2.))
        }
        Cmd::GlyphRun(g)
            if g.glyph_transform.is_none() && matches!(g.style, peniko::Style::Fill(_)) =>
        {
            let [_, xy, _, sy, _, dy] = g.transform.as_coeffs();
            if xy != 0. || sy <= 0. || g.normalized_coords.iter().any(|&v| v != 0) {
                return None;
            }
            let font = &g.font_data;
            let key = (font.data.id(), font.index);
            let (min, max) = if let Some(&extents) = fonts.get(&key) {
                extents
            } else {
                let face = FontRef::from_index(font.data.as_ref(), font.index).ok()?;
                let rect = face.metrics(Size::new(1.), LocationRef::default()).bounds?;
                let extents = (rect.y_min as f64, rect.y_max as f64);
                if fonts.len() == 64 {
                    fonts.clear();
                }
                fonts.insert(key, extents);
                extents
            };
            let first = g.glyphs.first()?.y;
            let (lo, hi) = g
                .glyphs
                .iter()
                .fold((first, first), |(lo, hi), p| (lo.min(p.y), hi.max(p.y)));
            let em = f64::from(g.font_size);
            let pad = sy * g.embolden.y.abs() + 3.;
            Some((
                dy + sy * (f64::from(lo) - em * max) - pad,
                dy + sy * (f64::from(hi) - em * min) + pad,
            ))
        }
        _ => None,
    }
}

// For steady scrolling, copy only an interior band whose entire display list
// can be proven to be a vertical translation. Repaint both edges, including
// partially clipped rows, the cursor, status and tab strip.
impl Frames {
    pub fn scroll(&mut self, height: u32) -> Option<(u32, u32)> {
        if height < 360 {
            return None;
        }
        let edge = (height / 5).next_multiple_of(16);
        let first = self
            .previous
            .commands
            .iter()
            .zip(&self.current.commands)
            .position(|(a, b)| a != b)?;
        let Cmd::GlyphRun(head) = &self.current.commands[first] else {
            return None;
        };
        // Only look for small scrolls. Reject fractional translations: font
        // hinting and antialiasing can otherwise differ at the destination.
        let delta = self.previous.commands[first..]
            .iter()
            .take(32)
            .find_map(|cmd| {
                let Cmd::GlyphRun(g) = cmd else { return None };
                let dy = g.transform.translation().y - head.transform.translation().y;
                (dy > 0. && dy.fract() == 0. && dy < edge as f64 / 2. && translated(g, head, dy))
                    .then_some(dy)
            })?;
        let area = edge..height - edge;
        let dy = delta as u32;
        let old = band(
            &self.previous.commands,
            &mut self.fonts,
            area.start + dy..area.end + dy,
        )?;
        let new = band(&self.current.commands, &mut self.fonts, area)?;
        (old.len() == new.len()
            && old.iter().zip(new).all(|(a, b)| match (a, b) {
                (Cmd::GlyphRun(a), Cmd::GlyphRun(b)) => translated(a, b, delta),
                _ => *a == b,
            }))
        .then_some((edge, dy))
    }
}

fn translated(
    a: &anyrender::recording::GlyphRunCommand,
    b: &anyrender::recording::GlyphRunCommand,
    dy: f64,
) -> bool {
    a.transform == kurbo::Affine::translate((0., dy)) * b.transform
        && a.font_data == b.font_data
        && a.font_size == b.font_size
        && a.hint == b.hint
        && a.normalized_coords == b.normalized_coords
        && a.embolden == b.embolden
        && a.style == b.style
        && a.brush == b.brush
        && a.brush_alpha == b.brush_alpha
        && a.glyph_transform == b.glyph_transform
        && a.glyphs == b.glyphs
}

fn band<'a>(cmds: &'a [Cmd], fonts: &mut Fonts, area: Range<u32>) -> Option<Vec<&'a Cmd>> {
    let mut visible = Vec::new();
    for cmd in cmds {
        match cmd {
            Cmd::PopLayer => (),
            Cmd::PushClipLayer(clip) => invariant(&clip.clip, clip.transform, &area)?,
            Cmd::Fill(f) if matches!(f.brush, anyrender::Paint::Solid(_)) => {
                invariant(&f.shape, f.transform, &area)?
            }
            Cmd::GlyphRun(g) if matches!(g.brush, anyrender::Paint::Solid(_)) => {
                let (top, bottom) = bounds(fonts, cmd)?;
                if bottom <= area.start as f64 || top >= area.end as f64 {
                    continue;
                }
            }
            _ => return None,
        }
        visible.push(cmd);
    }
    Some(visible)
}

// A shape outside the band or an axis-aligned rectangle covering its entire
// height is invariant under this scroll, provided the paint is solid.
fn invariant(path: &kurbo::BezPath, tx: kurbo::Affine, area: &Range<u32>) -> Option<()> {
    use kurbo::PathEl::{ClosePath, LineTo, MoveTo};
    let rect = tx.transform_rect_bbox(path.bounding_box());
    let (top, bottom) = (area.start as f64 - 2., area.end as f64 + 2.);
    if rect.y1 <= top || rect.y0 >= bottom {
        return Some(());
    }
    if rect.y0 > top || rect.y1 < bottom || tx != kurbo::Affine::translate(tx.translation()) {
        return None;
    }
    let [MoveTo(a), LineTo(b), LineTo(c), LineTo(d), tail @ ..] = path.elements() else {
        return None;
    };
    (matches!(tail, [] | [ClosePath]) && a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x)
        .then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyrender::PaintScene;
    use kurbo::{Affine, Rect};
    use peniko::{Color, Fill};

    fn cursor(y: f64) -> Scene {
        let mut scene = Scene::new();
        scene.fill(
            Fill::NonZero,
            Affine::translate((10., y)),
            Color::WHITE,
            None,
            &Rect::new(0., 0., 9., 20.),
        );
        scene
    }

    #[test]
    fn erase_and_move_include_old_ink() {
        let mut frames = Frames {
            previous: cursor(180.),
            current: cursor(210.),
            ..Default::default()
        };
        let Damage::Rows(span) = frames.damage(600) else {
            panic!()
        };
        assert!(span.start <= 178 && span.end >= 232 && span.len() < 100);
        frames.current.commands.clear();
        assert!(matches!(frames.damage(600), Damage::Rows(_)));
    }

    #[test]
    fn static_and_structural_changes() {
        let mut frames = Frames {
            previous: cursor(60.),
            current: cursor(60.),
            ..Default::default()
        };
        assert_eq!(frames.damage(600), Damage::Unchanged);
        frames.current = cursor(550.);
        assert_eq!(frames.damage(600), Damage::Full);
        frames.current.push_clip_layer(
            Fill::NonZero,
            Affine::IDENTITY,
            &Rect::new(0., 0., 90., 90.),
        );
        frames.current.pop_layer();
        assert_eq!(frames.damage(600), Damage::Full);
    }

    #[test]
    fn scroll_excludes_crossing_edges() {
        let mut frames = Frames::default();
        let small = cursor(300.);
        assert!(band(&small.commands, &mut frames.fonts, 100..450).is_none());
        assert!(band(&small.commands, &mut frames.fonts, 50..200).is_some());
    }
}
