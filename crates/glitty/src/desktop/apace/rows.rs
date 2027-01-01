//! Apace owns the chrome, clipping, font selection, baseline and cell metrics.
//! For simple fixed-pitch terminal text reuse those decisions until the layout
//! changes. Unsupported text always goes back through the normal widget tree.
use super::{Renderer, set_changed, ui::PaneView};
use anyrender::{
    Glyph, Paint, PaintScene, Scene,
    recording::{GlyphRunCommand, RenderCommand as Cmd},
};
use glitty_core::Run;
use glory::{Cage, apace::FrameInfo};
use kurbo::{Affine, Rect};
use peniko::Color;
use skrifa::{FontRef, MetadataProvider};
use std::sync::Arc;

pub(super) struct Document {
    renderer: Renderer,
    model: Cage<Vec<PaneView>>,
    view: Cage<Vec<PaneView>>,
    template: Option<Template>,
    composed: Option<Scene>,
    previous: Option<Arc<Vec<Run>>>,
    pub generation: u64,
    pub cell: (f64, f64),
}
impl std::ops::Deref for Document {
    type Target = Renderer;
    fn deref(&self) -> &Renderer {
        &self.renderer
    }
}

struct Template {
    frame: FrameInfo,
    chrome: Scene,
    index: usize,
    ascii: GlyphRunCommand,
    han: Option<GlyphRunCommand>,
}

impl Document {
    pub fn new(renderer: Renderer, model: Cage<Vec<PaneView>>, view: Cage<Vec<PaneView>>) -> Self {
        Self {
            renderer,
            model,
            view,
            template: None,
            composed: None,
            previous: None,
            generation: 0,
            cell: (0., 0.),
        }
    }

    pub fn prepare(&mut self, app: &glory::App, gpu: bool) -> crate::Result<()> {
        self.renderer.poll_resources();
        let panes = self.model.get();
        if gpu
            && let [pane] = panes.as_slice()
            && let Some(first) = pane.runs.first()
            && pane
                .runs
                .iter()
                .all(|r| r.grid_colors().is_some() || r.grid_hint_caret().is_some())
        {
            let needs_han = pane.runs.iter().any(|r| !r.text.is_ascii());
            let mut shell = pane.clone();
            let mut samples = vec![first.font_sample(false)];
            if needs_han {
                samples.push(first.font_sample(true));
            }
            shell.runs = Arc::new(samples);
            set_changed(self.view, vec![shell]);
            app.settle(glory::App::DEFAULT_SETTLE_PASSES)?;
            let info = self.renderer.frame_info();
            if self
                .template
                .as_ref()
                .is_none_or(|t| t.frame != info || t.han.is_some() != needs_han)
            {
                self.template = Template::measure(&self.renderer, needs_han);
                self.previous = None;
            }
            if let Some(t) = &self.template {
                if self
                    .previous
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(old, &pane.runs))
                {
                    return Ok(());
                }
                let output = self.composed.get_or_insert_with(Scene::new);
                if t.compose(&pane.runs, self.cell, output).is_some() {
                    self.generation += 1;
                    self.previous = Some(pane.runs.clone());
                    return Ok(());
                }
            }
        }
        // Replace every measurement sample before presenting a shaped frame.
        if self.composed.take().is_some() {
            self.generation += 1;
        }
        self.previous = None;
        self.template = None;
        set_changed(self.view, panes);
        app.settle(glory::App::DEFAULT_SETTLE_PASSES)?;
        Ok(())
    }
    #[cfg(test)]
    pub fn composed(&self) -> bool {
        self.composed.is_some()
    }

    pub fn record(&self, scene: &mut Scene) -> FrameInfo {
        if let Some(frame) = &self.composed {
            scene.commands.clone_from(&frame.commands);
            self.renderer.frame_info()
        } else {
            self.renderer.paint(scene)
        }
    }
}

fn color(rgb: [u8; 3]) -> Color {
    Color::from_rgb8(rgb[0], rgb[1], rgb[2])
}

fn face(g: &GlyphRunCommand) -> Option<skrifa::charmap::Charmap<'_>> {
    Some(
        FontRef::from_index(g.font_data.data.as_ref(), g.font_data.index)
            .ok()?
            .charmap(),
    )
}

