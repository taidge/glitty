//! Only one window surface is live. GPU failures never replace a PTY or a tab.
use super::damage::{Damage, Frames};
use crate::Result;
use anyrender::{ImageRenderer, PaintScene, recording::RenderCommand as Cmd};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use kurbo::Affine;

use super::grid::{self, Grid};
use super::rows::Document as Renderer;
use std::{
    num::NonZeroU32,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tao::window::Window;
use wgpu_context::{DeviceHandle, SurfaceRenderer, SurfaceRendererConfiguration};

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
thread_local! {
    static CACHE:RefCell<Weak<Resources>>=const{RefCell::new(Weak::new())};
}

struct Resources {
    handle: DeviceHandle,
    backends: wgpu::Backends,
    format: wgpu::TextureFormat,
    grid: RefCell<Grid>,
    failed: Arc<AtomicBool>,
}

pub(super) struct Gpu {
    surface: SurfaceRenderer<'static>,
    resources: Rc<Resources>,
    frames: Frames,
    retained: Option<wgpu::TextureView>,
    name: String,
    failed: Arc<AtomicBool>,
    limit: u32,
    #[cfg(test)]
    pixels: Vec<u8>,
}

impl Gpu {
    fn new(window: Arc<Window>) -> Result<Self> {
        if let Some(mask) = wgpu::Backends::from_env() {
            return Self::open(window, mask);
        }
        // A single API avoids loading the other driver stacks on Windows.
        #[cfg(windows)]
        {
            if let Ok(Ok(renderer)) = catch_unwind(AssertUnwindSafe(|| {
                Self::open(window.clone(), wgpu::Backends::VULKAN)
            })) {
                return Ok(renderer);
            }
            Self::open(window, wgpu::Backends::DX12)
        }
        #[cfg(not(windows))]
        Self::open(window, wgpu::Backends::all())
    }
    fn open(window: Arc<Window>, backends: wgpu::Backends) -> Result<Self> {
        let size = window.inner_size();
        let (width, height) = (size.width.max(1), size.height.max(1));
        let cached = CACHE
            .with(|slot| slot.borrow().upgrade())
            .filter(|r| r.backends == backends && !r.failed.load(Ordering::Acquire));
        #[cfg(test)]
        let cached = cached.filter(|_| std::env::var_os("GLITTY_ISOLATE").is_none());
        let instance = if let Some(resources) = &cached {
            resources.handle.instance.clone()
        } else {
            let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
            descriptor.backends = backends;
            wgpu::Instance::new(descriptor)
        };
        let raw = instance.create_surface(window)?;
        let cached = cached.filter(|r| {
            r.handle.adapter.is_surface_supported(&raw)
                && raw
                    .get_capabilities(&r.handle.adapter)
                    .formats
                    .contains(&r.format)
        });
        let handle = if let Some(resources) = &cached {
            resources.handle.clone()
        } else {
            let adapter = pollster::block_on(wgpu::util::initialize_adapter_from_env_or_default(
                &instance,
                Some(&raw),
            ))?;
            let info = adapter.get_info();
            if info.device_type == wgpu::DeviceType::Cpu {
                return Err(format!("Software adapter: {}", info.name).into());
            }
            let (device, queue) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    memory_hints: wgpu::MemoryHints::Manual {
                        suballocated_device_memory_block_size: (1 << 20)..(4 << 20),
                    },
                    ..Default::default()
                }))?;
            DeviceHandle {
                instance,
                adapter,
                device,
                queue,
            }
        };
        use wgpu::TextureUsages as Usage;
        let usage = Usage::RENDER_ATTACHMENT
            | (raw.get_capabilities(&handle.adapter).usages & (Usage::COPY_SRC | Usage::COPY_DST));
        let surface = SurfaceRenderer::new(
            raw,
            SurfaceRendererConfiguration {
                usage,
                formats: cached.as_ref().map_or_else(
                    || {
                        vec![
                            wgpu::TextureFormat::Bgra8Unorm,
                            wgpu::TextureFormat::Rgba8Unorm,
                        ]
                    },
                    |r| vec![r.format],
                ),
                width,
                height,
                // Keep PTY processing independent of slow remote displays. Allow
                // the driver to fall back to FIFO when required by the surface.
                present_mode: wgpu::PresentMode::AutoNoVsync,
                desired_maximum_frame_latency: 1,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: vec![],
            },
            None,
            handle,
        )?;
        let handle = &surface.device_handle;
        let info = handle.adapter.get_info();
        let name = format!("{} · {:?}", info.name, info.backend);
        let resources = cached.unwrap_or_else(|| {
            let failed = Arc::new(AtomicBool::new(false));
            let lost = failed.clone();
            handle.device.set_device_lost_callback(move |_, why| {
                eprintln!("Glitty GPU lost: {why}");
                lost.store(true, Ordering::Release);
            });
            let error = failed.clone();
            handle.device.on_uncaptured_error(Arc::new(move |err| {
                eprintln!("Glitty GPU error: {err}");
                error.store(true, Ordering::Release);
            }));
            let resources = Rc::new(Resources {
                handle: handle.clone(),
                backends,
                format: surface.config.format,
                grid: RefCell::new(Grid::new(surface.device(), surface.config.format)),
                failed,
            });
            CACHE.with(|c| *c.borrow_mut() = Rc::downgrade(&resources));
            resources
        });
        let failed = resources.failed.clone();
        let limit = handle
            .device
            .limits()
            .max_texture_dimension_2d
            .min(u16::MAX.into());
        if width > limit || height > limit {
            return Err("GPU texture limit exceeded".into());
        }

        Ok(Self {
            surface,
            resources,
            frames: Default::default(),
            retained: None,
            name,
            failed,
            limit,
            #[cfg(test)]
            pixels: Vec::new(),
        })
    }
    fn paint(&mut self, doc: &Renderer, w: u32, h: u32) -> bool {
        if self.failed.load(Ordering::Acquire) || w > self.limit || h > self.limit {
            return false;
        }
        let surface = &mut self.surface;
        if (w, h) != (surface.config.width, surface.config.height) {
            surface.resize(w, h);
            self.retained = None;
        }
        let Ok(view) = surface.target_texture_view() else {
            // A temporarily occluded or timed-out surface can recover on redraw.
            return !self.failed.load(Ordering::Acquire);
        };
        let mut damage = self.frames.record(doc);
        if !surface.config.usage.contains(wgpu::TextureUsages::COPY_DST) {
            // Some presentation surfaces only support render attachments.
            damage = Damage::Full;
        } else {
            self.retained.get_or_insert_with(|| {
                damage = Damage::Full;
                use wgpu::TextureUsages as Usage;
                grid::texture(
                    surface.device(),
                    "Glitty retained frame",
                    w,
                    h,
                    surface.config.format,
                    Usage::RENDER_ATTACHMENT | Usage::COPY_SRC | Usage::COPY_DST,
                )
                .create_view(&Default::default())
            });
        }
        if !self.resources.grid.borrow_mut().paint(
            surface,
            &mut self.frames,
            damage,
            self.retained.as_ref(),
            &view,
        ) {
            return false;
        }
        #[cfg(test)]
        if std::env::var_os("GLITTY_TEST_GPU_FAILOVER").is_some()
            || std::env::var_os("GLITTY_CHECK_GPU_SCROLL").is_some()
        {
            self.pixels = capture(surface, view.texture());
        }
        drop(view);
        // Submission is asynchronous. Only the bounded swapchain should
        // provide backpressure, never an unconditional device-wide wait.
        surface.maybe_blit_and_present().is_ok()
            && surface.device().poll(wgpu::PollType::Poll).is_ok()
            && !self.failed.load(Ordering::Acquire)
    }
}

