//! D3D11 terminal output. One immediate context on the Tao UI thread.
//! The weak slot keeps no device alive after the last surface sleeps.
use super::rows::Document as Renderer;
use super::{
    damage::{Damage, Frames},
    grid::{Batch, Quad, SIDE, Upload},
};
use crate::Result;
use anyrender::{ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer as Raster;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
use tao::{platform::windows::WindowExtWindows, window::Window};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::{Interface, s},
};

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const BAND: u32 = 96;
const STRIDE: u32 = std::mem::size_of::<Quad>() as u32;
type Shared = Rc<RefCell<Engine>>;
thread_local! {
    static DEVICE:RefCell<Weak<RefCell<Engine>>>=const{RefCell::new(Weak::new())};
}

struct Engine {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    factory: IDXGIFactory,
    name: String,
    batch: Batch,
    atlas: ID3D11Texture2D,
    vertices: Option<ID3D11Buffer>,
    capacity: u32,
    scratch: Option<(u32, ID3D11Texture2D)>,
}
pub(super) struct Direct {
    engine: Shared,
    swap: IDXGISwapChain,
    size: [u32; 2],
    pub name: String,
    pub frames: Frames,
    #[cfg(test)]
    pub pixels: Vec<u8>,
    #[cfg(test)]
    pub lost: std::cell::Cell<bool>,
}

fn desc(w: u32, h: u32, format: DXGI_FORMAT) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    }
}
fn texture(d: &ID3D11Device, desc: D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut out = None;
    // SAFETY: D3D initializes an owned texture and copies the descriptor.
    unsafe {
        d.CreateTexture2D(&desc, None, Some(&mut out))?;
    }
    Ok(out.unwrap())
}

struct Mask<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
impl Upload for Mask<'_> {
    fn write(&self, [x, y]: [u32; 2], [w, h]: [u32; 2], bytes: &[u8]) {
        assert!(
            w <= SIDE
                && h <= SIDE
                && x <= SIDE - w
                && y <= SIDE - h
                && bytes.len() == (w * h) as usize
        );
        let rect = D3D11_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + w,
            bottom: y + h,
            back: 1,
        };
        // SAFETY: a tightly packed R8 rectangle validated above, copied before return.
        unsafe {
            self.0
                .UpdateSubresource(self.1, 0, Some(&rect), bytes.as_ptr().cast(), w, 0);
        }
    }
}

impl Engine {
    fn shared() -> Result<Shared> {
        #[cfg(test)]
        if std::env::var_os("GLITTY_ISOLATE").is_some() {
            return Ok(Rc::new(RefCell::new(Self::new()?)));
        }
        DEVICE.with(|slot| {
            if let Some(engine) = slot.borrow().upgrade() {
                // SAFETY: device and context are used on their creating UI thread.
                if unsafe { engine.borrow().device.GetDeviceRemovedReason() }.is_ok() {
                    return Ok(engine);
                }
            }
            let engine = Rc::new(RefCell::new(Self::new()?));
            *slot.borrow_mut() = Rc::downgrade(&engine);
            Ok(engine)
        })
    }

    fn new() -> Result<Self> {
        // SAFETY: the UI thread owns all COM handles. Shader slices come from
        // the build-time compiler. Set* retains references to bound objects.
        unsafe {
            let (mut device, mut ctx) = (None, None);
            // One event thread serializes all windows. Avoid provisioning
            // additional driver workers for small incremental draws.
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_SINGLETHREADED
                    | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let device = device.unwrap();
            let ctx = ctx.unwrap();

            let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
            let factory = adapter.GetParent::<IDXGIFactory>()?;
            let desc_adapter = adapter.GetDesc()?;
            let name = String::from_utf16_lossy(&desc_adapter.Description)
                .trim_end_matches('\0')
                .to_owned()
                + " · D3D11";
            let vs = include_bytes!(concat!(env!("OUT_DIR"), "/quad.cso"));
            let ps = include_bytes!(concat!(env!("OUT_DIR"), "/shade.cso"));
            let (mut vertex, mut pixel, mut layout, mut blend, mut srv) =
                (None, None, None, None, None);
            device.CreateVertexShader(vs, None, Some(&mut vertex))?;
            device.CreatePixelShader(ps, None, Some(&mut pixel))?;
            let attr = |semantic, format, offset| D3D11_INPUT_ELEMENT_DESC {
                SemanticName: semantic,
                Format: format,
                AlignedByteOffset: offset,
                InputSlotClass: D3D11_INPUT_PER_INSTANCE_DATA,
                InstanceDataStepRate: 1,
                ..Default::default()
            };
            device.CreateInputLayout(
                &[
                    attr(s!("POSITION"), DXGI_FORMAT_R32G32B32A32_FLOAT, 0),
                    attr(s!("TEXCOORD"), DXGI_FORMAT_R32G32_SINT, 16),
                    attr(s!("COLOR"), DXGI_FORMAT_R8G8B8A8_UNORM, 24),
                ],
                vs,
                Some(&mut layout),
            )?;
            let mut config = D3D11_BLEND_DESC::default();
            config.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            device.CreateBlendState(&config, Some(&mut blend))?;
            let atlas = texture(
                &device,
                D3D11_TEXTURE2D_DESC {
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    ..desc(SIDE, SIDE, DXGI_FORMAT_R8_UNORM)
                },
            )?;
            device.CreateShaderResourceView(&atlas, None, Some(&mut srv))?;
            ctx.IASetInputLayout(layout.as_ref());
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.VSSetShader(vertex.as_ref(), None);
            ctx.PSSetShader(pixel.as_ref(), None);
            ctx.PSSetShaderResources(0, Some(&[srv]));
            ctx.OMSetBlendState(blend.as_ref(), None, u32::MAX);
            Ok(Self {
                device,
                ctx,
                factory,
                name,
                batch: Batch::new(),
                atlas,
                vertices: None,
                capacity: 0,
                scratch: None,
            })
        }
    }

