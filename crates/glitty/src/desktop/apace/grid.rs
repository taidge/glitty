//! Terminal grid renderer. Only cache misses require software glyph coverage.
//! The GPU blends and presents clipped instances in document paint order.
use super::damage::{Damage, Frames};
use anyrender::{
    ImageRenderer, Paint, PaintScene,
    recording::{GlyphRunCommand, RenderCommand as Cmd},
};
use anyrender_vello_cpu::VelloCpuImageRenderer as Raster;
use kurbo::{Affine, Rect, Shape};
use rustc_hash::FxHashMap;
use wgpu::{Device, Queue, Texture, TextureUsages};
use wgpu_context::SurfaceRenderer;

pub(super) const SIDE: u32 = 640;
#[cfg(test)]
thread_local! {
    static COUNTS:std::cell::Cell<[usize;5]>=const{std::cell::Cell::new([0;5])};
}
#[cfg(test)]
fn count(index: usize) {
    let mut values = COUNTS.get();
    values[index] += 1;
    COUNTS.set(values);
}
#[cfg(test)]
pub(super) fn report() {
    let [hits, misses, clears, fallbacks, evictions] = COUNTS.get();
    println!("GLITTY_ATLAS {hits} {misses} {clears} {fallbacks} {evictions}");
}

const SOLID: i32 = i32::MAX;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Quad {
    bounds: [f32; 4],
    offset: [i32; 2],
    color: [u8; 4],
}

#[derive(Clone, Copy)]
struct Tile {
    shelf: usize,
    uv: [u32; 2],
    size: [u32; 2],
    bearing: [i32; 2],
    colored: bool,
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    face: u64,
    index: u32,
    id: u32,
    size: u32,
    scale: u64,
    phase: [u32; 2],
    hint: bool,
    weight: [u64; 2],
}

pub(super) trait Upload {
    fn write(&self, origin: [u32; 2], size: [u32; 2], bytes: &[u8]);
}