pub(super) struct Cpu {
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    frames: Frames,
    size: (u32, u32),
    raster: Option<VelloCpuImageRenderer>,
    patch: Option<(u32, VelloCpuImageRenderer)>,
    rgba: Vec<u8>,
    fallback: bool,
}
impl Cpu {
    fn draw(&mut self, rows: std::ops::Range<u32>) {
        let (width, height) = self.size;
        let len = rows.end - rows.start;
        let painter = if len == height {
            self.raster.as_mut().unwrap()
        } else {
            let (prev, patch) = self
                .patch
                .get_or_insert_with(|| (len, VelloCpuImageRenderer::new(width, len)));
            if *prev != len {
                patch.resize(width, len);
                *prev = len;
            }
            patch
        };
        let span = |y: u32| (y * width * 4) as usize;
        let pixels = &mut self.rgba[span(rows.start)..span(rows.end)];
        pixels.fill(0);
        let shift = Affine::translate((0., -f64::from(rows.start)));
        let region = (rows != (0..height)).then_some(&rows);
        painter.reset();
        painter.render(
            |canvas| {
                for cmd in self.frames.visible(region) {
                    match cmd {
                        Cmd::GlyphRun(g) => canvas.draw_glyphs(
                            &g.font_data,
                            g.font_size,
                            g.hint,
                            &g.normalized_coords,
                            g.embolden,
                            &g.style,
                            g.brush.as_ref(),
                            g.brush_alpha,
                            shift * g.transform,
                            g.glyph_transform,
                            g.glyphs.iter().copied(),
                        ),
                        Cmd::Fill(c) => canvas.fill(
                            c.fill,
                            shift * c.transform,
                            c.brush.as_ref(),
                            c.brush_transform,
                            &c.shape,
                        ),
                        Cmd::PushClipLayer(c) => {
                            canvas.push_clip_layer(c.fill, shift * c.transform, &c.clip)
                        }
                        Cmd::PopLayer => canvas.pop_layer(),
                        _ => canvas.append_scene(
                            anyrender::Scene {
                                commands: vec![cmd.clone()],
                                ..Default::default()
                            },
                            shift,
                        ),
                    }
                }
            },
            pixels,
        );
    }
}

