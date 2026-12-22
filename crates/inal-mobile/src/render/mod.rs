//! The terminal renderer: wgpu instanced quads into the view's surface (Metal into a CAMetalLayer on iOS; Vulkan, or
//! GLES as the fallback, into an ANativeWindow on Android), from the CPU painter's glyph atlas and quads. The app owns
//! the surface and calls `render` from its frame callback.

mod paint;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use paint::{ATLAS, BG, Inst, Painter};

use crate::grid::{GridSize, Terminal};
use crate::{MobileError, failed};

/// Draws colour emoji with the platform's font (CoreText on iOS). On Android swash reads the system's Noto Color Emoji
/// itself when it can (CBDT, COLR v0); the drawer is only for what it cannot (COLR v1, through android.graphics).
#[uniffi::export(with_foreign)]
pub trait EmojiDrawer: Send + Sync {
    /// `text` drawn at `px` pixels into a `width` × `height` image with its baseline `baseline` pixels from the top:
    /// premultiplied RGBA, `width * height * 4` bytes (anything else draws nothing).
    fn draw(&self, text: String, px: f32, width: u32, height: u32, baseline: f32) -> Vec<u8>;
}

struct Gpu {
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    ubuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    ibuf_cap: usize,
    tex: wgpu::Texture,
}

impl Gpu {
    /// # Safety
    /// `layer` is a live CAMetalLayer (iOS) or ANativeWindow (Android) that outlives the renderer.
    unsafe fn new(layer: *mut std::ffi::c_void, width: u32, height: u32) -> Result<Gpu, MobileError> {
        #[cfg(target_vendor = "apple")]
        let backends = wgpu::Backends::METAL;
        #[cfg(target_os = "android")]
        let backends = wgpu::Backends::VULKAN | wgpu::Backends::GL;
        let desc = wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_without_display_handle() };
        let instance = wgpu::Instance::new(desc);
        #[cfg(target_vendor = "apple")]
        let target = wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer);
        #[cfg(target_os = "android")]
        let target = {
            use wgpu::rwh::{AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle};
            let window = std::ptr::NonNull::new(layer).ok_or_else(|| failed("no window to draw into"))?;
            wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
                raw_window_handle: RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(window)),
            }
        };
        // SAFETY: the caller promises a live surface
        let surface = unsafe { instance.create_surface_unsafe(target) }.map_err(|e| failed(format!("no drawing surface: {e}")))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| failed(format!("no GPU: {e}")))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| failed(format!("no GPU device: {e}")))?;
        let caps = surface.get_capabilities(&adapter);
        // (the painter's colours are display values: a plain, not sRGB-encoding, format keeps them as they are)
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| *f == wgpu::TextureFormat::Bgra8Unorm)
            .or_else(|| caps.formats.iter().copied().find(|f| !f.is_srgb()))
            .unwrap_or(caps.formats[0]);
        #[cfg(target_os = "android")]
        crate::android::log(&format!("surface {:?} formats {:?} alpha {:?} adapter {:?}", format, caps.formats, caps.alpha_modes, adapter.get_info()));
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("atlas"),
            size: wgpu::Extent3d { width: ATLAS, height: ATLAS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // nearest: glyphs land on whole pixels
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&tex.create_view(&Default::default())) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Inst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x4, 4 => Uint32],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let ibuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Gpu { _instance: instance, surface, device, queue, config, pipeline, bind, ubuf, ibuf, ibuf_cap: 1, tex })
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.device, &self.config);
    }

    fn draw(&mut self, painter: &mut Painter, inst: &[Inst]) {
        for u in painter.uploads.drain(..) {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &self.tex, mip_level: 0, origin: wgpu::Origin3d { x: u.x, y: u.y, z: 0 }, aspect: wgpu::TextureAspect::All },
                &u.rgba,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(u.w * 4), rows_per_image: Some(u.h) },
                wgpu::Extent3d { width: u.w, height: u.h, depth_or_array_layers: 1 },
            );
        }
        if inst.len() > self.ibuf_cap {
            self.ibuf_cap = inst.len().next_power_of_two();
            self.ibuf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (self.ibuf_cap * std::mem::size_of::<Inst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if !inst.is_empty() {
            self.queue.write_buffer(&self.ibuf, 0, bytemuck::cast_slice(inst));
        }
        let screen = [self.config.width as f32, self.config.height as f32, ATLAS as f32, ATLAS as f32];
        self.queue.write_buffer(&self.ubuf, 0, bytemuck::cast_slice(&screen));
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: BG[0] as f64, g: BG[1] as f64, b: BG[2] as f64, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if !inst.is_empty() {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind, &[]);
                pass.set_vertex_buffer(0, self.ibuf.slice(..));
                pass.draw(0..4, 0..inst.len() as u32);
            }
        }
        self.queue.submit([enc.finish()]);
        self.queue.present(frame);
    }
}