    fn scroll(
        &mut self,
        target: &ID3D11Texture2D,
        [w, h]: [u32; 2],
        edge: u32,
        dy: u32,
    ) -> Result<()> {
        if self.scratch.as_ref().is_none_or(|(width, _)| *width < w) {
            self.scratch = Some((w, texture(&self.device, desc(w, BAND, FORMAT))?));
        }
        let temp = &self.scratch.as_ref().unwrap().1;
        let mut y = edge;
        // Copy upward in bounded strips. Never read and write the same
        // subresource in one copy. Earlier writes can't touch future sources.
        while y < h - edge {
            let height = (h - edge - y).min(BAND);
            let region = |top| D3D11_BOX {
                left: 0,
                top,
                front: 0,
                right: w,
                bottom: top + height,
                back: 1,
            };
            // SAFETY: Frames::scroll ensures dy < edge; both boxes fit.
            unsafe {
                self.ctx
                    .CopySubresourceRegion(temp, 0, 0, 0, 0, target, 0, Some(&region(y + dy)));
                self.ctx
                    .CopySubresourceRegion(target, 0, 0, y, 0, temp, 0, Some(&region(0)));
            }
            y += height;
        }
        Ok(())
    }

    fn render(
        &mut self,
        target: &ID3D11Texture2D,
        [w, h]: [u32; 2],
        frames: &mut Frames,
        damage: Damage,
    ) -> Result<()> {
        if damage == Damage::Unchanged {
            return Ok(());
        }
        let scroll = if damage == Damage::Full {
            frames.scroll(h)
        } else {
            None
        };
        let writer = Mask(&self.ctx, &self.atlas);
        let Some(quads) = self
            .batch
            .build(&writer, frames, [w, h], &damage, scroll.map(|v| v.0))
        else {
            if u64::from(w) * u64::from(h) > 16 * 1024 * 1024 {
                return Err("Raster fallback too large".into());
            }
            let mut pixels = vec![0; (w * h * 4) as usize];
            Raster::new(w, h).render(
                |c| c.append_scene(frames.current.clone(), kurbo::Affine::IDENTITY),
                &mut pixels,
            );
            for p in pixels.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
            }
            // SAFETY: buffer holds w*h BGRA pixels.
            unsafe {
                self.ctx
                    .UpdateSubresource(target, 0, None, pixels.as_ptr().cast(), w * 4, 0);
            }
            frames.invalidate();
            return Ok(());
        };
        let count = quads.len() as u32;
        let bytes = bytemuck::cast_slice::<_, u8>(quads);
        let len = u32::try_from(bytes.len())?;
        // SAFETY: the dynamic vertex buffer is at least len bytes. No call
        // between Map and Unmap can return early or retain the mapped pointer.
        unsafe {
            if self.capacity < len {
                let size = len
                    .checked_next_power_of_two()
                    .ok_or("Instance buffer too large")?
                    .max(32768);
                let mut buffer = None;
                self.device.CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: size,
                        Usage: D3D11_USAGE_DYNAMIC,
                        BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
                        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut buffer),
                )?;
                self.ctx
                    .IASetVertexBuffers(0, 1, Some(&buffer), Some(&STRIDE), Some(&0));
                self.vertices = buffer;
                self.capacity = size;
            }
            if count > 0 {
                let vb = self.vertices.as_ref().unwrap();
                let mut map = Default::default();
                self.ctx
                    .Map(vb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut map))?;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), map.pData.cast(), bytes.len());
                self.ctx.Unmap(vb, 0);
            }
        }
        if let Some((edge, dy)) = scroll {
            self.scroll(target, [w, h], edge, dy)?;
        }
        // SAFETY: the RTV is for the current window only. Unbinding before
        // returning releases all context references needed for ResizeBuffers.
        unsafe {
            let mut view = None;
            self.device
                .CreateRenderTargetView(target, None, Some(&mut view))?;
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
            if scroll.is_none() && damage == Damage::Full {
                self.ctx
                    .ClearRenderTargetView(view.as_ref(), &[0., 0., 0., 1.]);
            }
            self.ctx.OMSetRenderTargets(Some(&[view]), None);
            self.ctx.DrawInstanced(4, count, 0, 0);
            self.ctx.OMSetRenderTargets(None, None);
        }
        #[cfg(test)]
        {
            frames.grid += 1;
            frames.scrolls += usize::from(scroll.is_some());
            frames.partial += usize::from(matches!(damage, Damage::Rows(_)));
        }
        Ok(())
    }
    #[cfg(test)]
    fn capture(&self, target: &ID3D11Texture2D, [w, h]: [u32; 2]) -> Result<Vec<u8>> {
        let staging = texture(
            &self.device,
            D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..desc(w, h, FORMAT)
            },
        )?;
        let mut pixels = vec![0; (w * h * 4) as usize];
        // SAFETY: copy mapped rows without padding while staging is alive.
        unsafe {
            self.ctx.CopyResource(&staging, target);
            let mut map = Default::default();
            self.ctx
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            for (y, row) in pixels.chunks_exact_mut(w as usize * 4).enumerate() {
                let start = map.pData.cast::<u8>().add(y * map.RowPitch as usize);
                std::ptr::copy_nonoverlapping(start, row.as_mut_ptr(), row.len());
            }
            self.ctx.Unmap(&staging, 0);
        }
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Ok(pixels)
    }
}

