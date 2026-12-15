//! Browser presentation and asynchronous readback (D43).
use super::{GpuContext, GpuError, GpuOptions, pop_scope};
use std::sync::{Arc, Mutex};
use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, WebGl2RenderingContext};
use wgpu::{Backends, TextureFormat};

/// A canvas and its device. WebGPU presents through a linear texture with
/// an sRGB view. Browser GL requires the canvas format itself.
pub struct CanvasSurface {
    /// The current presentation surface.
    pub surface: wgpu::Surface<'static>,
    /// The device compatible with this canvas.
    pub gpu: GpuContext,
    /// Format for render passes drawing the scene.
    pub format: TextureFormat,
    canvas: HtmlCanvasElement,
    config: wgpu::SurfaceConfiguration,
    webgl: Option<WebGl2RenderingContext>,
}

impl CanvasSurface {
    /// Choose the artifact's backend, checking WebGPU support before GL in a dual build.
    pub async fn new(canvas: HtmlCanvasElement) -> Result<Self, GpuError> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = match (cfg!(feature = "webgpu"), cfg!(feature = "webgl")) {
            (true, true) => Backends::BROWSER_WEBGPU | Backends::GL,
            (true, false) => Backends::BROWSER_WEBGPU,
            (false, true) => Backends::GL,
            _ => return Err(GpuError::NoAdapter("enable webgl or webgpu".into())),
        };
        let opts = GpuOptions {
            force_fallback_adapter: false,
            backends: desc.backends,
        };
        let instance = if cfg!(all(feature = "webgpu", feature = "webgl")) {
            wgpu::util::new_instance_with_webgpu_detection(desc).await
        } else {
            wgpu::Instance::new(desc)
        };
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(|e| GpuError::Surface(e.to_string()))?;
        let gpu =
            GpuContext::request_async(instance, &opts, Some(&surface), wgpu::Features::empty())
                .await?;
        let mut config = surface
            .get_default_config(gpu.adapter(), 1, 1)
            .ok_or_else(|| GpuError::Surface("no canvas configuration".into()))?;
        // Both canvas backends advertise RGBA8. GL does not permit an
        // alternate view, so choose the egui target itself and let post
        // encode sRGB. WebGPU can use an sRGB view for the scene.
        if !surface
            .get_capabilities(gpu.adapter())
            .formats
            .contains(&TextureFormat::Rgba8Unorm)
        {
            return Err(GpuError::Surface("canvas lacks RGBA8".into()));
        }
        config.format = TextureFormat::Rgba8Unorm;
        let (format, webgl) = if gpu.adapter_info().backend == wgpu::Backend::Gl {
            let gl = canvas
                .get_context("webgl2")
                .ok()
                .flatten()
                .and_then(|obj| obj.dyn_into::<WebGl2RenderingContext>().ok())
                .ok_or_else(|| GpuError::Surface("missing WebGL2 context".into()))?;
            if gl
                .get_extension("EXT_color_buffer_float")
                .ok()
                .flatten()
                .is_none()
            {
                return Err(GpuError::Surface(
                    "WebGL2 requires EXT_color_buffer_float to render HDR".into(),
                ));
            }
            (config.format, Some(gl))
        } else {
            config.view_formats = vec![TextureFormat::Rgba8UnormSrgb];
            (TextureFormat::Rgba8UnormSrgb, None)
        };
        let size = [canvas.width().max(1), canvas.height().max(1)];
        config.width = 0;
        let mut result = Self {
            surface,
            gpu,
            format,
            canvas,
            config,
            webgl,
        };
        result.resize(size[0], size[1])?;
        Ok(result)
    }

    /// Present the entire backing store, including the playfield outside PiP.
    pub fn present(&self, frame: wgpu::SurfaceTexture) {
        // wgpu-hal 31 presents linear WebGL canvases with blitFramebuffer.
        // That blit obeys the scissor left by the last display or UI draw.
        // Restore the full canvas after submission and before presentation.
        // The next command buffer resets GL state on entry.
        if let Some(gl) = &self.webgl {
            gl.disable(WebGl2RenderingContext::SCISSOR_TEST);
        }
        self.gpu.queue().present(frame);
    }

    /// Change the backing store only when its physical size changes.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), GpuError> {
        if width.min(height) == 0
            || width.max(height) > self.gpu.device().limits().max_texture_dimension_2d
        {
            return Err(GpuError::InvalidArgument(format!(
                "invalid canvas size {width} x {height}"
            )));
        }
        if (width, height) == (self.config.width, self.config.height) {
            return Ok(());
        }
        let device = self.gpu.device();
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        self.config.width = width;
        self.config.height = height;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        self.surface.configure(device, &self.config);
        if let Some(error) = pop_scope(scope, "canvas configuration") {
            self.config.width = 0;
            return Err(GpuError::Surface(error.to_string()));
        }
        Ok(())
    }
}

/// Copy a submitted staging buffer. GL delivers callbacks during poll and
/// WebGPU resolves asynchronously. Yield a browser task between polls so GL
/// fences can signal even without an active animation loop.
pub async fn read_buffer_async(
    device: &wgpu::Device,
    buffer: &wgpu::Buffer,
) -> Result<Vec<u8>, GpuError> {
    let window = web_sys::window().ok_or_else(|| GpuError::Readback("missing window".into()))?;
    let shared = Arc::new(Mutex::new(None));
    let notify = Arc::clone(&shared);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            *notify.lock().unwrap() = Some(result);
        });
    let _mapping = super::ReadMapping(buffer);
    loop {
        device
            .poll(wgpu::PollType::Poll)
            .map_err(|e| GpuError::Readback(e.to_string()))?;
        if let Some(result) = shared.lock().unwrap().take() {
            result.map_err(|e| GpuError::Readback(e.to_string()))?;
            break;
        }
        let wait = web_sys::js_sys::Promise::new(&mut |resolve, reject| {
            if let Err(err) =
                window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 4)
            {
                let _ = reject.call1(&wasm_bindgen::JsValue::UNDEFINED, &err);
            }
        });
        wasm_bindgen_futures::JsFuture::from(wait)
            .await
            .map_err(|e| GpuError::Readback(format!("timer: {e:?}")))?;
    }
    let bytes = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|e| GpuError::Readback(e.to_string()))?
        .to_vec();
    Ok(bytes)
}

/// REQ-WEB-015: validate browser WGSL independently of pipeline creation.
/// The optional ray-query source must be rejected by a WebGPU device.
pub async fn check_shaders(device: &wgpu::Device) -> Result<(), GpuError> {
    let sources = super::app_shaders(false);
    for (name, source) in sources
        .iter()
        .map(|(n, s)| (*n, s.as_ref()))
        .chain([("pbr_forward_gl", crate::pbr::FORWARD_GL_SOURCE)])
        .chain(crate::raytrace::shader_sources().iter().copied())
    {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(name),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let result = scope.pop();
        let info = shader.get_compilation_info().await;
        let errors = info
            .messages
            .iter()
            .filter(|m| m.message_type == wgpu::CompilationMessageType::Error)
            .collect::<Vec<_>>();
        let validation = result.await;
        let failed = validation.is_some() || !errors.is_empty();
        if failed != (name == "raytrace_trace") {
            return Err(GpuError::RequestDevice(format!(
                "{name}: {errors:?} {validation:?}"
            )));
        }
    }
    Ok(())
}