struct State {
    // (declared first: the GPU surface is dropped before the window it draws on is released)
    gpu: Gpu,
    painter: Painter,
    terminal: Option<Arc<Terminal>>,
    /// Something changed that the terminal's dirty flag does not know of (size, font, a new terminal).
    redraw: bool,
    cursor_on: bool,
    blink_at: Instant,
}

impl State {
    /// Sizes the attached terminal to the view.
    fn fit(&mut self) -> GridSize {
        let (cols, rows) = self.painter.grid_for(self.gpu.config.width, self.gpu.config.height);
        if let Some(t) = &self.terminal {
            t.resize(cols, rows);
        }
        self.redraw = true;
        GridSize { cols, rows }
    }
}

/// Draws a terminal into a CAMetalLayer (iOS) or an ANativeWindow (Android).
#[derive(uniffi::Object)]
pub struct Renderer {
    state: Mutex<State>,
    /// iOS draws emoji with CoreText; on Android this is the fallback for what swash cannot read.
    emoji: Option<Arc<dyn EmojiDrawer>>,
    /// The ANativeWindow reference this renderer owns (Android). Declared after `state`, so the GPU surface is dropped
    /// before the window it draws on is released.
    _window: WindowRef,
}

/// An `ANativeWindow` reference to release when the renderer goes (a no-op on iOS, where the layer is Swift's).
struct WindowRef(usize);

impl Drop for WindowRef {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
        if self.0 != 0 {
            // SAFETY: the reference came from `NativeWindow.fromSurface` and is released once, here
            unsafe { crate::android::ANativeWindow_release(self.0 as *mut std::ffi::c_void) };
        }
    }
}

/// The cursor blinks at this period (on, then off).
const BLINK_MS: u128 = 530;

impl Renderer {
    /// # Safety
    /// `layer` is a live CAMetalLayer / ANativeWindow that outlives the renderer.
    unsafe fn create(layer: usize, width: u32, height: u32, scale: f32, font_pt: f32, emoji: Option<Arc<dyn EmojiDrawer>>) -> Result<Arc<Renderer>, MobileError> {
        if layer == 0 {
            return Err(failed("no layer to draw into"));
        }
        let gpu = match unsafe { Gpu::new(layer as *mut std::ffi::c_void, width, height) } {
            Ok(g) => g,
            Err(e) => {
                // the window reference is ours from the start (dropped renderers release it; a failed one never was)
                drop(WindowRef(if cfg!(target_os = "android") { layer } else { 0 }));
                return Err(e);
            }
        };
        let painter = Painter::new(scale, font_pt.clamp(6.0, 32.0));
        let state = State { gpu, painter, terminal: None, redraw: true, cursor_on: true, blink_at: Instant::now() };
        let window = if cfg!(target_os = "android") { layer } else { 0 };
        Ok(Arc::new(Renderer { state: Mutex::new(state), emoji, _window: WindowRef(window) }))
    }
}