impl Template {
    fn measure(renderer: &Renderer, needs_han: bool) -> Option<Self> {
        let mut chrome = Scene::new();
        let frame = renderer.paint(&mut chrome);
        // These colors occur only on the temporary text samples. Keep the
        // original position in the display list, inside Apace's viewport clip.
        let mut samples = chrome.commands.iter().enumerate().filter_map(|(i, c)| {
            if let Cmd::GlyphRun(g) = c
                && let Paint::Solid(ink) = g.brush
            {
                let rgb = ink.to_rgba8().to_u8_array();
                if matches!(rgb, [1, 2, 3 | 4, 255]) {
                    return Some((i, g.clone()));
                }
            }
            None
        });
        let (index, ascii) = samples.next()?;
        let glyphs = &ascii.glyphs;
        if glyphs.len() != 3
            || glyphs.iter().any(|g| g.id == 0)
            || glyphs[0].x != 0.
            || glyphs[1].x <= 0.
            || (glyphs[2].x - 2. * glyphs[1].x).abs() > 0.01
        {
            return None;
        }
        let han = if needs_han {
            let (i, mut g) = samples.next()?;
            if i != index + 1 || g.glyphs.len() != 1 || g.glyphs[0].id == 0 {
                return None;
            }
            g.transform = ascii.transform;
            Some(g)
        } else {
            None
        };
        if samples.next().is_some() {
            return None;
        }
        Some(Self {
            frame,
            chrome,
            index,
            ascii,
            han,
        })
    }

    fn compose(&self, runs: &[Run], (cw, ch): (f64, f64), out: &mut Scene) -> Option<()> {
        let ascii = face(&self.ascii)?;
        let han = self.han.as_ref().and_then(face);
        let step = self.ascii.glyphs[1].x;
        if (step as f64 - cw).abs() > 0.1 {
            return None;
        }
        out.commands.clear();
        out.commands
            .extend_from_slice(&self.chrome.commands[..self.index]);
        let mut i = 0;
        while i < runs.len() {
            let r = &runs[i];
            let caret = r.grid_hint_caret();
            let (fg, bg) = if caret.is_some() {
                (r.foreground(), None)
            } else {
                r.grid_colors()?
            };
            let wide = !r.text.is_ascii();
            let proto = if wide {
                self.han.as_ref()?
            } else {
                &self.ascii
            };
            let cmap = if wide { han.as_ref()? } else { &ascii };
            let top = (r.row as f64 * ch).round();
            let left = (r.col as f64 * cw).round();
            let transform = proto.transform * Affine::translate((left, top));
            if let Some(beam) = caret {
                out.fill(
                    peniko::Fill::NonZero,
                    transform,
                    color(beam),
                    None,
                    &Rect::new(0., 0., cw.min(2.), ch),
                );
            }
            if let Some(bg) = bg {
                let width = ((r.col + r.cells) as f64 * cw).round() - left;
                out.fill(
                    peniko::Fill::NonZero,
                    transform,
                    color(bg),
                    None,
                    &Rect::new(0., 0., width, ch),
                );
            }
            let mut cmd = proto.clone();
            cmd.transform = transform;
            cmd.brush = Paint::Solid(color(fg));
            let y = proto.glyphs[0].y;
            cmd.glyphs.clear();
            if wide {
                // Anchor each ideograph to its terminal column, avoiding
                // cumulative drift when the fallback font has another width.
                while let Some(next) = runs.get(i)
                    && next.row == r.row
                    && !next.text.is_ascii()
                    && next.grid_colors() == Some((fg, bg))
                    && (bg.is_none() || next.col == r.col)
                {
                    let id = cmap.map(next.text.chars().next()?)?.to_u32();
                    if id == 0 {
                        return None;
                    }
                    let x = ((next.col as f64 * cw).round() - left) as f32;
                    cmd.glyphs.push(Glyph { id, x, y });
                    i += 1;
                }
            } else {
                for (col, c) in r.text.char_indices() {
                    if c == ' ' {
                        continue;
                    }
                    let id = cmap.map(c)?.to_u32();
                    if id == 0 {
                        return None;
                    }
                    cmd.glyphs.push(Glyph {
                        id,
                        x: col as f32 * step,
                        y,
                    });
                }
                i += 1;
            }
            if !cmd.glyphs.is_empty() {
                out.commands.push(Cmd::GlyphRun(cmd));
            }
        }
        let after = self.index + 1 + usize::from(self.han.is_some());
        out.commands
            .extend_from_slice(&self.chrome.commands[after..]);
        Some(())
    }
}