struct WgpuUpload<'a>(&'a Queue, &'a Texture);
impl Upload for WgpuUpload<'_> {
    fn write(&self, [x, y]: [u32; 2], [width, height]: [u32; 2], bytes: &[u8]) {
        let mut dst = self.1.as_image_copy();
        dst.origin = wgpu::Origin3d { x, y, z: 0 };
        self.0.write_texture(
            dst,
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
}

// A shelf is the eviction unit. Tiles never move, and a shelf used by
// the batch under construction cannot be recycled until its submission.
#[derive(Debug)]
struct Shelf {
    top: u32,
    height: u32,
    next: u32,
    used: u64,
}

struct Atlas {
    packed: Vec<u8>,
    glyphs: FxHashMap<Key, Tile>,
    decorations: Vec<(Vec<Cmd>, Tile)>,
    shelves: Vec<Shelf>,
    epoch: u64,
    y: u32,
    raster: Raster,
    side: u32,
    pixels: Vec<u8>,
}

pub(super) fn texture(
    device: &Device,
    label: &str,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn upload(
    queue: &Queue,
    target: &Texture,
    [x, y]: [u32; 2],
    [w, h]: [u32; 2],
    stride: u32,
    bytes: &[u8],
) {
    let mut dst = target.as_image_copy();
    dst.origin = wgpu::Origin3d { x, y, z: 0 };
    queue.write_texture(
        dst,
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride * 4),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

#[derive(Debug)]
enum Miss {
    Full,
    Complex,
}
type Plan<T> = Result<T, Miss>;

impl Atlas {
    fn new() -> Self {
        Self {
            packed: Vec::new(),
            glyphs: Default::default(),
            decorations: Vec::new(),
            shelves: Vec::new(),
            epoch: 1,
            y: 0,
            raster: Raster::new(64, 64),
            side: 64,
            pixels: vec![0; 64 * 64 * 4],
        }
    }
    fn clear(&mut self) {
        #[cfg(test)]
        count(2);
        self.glyphs.clear();
        self.decorations.clear();
        self.shelves.clear();
        self.y = 0;
    }
    fn touch(&mut self, tile: Tile) {
        if tile.size[0] != 0 {
            self.shelves[tile.shelf].used = self.epoch;
        }
    }
    fn reserve(&mut self, w: u32, h: u32) -> Plan<(usize, [u32; 2])> {
        // Best fit limits vertical waste and keeps tall toolbar decorations
        // separate from 12-20 px CJK glyphs, even on a mixed-font line.
        // A 16px ideograph can occupy 17 rows with fractional positioning.
        // Keep both heights interchangeable to avoid stranding taller glyphs.
        let height = match h {
            13..=17 => 17,
            _ => h.next_multiple_of(4),
        };
        let fit = self
            .shelves
            .iter()
            .enumerate()
            .filter(|(_, s)| s.next + w <= SIDE && s.height >= h && s.height <= height)
            .min_by_key(|(_, s)| (s.height, SIDE - s.next))
            .map(|(i, _)| i);
        let index = if let Some(i) = fit {
            i
        } else if self.y + height <= SIDE {
            self.shelves.push(Shelf {
                top: self.y,
                height,
                next: 0,
                used: 0,
            });
            self.y += height;
            self.shelves.len() - 1
        } else if let Some((i, _)) = self
            .shelves
            .iter()
            .enumerate()
            .filter(|(_, s)| s.next + w <= SIDE && s.height >= h && s.used == self.epoch)
            .min_by_key(|(_, s)| s.height)
        {
            // Reuse spare space on an already pinned shelf before evicting.
            i
        } else {
            let (i, old) = self
                .shelves
                .iter_mut()
                .enumerate()
                .filter(|(_, s)| s.used != self.epoch && s.height >= h)
                .min_by_key(|(_, s)| (s.height, s.used))
                .ok_or(Miss::Full)?;
            self.glyphs.retain(|_, tile| tile.shelf != i);
            self.decorations.retain(|(_, tile)| tile.shelf != i);
            old.next = 0;
            #[cfg(test)]
            count(4);
            i
        };
        let s = &mut self.shelves[index];
        let uv = [s.next, s.top];
        s.next += w;
        s.used = self.epoch;
        Ok((index, uv))
    }
    // Compact the nonempty coverage, including overhangs. There is no
    // sampling border: the shader reads individual texels at integer offsets.
    fn insert(&mut self, queue: &dyn Upload, origin: [i32; 2], mut colored: bool) -> Plan<Tile> {
        let n = self.side;
        let (mut l, mut t, mut r, mut b) = (n, n, 0, 0);
        for (i, pixel) in self.pixels.as_chunks::<4>().0.iter().enumerate() {
            if pixel[3] == 0 {
                continue;
            }
            colored |= pixel[..3].iter().any(|v| v.abs_diff(pixel[3]) > 1);
            let (x, y) = (i as u32 % n, i as u32 / n);
            l = l.min(x);
            t = t.min(y);
            r = r.max(x + 1);
            b = b.max(y + 1);
        }
        if r == 0 {
            return Ok(Tile {
                shelf: usize::MAX,
                uv: [0; 2],
                size: [0; 2],
                bearing: [0; 2],
                colored: false,
            });
        }
        if l == 0 || t == 0 || r == n || b == n {
            return Err(Miss::Complex);
        }
        let (w, h) = (r - l, b - t);
        let factor = if colored { 2 } else { 1 };
        let (pw, ph) = (w * factor, h * factor);
        if pw > SIDE || ph > SIDE {
            return Err(Miss::Complex);
        }
        let (shelf, uv) = self.reserve(pw, ph)?;
        let tile = Tile {
            shelf,
            uv,
            size: [w, h],
            bearing: [l as i32 - origin[0], t as i32 - origin[1]],
            colored,
        };
        self.packed.resize((pw * ph) as usize, 0);
        for y in 0..h {
            let start = ((t + y) * n + l) as usize;
            for (x, rgba) in self.pixels.as_chunks::<4>().0[start..start + w as usize]
                .iter()
                .enumerate()
            {
                let i = ((y * pw) as usize + x) * factor as usize;
                if colored {
                    // Preserve color glyphs and chrome in 2x2 R8 blocks.
                    let j = i + pw as usize;
                    self.packed[i..i + 2].copy_from_slice(&rgba[..2]);
                    self.packed[j..j + 2].copy_from_slice(&rgba[2..]);
                } else {
                    self.packed[i] = rgba[3];
                }
            }
        }
        queue.write(tile.uv, [pw, ph], &self.packed);

        Ok(tile)
    }

    fn scratch(&mut self, n: u32) -> Plan<()> {
        if n > SIDE {
            return Err(Miss::Complex);
        }
        if n.next_power_of_two().max(32) != self.side {
            self.side = n.next_power_of_two().max(32);
            self.raster.resize(self.side, self.side);
            self.pixels = vec![0; (self.side * self.side * 4) as usize];
        }
        self.raster.reset();
        self.pixels.fill(0);
        Ok(())
    }

    fn glyph(
        &mut self,
        q: &dyn Upload,
        g: &GlyphRunCommand,
        id: u32,
        phase: [f32; 2],
        scale: f64,
    ) -> Plan<Tile> {
        let Paint::Solid(_) = g.brush else {
            return Err(Miss::Complex);
        };
        if g.glyph_transform.is_some()
            || g.normalized_coords.iter().any(|v| *v != 0)
            || !matches!(g.style, peniko::Style::Fill(peniko::Fill::NonZero))
        {
            return Err(Miss::Complex);
        }
        let key = Key {
            face: g.font_data.data.id(),
            index: g.font_data.index,
            id,
            size: g.font_size.to_bits(),
            scale: scale.to_bits(),
            phase: phase.map(f32::to_bits),
            hint: g.hint,
            weight: [g.embolden.x.to_bits(), g.embolden.y.to_bits()],
        };
        if let Some(tile) = self.glyphs.get(&key) {
            #[cfg(test)]
            count(0);
            let tile = *tile;
            self.touch(tile);
            return Ok(tile);
        }
        #[cfg(test)]
        count(1);
        if self.glyphs.len() >= 4096 {
            return Err(Miss::Full);
        }
        // A large decoration must never inflate the cost of future glyphs.
        // Put a normal em square inside a 32px tile. Keep the same
        // fractional origin. Retry oversized bearings on a centered canvas.
        let em = f64::from(g.font_size) * scale;
        let mut small = em <= 16.;
        let tile = loop {
            self.scratch(if small { 32 } else { (em * 3.5).ceil() as u32 })?;
            let origin = if small {
                [8, 21]
            } else {
                [(self.side / 2) as i32; 2]
            };
            let tx = Affine::translate((
                f64::from(origin[0]) + f64::from(phase[0]),
                f64::from(origin[1]) + f64::from(phase[1]),
            )) * Affine::scale(scale);
            self.raster.render(
                |canvas| {
                    canvas.draw_glyphs(
                        &g.font_data,
                        g.font_size,
                        g.hint,
                        &g.normalized_coords,
                        g.embolden,
                        &g.style,
                        Paint::Solid(peniko::Color::WHITE).as_ref(),
                        g.brush_alpha,
                        tx,
                        None,
                        std::iter::once(anyrender::Glyph { id, x: 0., y: 0. }),
                    )
                },
                &mut self.pixels,
            );
            match self.insert(q, origin, false) {
                Ok(t) if small && t.size[0] == 0 => (),
                Err(Miss::Complex) if small => (),
                result => break result?,
            }
            small = false;
        };
        self.glyphs.insert(key, tile);
        Ok(tile)
    }

    fn decoration(&mut self, q: &dyn Upload, cmd: &[Cmd], rect: Rect) -> Plan<Tile> {
        if let Some((_, tile)) = self.decorations.iter().find(|(c, _)| c == cmd) {
            let tile = *tile;
            self.touch(tile);
            return Ok(tile);
        }
        if self.decorations.len() >= 64 {
            return Err(Miss::Full);
        }
        let (x, y) = (rect.x0.floor() as i32 - 2, rect.y0.floor() as i32 - 2);
        self.scratch((rect.width().max(rect.height()).ceil() + 6.) as u32)?;
        self.raster.render(
            |s| {
                s.append_scene(
                    anyrender::Scene {
                        commands: cmd.to_vec(),
                        ..Default::default()
                    },
                    Affine::translate((-f64::from(x), -f64::from(y))),
                )
            },
            &mut self.pixels,
        );
        let tile = self.insert(q, [-x, -y], true)?;
        self.decorations.push((cmd.to_vec(), tile));
        Ok(tile)
    }
}

pub(super) struct Grid {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    texture: Texture,
    group: wgpu::BindGroup,
    batch: Batch,
}

pub(super) struct Batch {
    instances: Vec<Quad>,
    atlas: Atlas,
    clips: Vec<Rect>,
    scale: [f32; 2],
}

fn buffer(device: &Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Grid instances"),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn rectangle(path: &kurbo::BezPath) -> bool {
    use kurbo::PathEl::*;
    // CSS borders can have four zero-radius cubic segments.
    let mut corners = [kurbo::Point::ZERO; 4];
    let mut n = 0;
    for el in path.elements() {
        match *el {
            MoveTo(p) if n == 0 => {
                corners[0] = p;
                n = 1;
            }
            LineTo(p) if n > 0 && n < 4 => {
                corners[n] = p;
                n += 1;
            }
            CurveTo(p, q, r) if n > 0 && p == q && q == r && r == corners[n - 1] => {}
            LineTo(p) if n == 4 && p == corners[0] => {}
            ClosePath if n == 4 => {}
            _ => return false,
        }
    }
    if n != 4 {
        return false;
    }
    let [a, b, c, d] = corners;
    (a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x)
        || (a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y)
}

impl Batch {
    pub fn new() -> Self {
        Self {
            instances: Vec::new(),
            atlas: Atlas::new(),
            clips: Vec::new(),
            scale: [0.; 2],
        }
    }

    #[cfg(test)]
    pub fn simulate_full_atlas(&mut self) {
        // Make the first nonempty tile of the next frame exceed the shelf.
        self.atlas.clear();
        self.atlas.y = SIDE;
    }

    fn emit(&mut self, rect: Rect, offset: [i32; 2], color: [u8; 4]) {
        let r = rect.intersect(*self.clips.last().unwrap());
        if r.is_zero_area() {
            return;
        }
        let [sx, sy] = self.scale;
        let bounds = [
            r.x0 as f32 * sx - 1.,
            1. - r.y0 as f32 * sy,
            r.x1 as f32 * sx - 1.,
            1. - r.y1 as f32 * sy,
        ];
        self.instances.push(Quad {
            bounds,
            offset,
            color,
        });
    }
    fn tile(&mut self, t: Tile, origin: [i32; 2], ink: [u8; 4]) {
        if t.size[0] == 0 {
            return;
        }
        let x = origin[0] + t.bearing[0];
        let y = origin[1] + t.bearing[1];
        let r = Rect::new(
            x as f64,
            y as f64,
            x as f64 + t.size[0] as f64,
            y as f64 + t.size[1] as f64,
        );
        let factor = if t.colored { 2 } else { 1 };
        self.emit(
            r,
            [t.uv[0] as i32 - x * factor, t.uv[1] as i32 - y * factor],
            if t.colored { [0; 4] } else { ink },
        );
    }
    fn strip(
        &mut self,
        q: &dyn Upload,
        frames: &mut Frames,
        w: u32,
        rows: std::ops::Range<u32>,
    ) -> Plan<()> {
        self.clips.clear();
        self.clips
            .push(Rect::new(0., rows.start as f64, w as f64, rows.end as f64));
        let mut commands = frames.visible(Some(&rows));
        while let Some(cmd) = commands.next() {
            match cmd {
                Cmd::PushClipLayer(c) => {
                    let r = c.transform.transform_rect_bbox(c.clip.bounding_box());
                    let [_, xy, yx, ..] = c.transform.as_coeffs();
                    if xy == 0. && yx == 0. && rectangle(&c.clip) {
                        self.clips.push(self.clips.last().unwrap().intersect(r));
                    } else {
                        // Cache the complete clipped label, preserving the exact
                        // rounded corners and the original nested paint order.
                        let mut layer = vec![cmd.clone()];
                        let mut depth = 1;
                        for child in commands.by_ref() {
                            match child {
                                Cmd::PushClipLayer(_) | Cmd::PushLayer(_) => depth += 1,
                                Cmd::PopLayer => depth -= 1,
                                _ => {}
                            }
                            layer.push(child.clone());
                            if depth == 0 {
                                break;
                            }
                        }
                        if depth != 0 {
                            return Err(Miss::Complex);
                        }
                        if !r.intersect(*self.clips.last().unwrap()).is_zero_area() {
                            let tile = self.atlas.decoration(q, &layer, r)?;
                            self.tile(tile, [0; 2], [0; 4]);
                        }
                    }
                }
                Cmd::PopLayer if self.clips.len() > 1 => {
                    self.clips.pop();
                }
                Cmd::Fill(c) => {
                    let r = c.transform.transform_rect_bbox(c.shape.bounding_box());
                    let [_, xy, yx, ..] = c.transform.as_coeffs();
                    if let Paint::Solid(color) = c.brush
                        && xy == 0.
                        && yx == 0.
                        && rectangle(&c.shape)
                    {
                        self.emit(r, [SOLID, 0], color.to_rgba8().to_u8_array());
                    } else {
                        let tile = self.atlas.decoration(q, std::slice::from_ref(cmd), r)?;
                        self.tile(tile, [0; 2], [0; 4]);
                    }
                }
                Cmd::Stroke(c) if rectangle(&c.shape) && c.style.dash_pattern.is_empty() => {
                    let Paint::Solid(color) = c.brush else {
                        return Err(Miss::Complex);
                    };
                    let color = color.to_rgba8().to_u8_array();
                    let [sx, xy, yx, sy, ..] = c.transform.as_coeffs();
                    if xy != 0. || yx != 0. || sx != sy {
                        return Err(Miss::Complex);
                    }
                    let r = c.transform.transform_rect_bbox(c.shape.bounding_box());
                    let pad = sx * c.style.width * 0.5;
                    let outer = r.inflate(pad, pad);
                    let inner = r.inflate(-pad, -pad);
                    for side in [
                        Rect::new(outer.x0, outer.y0, outer.x1, inner.y0),
                        Rect::new(outer.x0, inner.y1, outer.x1, outer.y1),
                        Rect::new(outer.x0, inner.y0, inner.x0, inner.y1),
                        Rect::new(inner.x1, inner.y0, outer.x1, inner.y1),
                    ] {
                        self.emit(side, [SOLID, 0], color);
                    }
                }
                Cmd::GlyphRun(g) => {
                    let [sx, xy, yx, sy, dx, dy] = g.transform.as_coeffs();
                    if xy != 0. || yx != 0. || sx != sy || sx <= 0. || g.brush_alpha != 1. {
                        return Err(Miss::Complex);
                    }
                    let Paint::Solid(ink) = g.brush else {
                        return Err(Miss::Complex);
                    };
                    let ink = ink.to_rgba8().to_u8_array();
                    if ink[3] == 0 {
                        continue;
                    }
                    for p in &g.glyphs {
                        let pos = [dx + sx * f64::from(p.x), dy + sy * f64::from(p.y)];
                        let origin = pos.map(|v| v.floor() as i32);
                        let phase = pos.map(|v| (v - v.floor()) as f32);
                        let t = self.atlas.glyph(q, g, p.id, phase, sx)?;
                        self.tile(t, origin, ink);
                    }
                }
                _ => return Err(Miss::Complex),
            }
        }
        Ok(())
    }
    fn prepare(
        &mut self,
        q: &dyn Upload,
        frames: &mut Frames,
        [w, h]: [u32; 2],
        damage: &Damage,
        edge: Option<u32>,
    ) -> Plan<()> {
        self.scale = [2. / w as f32, 2. / h as f32];
        self.instances.clear();
        if let Some(e) = edge {
            self.strip(q, frames, w, 0..e)?;
            self.strip(q, frames, w, h - e..h)?;
        } else {
            let rows = match damage {
                Damage::Rows(r) => r.clone(),
                _ => 0..h,
            };
            self.strip(q, frames, w, rows)?;
        }
        Ok(())
    }
    pub fn build(
        &mut self,
        q: &dyn Upload,
        frames: &mut Frames,
        size: [u32; 2],
        damage: &Damage,
        edge: Option<u32>,
    ) -> Option<&[Quad]> {
        self.atlas.epoch += 1;
        let mut plan = self.prepare(q, frames, size, damage, edge);
        if matches!(plan, Err(Miss::Full)) {
            // Rebuild the entire batch so no submitted UV refers to a recycled tile.
            self.atlas.clear();
            plan = self.prepare(q, frames, size, damage, edge);
        }
        #[cfg(test)]
        if plan.is_err() {
            count(3);
        }
        plan.ok().map(|()| self.instances.as_slice())
    }
}

impl Grid {
    #[cfg(test)]
    pub fn simulate_full_atlas(&mut self) {
        self.batch.simulate_full_atlas();
    }
    pub fn new(device: &Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("grid.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Glitty terminal"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("quad"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Quad>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0=>Float32x4,1=>Sint32x2,2=>Unorm8x4],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("shade"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let texture = texture(
            device,
            "Glitty glyphs",
            SIDE,
            SIDE,
            wgpu::TextureFormat::R8Unorm,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Grid atlas"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &texture.create_view(&Default::default()),
                ),
            }],
        });
        Self {
            pipeline,
            texture,
            group,
            buffer: buffer(device, 32768),
            batch: Batch::new(),
        }
    }

    fn prepare(
        &mut self,
        s: &SurfaceRenderer<'_>,
        frames: &mut Frames,
        damage: &Damage,
        edge: Option<u32>,
    ) -> Option<()> {
        let quads = self.batch.build(
            &WgpuUpload(s.queue(), &self.texture),
            frames,
            [s.config.width, s.config.height],
            damage,
            edge,
        )?;
        let bytes = bytemuck::cast_slice(quads);
        let len = bytes.len() as u64;
        if len > self.buffer.size() {
            self.buffer = buffer(s.device(), len.next_power_of_two());
        }
        if len > 0 {
            s.queue().write_buffer(&self.buffer, 0, bytes);
        }
        Some(())
    }

    fn draw(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, clear: bool) {
        let load = if clear {
            wgpu::LoadOp::Clear(wgpu::Color::BLACK)
        } else {
            wgpu::LoadOp::Load
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        pass.draw(0..4, 0..self.batch.instances.len() as u32);
    }

    pub fn paint(
        &mut self,
        s: &SurfaceRenderer<'_>,
        frames: &mut Frames,
        damage: Damage,
        retained: Option<&wgpu::TextureView>,
        view: &wgpu::TextureView,
    ) -> bool {
        let (w, h) = (s.config.width, s.config.height);
        let mut encoder = s.device().create_command_encoder(&Default::default());
        let direct = retained.is_none();
        let retained = retained.unwrap_or(view);
        let mut src = retained.texture();
        let mut dst = view.texture();
        if damage != Damage::Unchanged {
            let shift = if !direct
                && damage == Damage::Full
                && s.config.usage.contains(TextureUsages::COPY_SRC)
            {
                frames.scroll(h)
            } else {
                None
            };
            let edge = shift.map(|(e, _)| e);
            if self.prepare(s, frames, &damage, edge).is_none() {
                // Uncommon effects or a working set larger than the atlas. Use
                // a transient raster instead of retaining a second framebuffer.
                if direct || u64::from(w) * u64::from(h) > 16 * 1024 * 1024 {
                    return false;
                }
                let mut pixels = vec![0; (w * h * 4) as usize];
                Raster::new(w, h).render(
                    |canvas| canvas.append_scene(frames.current.clone(), Affine::IDENTITY),
                    &mut pixels,
                );
                if s.config.format == wgpu::TextureFormat::Bgra8Unorm {
                    for p in pixels.as_chunks_mut::<4>().0 {
                        p.swap(0, 2);
                    }
                }
                upload(s.queue(), src, [0, 0], [w, h], w, &pixels);
                // Never mix two rasterizers in the same retained frame.
                frames.invalidate();
            } else {
                #[cfg(test)]
                {
                    frames.grid += 1;
                }
                if let Some((e, dy)) = shift {
                    // Copy between distinct textures. The swapchain doubles as
                    // the scroll destination, so no scratch texture is needed.
                    let mut from = src.as_image_copy();
                    from.origin.y = e + dy;
                    let mut to = dst.as_image_copy();
                    to.origin.y = e;
                    encoder.copy_texture_to_texture(
                        from,
                        to,
                        wgpu::Extent3d {
                            width: w,
                            height: h - 2 * e,
                            depth_or_array_layers: 1,
                        },
                    );
                    self.draw(&mut encoder, view, false);
                    std::mem::swap(&mut src, &mut dst);
                    #[cfg(test)]
                    {
                        frames.scrolls += 1;
                    }
                } else {
                    self.draw(&mut encoder, retained, damage == Damage::Full);
                    #[cfg(test)]
                    if matches!(damage, Damage::Rows(_)) {
                        frames.partial += 1;
                    }
                }
            }
        }
        if !direct {
            encoder.copy_texture_to_texture(src.as_image_copy(), dst.as_image_copy(), src.size());
        }
        s.queue().submit([encoder.finish()]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighboring_ideograph_heights_use_the_same_shelf() {
        let mut a = Atlas::new();
        let (shelf, _) = a.reserve(16, 16).unwrap();
        assert_eq!(a.reserve(16, 17).unwrap(), (shelf, [16, 0]));
        assert_eq!(a.y, 17);
    }

    #[test]
    fn eviction_respects_the_entire_pending_batch() {
        let mut a = Atlas::new();
        let (first, uv) = a.reserve(SIDE, SIDE / 2).unwrap();
        let second = a.reserve(SIDE, SIDE / 2).unwrap();
        assert!(matches!(a.reserve(1, 1), Err(Miss::Full)));
        a.epoch += 1;
        a.touch(Tile {
            shelf: first,
            uv,
            size: [SIDE, SIDE / 2],
            bearing: [0; 2],
            colored: false,
        });
        assert_eq!(a.reserve(SIDE, SIDE / 2).unwrap(), second);
        assert!(matches!(a.reserve(1, 1), Err(Miss::Full)));
    }

    #[test]
    fn masks_use_one_byte_and_colors_keep_all_channels() {
        use std::cell::RefCell;
        #[derive(Default)]
        struct Recorder(RefCell<Vec<u8>>);
        impl Upload for Recorder {
            fn write(&self, _: [u32; 2], size: [u32; 2], bytes: &[u8]) {
                assert_eq!(size[0] * size[1], bytes.len() as u32);
                self.0.replace(bytes.to_vec());
            }
        }
        let dest = Recorder::default();
        let mut atlas = Atlas::new();
        let offset = (atlas.side as usize + 1) * 4;
        atlas.pixels[offset..offset + 8].copy_from_slice(&[42, 42, 42, 42, 100, 100, 100, 100]);
        let tile = atlas.insert(&dest, [1, 1], false).unwrap();
        assert!(!tile.colored);
        assert_eq!(*dest.0.borrow(), [42, 100]);
        atlas.pixels[offset..offset + 4].copy_from_slice(&[1, 2, 3, 42]);
        let tile = atlas.insert(&dest, [1, 1], false).unwrap();
        assert!(tile.colored);
        assert_eq!(*dest.0.borrow(), [1, 2, 100, 100, 3, 42, 100, 100]);
    }

    #[test]
    fn rounded_or_skewed_paths_must_not_become_boxes() {
        let rect = Rect::new(2., 3., 12., 23.);
        assert!(rectangle(&rect.to_path(0.1)));
        assert!(!rectangle(&rect.to_rounded_rect(2.).to_path(0.1)));
        assert!(!rectangle(&(Affine::rotate(0.15) * rect.to_path(0.1))));
        let mut css = kurbo::BezPath::new();
        css.move_to((2., 3.));
        for point in [(12., 3.), (12., 23.), (2., 23.)] {
            css.line_to(point);
            css.curve_to(point, point, point);
        }
        css.close_path();
        assert!(rectangle(&css));
    }
}
