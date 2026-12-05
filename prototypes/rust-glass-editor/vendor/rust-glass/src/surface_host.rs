//! PROTOTYPE PATCH (schachtel spike, not upstream): runs an app in a window that someone else
//! owns and drives, such as a plugin editor's child view inside a DAW. The caller creates the
//! window, forwards input as [`Event`]s and calls [`SurfaceHost::frame`] from its own loop.
//! Same render path as [`run`](crate::run), minus winit, clipboard, IME and AccessKit.

use std::time::Instant;

use wgpu::rwh::{RawDisplayHandle, RawWindowHandle};

use crate::app::{App, FrameInfo, FrameTimes, Peaks, run_ui};
use crate::context::Context;
use crate::geometry::vec2;
use crate::gpu::{Gpu, Renderer};
use crate::input::Event;

/// An app host for a window owned by the caller.
pub struct SurfaceHost {
    /// The window state.
    pub ctx: Context,
    /// Timings of the last frame.
    pub info: FrameInfo,
    gpu: Gpu,
    renderer: Renderer,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    ppp: f32,
    start: Instant,
    peaks: Peaks,
    first: bool,
}

impl SurfaceHost {
    /// Creates a host drawing into the window behind `window`, `width` by `height` physical
    /// pixels at `pixels_per_point`.
    ///
    /// # Safety
    ///
    /// The handles must stay valid until the host is dropped.
    ///
    /// # Errors
    ///
    /// Returns an error when no surface or graphics adapter is available.
    pub unsafe fn new(
        display: Option<RawDisplayHandle>,
        window: RawWindowHandle,
        width: u32,
        height: u32,
        pixels_per_point: f32,
    ) -> Result<Self, String> {
        let instance = Gpu::instance();
        let target = wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: display, raw_window_handle: window };
        // SAFETY: the caller keeps the window alive for the life of the host.
        let surface = unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())?;
        let gpu = Gpu::new(instance, Some(&surface), true)?;
        let caps = surface.get_capabilities(&gpu.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .unwrap_or(caps.formats[0]);
        let mut config = surface
            .get_default_config(&gpu.adapter, width.max(1), height.max(1))
            .ok_or("the surface is not supported by the adapter")?;
        config.format = format;
        config.present_mode = wgpu::PresentMode::AutoVsync;
        config.desired_maximum_frame_latency = 1;
        surface.configure(&gpu.device, &config);
        let renderer = Renderer::new(&gpu, format);
        Ok(Self {
            ctx: Context::new(),
            info: FrameInfo::default(),
            gpu,
            renderer,
            surface,
            config,
            ppp: pixels_per_point,
            start: Instant::now(),
            peaks: Peaks::default(),
            first: true,
        })
    }

    /// Returns the name and backend of the GPU in use.
    pub fn describe(&self) -> String {
        self.gpu.describe()
    }

    /// Follows a new window size in physical pixels, or a new scale.
    pub fn resize(&mut self, width: u32, height: u32, pixels_per_point: f32) {
        self.ppp = pixels_per_point;
        if (width, height) != (self.config.width, self.config.height) && width > 0 && height > 0 {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.gpu.device, &self.config);
        }
        self.first = true;
    }

    /// Returns `true` if a frame is due: input arrived, something animates, or a timed repaint
    /// came up. Call it from the owner's frame timer and skip [`frame`](Self::frame) otherwise,
    /// so an idle editor costs nothing.
    pub fn wants_frame(&self, has_events: bool) -> bool {
        let now = self.start.elapsed().as_secs_f64();
        self.first
            || has_events
            || self.ctx.wants_repaint()
            || self.ctx.repaint_deadline().is_some_and(|at| at <= now)
    }

    /// Runs one frame of `app` with `events` and presents it. Returns `false` when the surface
    /// had no texture to draw into (minimized, resized under us); try again next tick.
    pub fn frame(&mut self, app: &mut dyn App, events: &[Event]) -> bool {
        let stats = self.renderer.poll_stats();
        self.ctx.apply_stats(stats);
        let time = self.start.elapsed().as_secs_f64();
        let size = vec2(self.config.width as f32, self.config.height as f32) / self.ppp;
        let t0 = Instant::now();
        run_ui(&mut self.ctx, app, &self.info, size, self.ppp, time, events);
        let ui_ms = t0.elapsed().as_secs_f32() * 1000.0;
        for u in self.ctx.uploads.drain(..) {
            self.renderer.add_image(u.w, u.h, &u.rgba);
        }
        for id in self.ctx.removed_images.drain(..) {
            self.renderer.remove_image(id);
        }
        self.renderer.upload_atlas(&mut self.ctx.text);
        use wgpu::CurrentSurfaceTexture as C;
        let frame = match self.surface.get_current_texture() {
            C::Success(t) | C::Suboptimal(t) => t,
            C::Outdated | C::Lost => {
                self.surface.configure(&self.gpu.device, &self.config);
                self.first = true;
                return false;
            }
            _ => {
                self.first = true;
                return false;
            }
        };
        let t1 = Instant::now();
        let view = frame.texture.create_view(&Default::default());
        self.renderer.render(&self.ctx.paint.data, &view, self.config.width, self.config.height);
        self.gpu.queue.present(frame);
        let encode_ms = t1.elapsed().as_secs_f32() * 1000.0;
        self.info.ui_ms = ui_ms;
        self.info.encode_ms = encode_ms;
        self.info.gpu = self.renderer.frame_stats;
        let last = FrameTimes { ui_ms, encode_ms, gpu_ms: self.info.gpu.gpu_ms_last, interval_ms: 0.0 };
        self.info.last = last;
        self.info.peak = self.peaks.add(time, last);
        self.first = false;
        true
    }
}