pub(super) enum Output {
    Sleeping,
    Gpu(Box<Gpu>),
    #[cfg(glitty_d3d11)]
    Direct(Box<super::direct::Direct>),
    Cpu(Box<Cpu>),
}
impl Output {
    pub fn new(window: &Arc<Window>, gpu: bool) -> Result<Self> {
        if gpu {
            #[cfg(glitty_d3d11)]
            if std::env::var_os("WGPU_BACKEND").is_none() {
                match catch_unwind(AssertUnwindSafe(|| super::direct::Direct::new(window))) {
                    Ok(Ok(surface)) => return Ok(Self::Direct(Box::new(surface))),
                    Ok(Err(e)) => eprintln!("D3D11 initialization failed: {e}"),
                    Err(_) => eprintln!("D3D11 initialization failed"),
                }
            }
            // Recover from panics in GPU resource creation on unsupported drivers.
            match catch_unwind(AssertUnwindSafe(|| Gpu::new(window.clone()))) {
                Ok(Ok(renderer)) => return Ok(Self::Gpu(Box::new(renderer))),
                Ok(Err(e)) => eprintln!("Glitty GPU unavailable: {e}"),
                Err(_) => eprintln!("Glitty GPU initialization failed"),
            }
        }
        Self::cpu(window, gpu)
    }
    fn cpu(window: &Arc<Window>, fallback: bool) -> Result<Self> {
        let context = softbuffer::Context::new(window.clone())?;
        let surface = softbuffer::Surface::new(&context, window.clone())?;
        Ok(Self::Cpu(Box::new(Cpu {
            surface,
            frames: Frames::default(),
            size: (0, 0),
            raster: None,
            patch: None,
            rgba: Vec::new(),
            fallback,
        })))
    }
    pub fn accelerated(&self) -> bool {
        !matches!(self, Self::Sleeping | Self::Cpu(_))
    }
    pub fn adapter(&self) -> &str {
        match self {
            Self::Sleeping => "GPU (suspended)",
            #[cfg(glitty_d3d11)]
            Self::Direct(gpu) => &gpu.name,
            Self::Gpu(gpu) => &gpu.name,
            Self::Cpu(cpu) if cpu.fallback => "CPU (GPU unavailable)",
            Self::Cpu(_) => "CPU",
        }
    }
    pub fn label(&self) -> &str {
        match self {
            _ if self.accelerated() => "GPU",
            _ => self.adapter(),
        }
    }
    #[cfg(test)]
    pub fn frames(&mut self) -> &mut Frames {
        match self {
            Self::Sleeping => unreachable!(),
            #[cfg(glitty_d3d11)]
            Self::Direct(g) => &mut g.frames,
            Self::Gpu(g) => &mut g.frames,
            Self::Cpu(c) => &mut c.frames,
        }
    }
    #[cfg(test)]
    pub fn resource_id(&self) -> usize {
        match self {
            Self::Gpu(g) => Rc::as_ptr(&g.resources) as usize,
            #[cfg(glitty_d3d11)]
            Self::Direct(g) => g.resource_id(),
            _ => panic!("Expected a GPU surface"),
        }
    }
    #[cfg(test)]
    pub fn simulate_full_atlas(&mut self) {
        #[cfg(glitty_d3d11)]
        if let Self::Direct(g) = self {
            return g.simulate_full_atlas();
        }
        let Self::Gpu(gpu) = self else {
            panic!("a hardware GPU is required for this test")
        };
        gpu.resources.grid.borrow_mut().simulate_full_atlas();
        gpu.frames.invalidate();
    }
    #[cfg(test)]
    pub fn simulate_loss(&self) {
        #[cfg(glitty_d3d11)]
        if let Self::Direct(g) = self {
            return g.lost.set(true);
        }
        let Self::Gpu(gpu) = self else {
            panic!("a hardware GPU is required for this test")
        };
        gpu.failed.store(true, Ordering::Release);
    }
    #[cfg(test)]
    pub fn pixels(&self) -> &[u8] {
        match self {
            Self::Cpu(cpu) => &cpu.rgba,
            Self::Sleeping => unreachable!(),
            #[cfg(glitty_d3d11)]
            Self::Direct(g) => &g.pixels,
            Self::Gpu(gpu) => &gpu.pixels,
        }
    }
    pub fn present(&mut self, window: &Arc<Window>, doc: &Renderer) -> Result<bool> {
        if matches!(self, Self::Sleeping) {
            return Ok(false);
        }
        let frame = doc.frame_info();
        let (Some(w), Some(h)) = (NonZeroU32::new(frame.width), NonZeroU32::new(frame.height))
        else {
            return Ok(false);
        };
        let mut changed = false;
        #[cfg(glitty_d3d11)]
        if let Self::Direct(gpu) = self {
            #[cfg(test)]
            let before = gpu.frames.scrolls;
            match catch_unwind(AssertUnwindSafe(|| gpu.paint(doc, w.get(), h.get()))) {
                Ok(Ok(())) => {
                    #[cfg(test)]
                    if before != gpu.frames.scrolls
                        && std::env::var_os("GLITTY_CHECK_GPU_SCROLL").is_some()
                    {
                        let prior = std::mem::take(&mut gpu.pixels);
                        gpu.frames.invalidate();
                        gpu.paint(doc, w.get(), h.get())?;
                        assert!(prior == gpu.pixels, "D3D scroll differs from full redraw");
                        eprintln!("GPU scroll pixels matched");
                    }
                    return Ok(false);
                }
                Ok(Err(e)) => eprintln!("D3D11 output failed: {e}"),
                Err(_) => eprintln!("D3D11 rendering failed"),
            }
            *self = Self::Sleeping;
            *self = Self::cpu(window, true)?;
            changed = true;
        }
        if let Self::Gpu(gpu) = self {
            #[cfg(test)]
            let before = gpu.frames.scrolls;
            if catch_unwind(AssertUnwindSafe(|| gpu.paint(doc, w.get(), h.get()))).unwrap_or(false)
            {
                #[cfg(test)]
                if gpu.frames.scrolls != before
                    && std::env::var_os("GLITTY_CHECK_GPU_SCROLL").is_some()
                {
                    let previous = std::mem::take(&mut gpu.pixels);
                    gpu.frames.invalidate();
                    assert!(gpu.paint(doc, w.get(), h.get()));
                    assert_eq!(previous.len(), gpu.pixels.len());
                    let error = previous
                        .iter()
                        .zip(&gpu.pixels)
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap();
                    assert_eq!(error, 0, "GPU scroll differs from full redraw");
                    eprintln!("GPU scroll pixels matched");
                }
                return Ok(false);
            }
            gpu.surface.clear_surface_texture();
            *self = Self::cpu(window, true)?;
            changed = true;
        }
        let Self::Cpu(cpu) = self else { unreachable!() };
        let width = w.get();
        let height = h.get();
        let bytes = u64::from(width) * u64::from(height) * 4;
        if width > 65535 || height > 65535 || bytes > 64 * 1024 * 1024 {
            return Err("Native CPU render target too large".into());
        }
        let damage = cpu.frames.record(doc);
        let mut rows = 0..height;
        let resized = cpu.size != (width, height);
        if resized {
            cpu.size = (width, height);
            cpu.rgba = vec![0; bytes as usize];
            cpu.raster = Some(VelloCpuImageRenderer::new(width, height));
            cpu.patch = None;
        }
        match damage {
            Damage::Full => {
                if !resized && let Some((edge, dy)) = cpu.frames.scroll(height) {
                    #[cfg(test)]
                    {
                        cpu.frames.scrolls += 1;
                    }
                    let stride = width as usize * 4;
                    cpu.rgba.copy_within(
                        (edge + dy) as usize * stride..(height - edge + dy) as usize * stride,
                        edge as usize * stride,
                    );
                    cpu.draw(0..edge);
                    cpu.draw(height - edge..height);
                    #[cfg(test)]
                    if std::env::var_os("GLITTY_CHECK_SCROLL").is_some() {
                        let patch = cpu.rgba.clone();
                        cpu.draw(0..height);
                        // An integer translation can change coverage rounding by
                        // one level. Continue from the original reused pixels so
                        // the test includes the effects of successive scrolls.
                        let error = patch
                            .iter()
                            .zip(&cpu.rgba)
                            .map(|(a, b)| a.abs_diff(*b))
                            .max()
                            .unwrap();
                        assert!(error <= 1, "scroll pixels diverged by {error} levels");
                        cpu.rgba = patch;
                        eprintln!("scroll pixels matched");
                    }
                } else {
                    cpu.draw(0..height);
                }
            }
            Damage::Rows(strip) => {
                #[cfg(test)]
                {
                    cpu.frames.partial += 1;
                }
                cpu.draw(strip.clone());
                rows = strip;
            }
            Damage::Unchanged => {}
        }
        cpu.surface.resize(w, h)?;
        let mut dst = cpu.surface.buffer_mut()?;
        if dst.age() != 1 {
            rows = 0..height;
        }
        let span = (rows.start * width) as usize..(rows.end * width) as usize;
        for (pixel, rgba) in dst[span.clone()]
            .iter_mut()
            .zip(&cpu.rgba.as_chunks::<4>().0[span])
        {
            *pixel = u32::from_be_bytes([0, rgba[0], rgba[1], rgba[2]]);
        }
        dst.present_with_damage(&[softbuffer::Rect {
            x: 0,
            y: rows.start,
            width: w,
            height: NonZeroU32::new(rows.end - rows.start).unwrap(),
        }])?;
        Ok(changed)
    }
}

// Test only. No host readback in the release app or throughput benchmark.
#[cfg(test)]
fn capture(surface: &SurfaceRenderer<'_>, texture: &wgpu::Texture) -> Vec<u8> {
    let stride = (texture.width() * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = surface.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("PTY pixel test"),
        size: u64::from(stride) * u64::from(texture.height()),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = surface.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                bytes_per_row: Some(stride),
                ..Default::default()
            },
        },
        texture.size(),
    );
    surface.queue().submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
    surface
        .device()
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    let mut pixels: Vec<u8> = slice
        .get_mapped_range()
        .unwrap()
        .chunks_exact(stride as usize)
        .flat_map(|row| row[..texture.width() as usize * 4].iter().copied())
        .collect();
    buffer.unmap();
    if texture.format() == wgpu::TextureFormat::Bgra8Unorm {
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
    }
    pixels
}