impl Direct {
    pub fn new(window: &Window) -> Result<Self> {
        let engine = Engine::shared()?;
        let size = window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        let hwnd = HWND(window.hwnd() as _);
        // The windowed sequential blit model preserves the sole back buffer
        // across Present, including areas omitted from partial redraws.
        let config = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC {
                Width: w,
                Height: h,
                Format: FORMAT,
                ..Default::default()
            },
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 1,
            OutputWindow: hwnd,
            Windowed: true.into(),
            SwapEffect: DXGI_SWAP_EFFECT_SEQUENTIAL,
            Flags: 0,
        };
        let mut swap = None;
        let e = engine.borrow();
        // SAFETY: Native owns the window until after its output is dropped.
        unsafe {
            e.factory
                .CreateSwapChain(&e.device, &config, &mut swap)
                .ok()?;
            e.factory
                .MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
        }
        let name = e.name.clone();
        drop(e);
        Ok(Self {
            engine,
            swap: swap.unwrap(),
            name,
            size: [w, h],
            frames: Default::default(),
            #[cfg(test)]
            pixels: Vec::new(),
            #[cfg(test)]
            lost: Default::default(),
        })
    }
    #[cfg(test)]
    pub fn resource_id(&self) -> usize {
        Rc::as_ptr(&self.engine) as usize
    }
    #[cfg(test)]
    pub fn simulate_full_atlas(&mut self) {
        self.engine.borrow_mut().batch.simulate_full_atlas();
        self.frames.invalidate();
    }
    pub fn paint(&mut self, doc: &Renderer, w: u32, h: u32) -> Result<()> {
        #[cfg(test)]
        if self.lost.get() {
            return Err("Simulated loss".into());
        }
        // SAFETY: no view or back buffer reference escapes this method.
        if self.size != [w, h] {
            unsafe {
                self.swap
                    .ResizeBuffers(1, w, h, FORMAT, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
            self.size = [w, h];
            self.frames.invalidate();
        }
        let damage = self.frames.record(doc);
        let target: ID3D11Texture2D = unsafe { self.swap.GetBuffer(0)? };
        self.engine
            .borrow_mut()
            .render(&target, self.size, &mut self.frames, damage)?;
        #[cfg(test)]
        if std::env::var_os("GLITTY_TEST_GPU_FAILOVER").is_some()
            || std::env::var_os("GLITTY_CHECK_GPU_SCROLL").is_some()
        {
            self.pixels = self.engine.borrow().capture(&target, self.size)?;
        }
        unsafe {
            self.swap.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}