#[cfg(target_vendor = "apple")]
#[uniffi::export]
impl Renderer {
    /// `layer`: the address of the view's CAMetalLayer (it must outlive the renderer); `width`/`height`: its drawable
    /// size in pixels; `scale`: pixels per point; `font_pt`: the font size in points.
    #[uniffi::constructor]
    pub fn new(layer: u64, width: u32, height: u32, scale: f32, font_pt: f32, emoji: Arc<dyn EmojiDrawer>) -> Result<Arc<Renderer>, MobileError> {
        // SAFETY: Swift passes its view's live CAMetalLayer, kept until the renderer is dropped
        unsafe { Renderer::create(layer as usize, width, height, scale, font_pt, Some(emoji)) }
    }
}

#[cfg(target_os = "android")]
#[uniffi::export]
impl Renderer {
    /// `window`: an `ANativeWindow` from `NativeWindow.fromSurface` (the renderer owns that reference and releases it
    /// when it is dropped); `width`/`height`: the surface's size in pixels; `scale`: pixels per dp; `font_pt`: the
    /// font size in dp; `emoji`: asked for emoji swash cannot draw (the system's COLR v1 font on Android 13+).
    #[uniffi::constructor]
    pub fn new(window: u64, width: u32, height: u32, scale: f32, font_pt: f32, emoji: Option<Arc<dyn EmojiDrawer>>) -> Result<Arc<Renderer>, MobileError> {
        // SAFETY: Kotlin passes the window of its live SurfaceView, and drops the renderer before the surface goes
        unsafe { Renderer::create(window as usize, width, height, scale, font_pt, emoji) }
    }
}

#[uniffi::export]
impl Renderer {
    /// Shows `terminal` (sized to the view at once) or nothing.
    pub fn attach(&self, terminal: Option<Arc<Terminal>>) -> GridSize {
        let mut s = self.state.lock().unwrap();
        s.terminal = terminal;
        s.fit()
    }

    /// The view's drawable size changed (pixels): the attached terminal is sized to it.
    pub fn resize(&self, width: u32, height: u32) -> GridSize {
        let mut s = self.state.lock().unwrap();
        if (width, height) != (s.gpu.config.width, s.gpu.config.height) && width > 0 && height > 0 {
            s.gpu.resize(width, height);
        }
        s.fit()
    }

    /// A new font size in points (pinch): the attached terminal is sized to the view again.
    pub fn set_font(&self, pt: f32) -> GridSize {
        let mut s = self.state.lock().unwrap();
        let pt = pt.clamp(6.0, 32.0);
        if (pt - s.painter.font_pt).abs() >= 0.25 {
            s.painter.set_font(pt);
        }
        s.fit()
    }

    pub fn font_size(&self) -> f32 {
        self.state.lock().unwrap().painter.font_pt
    }

    /// One cell's size in points, for turning a swipe into lines.
    pub fn cell_height(&self) -> f32 {
        let s = self.state.lock().unwrap();
        s.painter.cell_h / s.painter.scale
    }

    /// Draws a frame if anything changed (call from the display link); returns whether it drew.
    pub fn render(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        let now = Instant::now();
        let mut blinked = false;
        if now.duration_since(s.blink_at).as_millis() >= BLINK_MS {
            s.blink_at = now;
            s.cursor_on = !s.cursor_on;
            blinked = true;
        }
        let dirty = s.terminal.as_ref().is_some_and(|t| t.take_dirty());
        if dirty {
            // typing or output shows the cursor at once
            s.cursor_on = true;
            s.blink_at = now;
        }
        if !(dirty || blinked || s.redraw) {
            return false;
        }
        s.redraw = false;
        let emoji = self.emoji.clone();
        // without a platform drawer (Android) an empty image makes the painter use swash's own emoji glyphs
        let draw = move |text: &str, px: f32, w: u32, h: u32, baseline: f32| match &emoji {
            Some(e) => e.draw(text.to_string(), px, w, h, baseline),
            None => Vec::new(),
        };
        let State { gpu, painter, terminal, cursor_on, .. } = &mut *s;
        let inst = match terminal {
            Some(t) => painter.frame(&t.term, *cursor_on, &draw),
            None => Vec::new(),
        };
        gpu.draw(painter, &inst);
        true
    }
}
