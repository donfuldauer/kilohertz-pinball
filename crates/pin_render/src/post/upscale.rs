//! Render scale and the spatial upscaler (KP-233).
//!
//! The 3D scene can render at 50–200 % of the output resolution in 5 %
//! steps ([`snap_render_scale`], [`scene_size`]). Above 100 % the scene is
//! supersampled. The [`PostChain`] is built at the scene size; when it
//! encodes into an output view of a different size the tone-mapped image is
//! resampled to the output:
//!
//! * [`Upscaler::Bilinear`]: the composite pass resolves straight to the
//!   output (no extra pass, no sharpening): below 100 % with bilinear
//!   filtering, above 100 % as the box mean of the tone-mapped,
//!   display-encoded scene pixels under each output pixel (the same area
//!   filter as the edge-adaptive path, at most three texels per axis).
//! * [`Upscaler::EdgeAdaptive`] (default): the composite pass tone-maps into
//!   a scene-size, display-encoded (sRGB curve) 8-bit intermediate. Below
//!   100 % an edge-adaptive upscaler resamples it to the output size: the
//!   local edge direction and strength come from a structure tensor of luma
//!   gradients over a 12-texel neighbourhood, and a radial kernel with a
//!   negative lobe is stretched along the edge and compressed across it,
//!   then clamped to the four nearest texels (no ringing). Above 100 % a
//!   bounded-tap area filter averages the covering scene pixels instead.
//!   A contrast-adaptive sharpening pass ([`UpscaleConfig::sharpness`]) then
//!   writes the output; it is skipped at sharpness 0.
//!
//! When the output view has the chain's size nothing is resampled and the
//! output is the same as before (pass-through). Menus, the HUD and score
//! displays are drawn by their own renderers onto the output at output
//! resolution and are not affected.

use super::PostChain;
#[cfg(not(target_arch = "wasm32"))]
use super::{LdrImage, PostFrame};
#[cfg(not(target_arch = "wasm32"))]
use crate::gpu::{GpuContext, GpuError};

/// Smallest render scale (50 %).
pub const MIN_RENDER_SCALE: f32 = 0.5;
/// Largest render scale (200 %, supersampling).
pub const MAX_RENDER_SCALE: f32 = 2.0;
/// Render scale step, in percent.
pub const RENDER_SCALE_STEP_PERCENT: u32 = 5;

/// The render scale as an integer percent: NaN or infinite → 100; otherwise
/// clamped to 50..=200 and rounded to the nearest multiple of 5 (ties round
/// up). Always a multiple of [`RENDER_SCALE_STEP_PERCENT`] in 50..=200.
pub fn render_scale_percent(scale: f32) -> u32 {
    if !scale.is_finite() {
        return 100;
    }
    let clamped = scale.clamp(MIN_RENDER_SCALE, MAX_RENDER_SCALE);
    // Steps of 5 % are twentieths; `round` sends ties away from zero (up).
    let steps = (clamped * (100 / RENDER_SCALE_STEP_PERCENT) as f32).round() as u32;
    (steps * RENDER_SCALE_STEP_PERCENT).clamp(50, 200)
}

/// NaN or infinite → 1.0; otherwise clamp to 0.5..=2.0 and round to the
/// nearest multiple of 0.05 (ties round up). The result is exactly
/// `render_scale_percent(scale) as f32 / 100.0`.
pub fn snap_render_scale(scale: f32) -> f32 {
    render_scale_percent(scale) as f32 / 100.0
}

/// One side of the scene for an output side at `percent`: `ceil(side ·
/// percent / 100)` in integer math, in `1..=u32::MAX`.
fn scaled_side(side: u32, percent: u32) -> u32 {
    let s = (u64::from(side) * u64::from(percent)).div_ceil(100);
    s.clamp(1, u64::from(u32::MAX)) as u32
}

/// Scene size for an output size: each side = `ceil(side · percent / 100)`
/// in u64 integer math, at least 1 (never above `u32::MAX`), where
/// `percent = render_scale_percent(scale)`. 100 % returns the output size;
/// 50 % equals `side.div_ceil(2)`.
pub fn scene_size(output: (u32, u32), scale: f32) -> (u32, u32) {
    let percent = render_scale_percent(scale);
    (
        scaled_side(output.0, percent),
        scaled_side(output.1, percent),
    )
}

/// [`scene_size`] for a device whose textures are at most `max_side` pixels
/// on a side (`max_texture_dimension_2d`): the render scale is lowered in 5 %
/// steps (not below 50 %) until both sides fit, and each side is finally
/// clamped to `1..=max_side` (only reached when even 50 % does not fit).
pub fn scene_size_within(output: (u32, u32), scale: f32, max_side: u32) -> (u32, u32) {
    let max_side = max_side.max(1);
    let mut percent = render_scale_percent(scale);
    loop {
        let (w, h) = (
            scaled_side(output.0, percent),
            scaled_side(output.1, percent),
        );
        if (w <= max_side && h <= max_side) || percent <= 50 {
            return (w.min(max_side), h.min(max_side));
        }
        percent -= RENDER_SCALE_STEP_PERCENT;
    }
}

/// How the tone-mapped scene is resampled to the output size.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum Upscaler {
    /// Plain bilinear filtering in the composite pass (no extra pass, no
    /// sharpening); above 100 % a display-value box filter in that pass.
    Bilinear,
    /// Edge-adaptive spatial upscaler (area filter above 100 %) followed by
    /// contrast-adaptive sharpening (see the [module docs](crate::post)).
    #[default]
    EdgeAdaptive,
}

impl Upscaler {
    /// Every upscaler, in menu order.
    pub const ALL: [Upscaler; 2] = [Upscaler::Bilinear, Upscaler::EdgeAdaptive];
}

/// Upscaler settings of a [`PostChain`] ([`PostChain::set_upscale`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct UpscaleConfig {
    /// The resampling filter.
    pub upscaler: Upscaler,
    /// Contrast-adaptive sharpening strength, `0.0..=1.0` (0 = off, 1 =
    /// maximum). Used by [`Upscaler::EdgeAdaptive`] only.
    pub sharpness: f32,
}

impl Default for UpscaleConfig {
    /// [`Upscaler::EdgeAdaptive`] with sharpness 0.25.
    fn default() -> Self {
        UpscaleConfig {
            upscaler: Upscaler::EdgeAdaptive,
            sharpness: 0.25,
        }
    }
}

impl UpscaleConfig {
    /// The same settings with `sharpness` made valid: NaN → 0.0, otherwise
    /// clamped to `0.0..=1.0`.
    pub fn clamped(self) -> UpscaleConfig {
        let sharpness = if self.sharpness.is_nan() {
            0.0
        } else {
            self.sharpness.clamp(0.0, 1.0)
        };
        UpscaleConfig { sharpness, ..self }
    }
}

/// The 8-bit format of the display-encoded intermediates.
pub(super) const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The upscaler shader module.
pub(super) const UPSCALE_SOURCE: &str = concat!(
    include_str!("shaders/dither.wgsl"),
    include_str!("shaders/upscale.wgsl")
);

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct UpscaleUniform {
    src: [f32; 4],
    dst: [f32; 4],
    params: [f32; 4],
}

/// What a frame resamples (see [`Upscale::plan`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Plan {
    /// Output size (px).
    pub(super) output: (u32, u32),
    /// Whether a sharpening pass runs after the resampling.
    pub(super) sharpen: bool,
}

impl Plan {
    /// Passes the plan encodes after the composite.
    pub(super) fn passes(&self) -> u32 {
        1 + u32::from(self.sharpen)
    }
}

/// The resampling a frame needs: `None` (pass-through, or the bilinear path
/// in the composite) unless the upscaler is edge-adaptive, the frame goes to
/// an output view (not the HDR readback) and that view's size differs from
/// the scene's.
fn plan(
    config: &UpscaleConfig,
    scene: (u32, u32),
    output: Option<(u32, u32)>,
    hdr_out: bool,
) -> Option<Plan> {
    let output = output.filter(|o| !hdr_out && *o != scene)?;
    (config.upscaler == Upscaler::EdgeAdaptive).then_some(Plan {
        output,
        sharpen: config.sharpness > 0.0,
    })
}

/// A lazily sized intermediate and its input bind group.
struct Target {
    size: (u32, u32),
    view: wgpu::TextureView,
    input: wgpu::BindGroup,
}

/// GPU state of the upscaler: pipelines, its uniform, and the lazily
/// created intermediates.
pub(super) struct Upscale {
    pub(super) config: UpscaleConfig,
    /// Whether the output format is sRGB (the final pass then writes linear
    /// values).
    srgb_output: bool,
    uniform: wgpu::Buffer,
    uniform_bind: wgpu::BindGroup,
    /// Composite pass into the display intermediate (bloom variant, and
    /// the Metal no-bloom variant).
    display_bloom: wgpu::RenderPipeline,
    display_plain: Option<wgpu::RenderPipeline>,
    resample_mid: wgpu::RenderPipeline,
    resample_out: wgpu::RenderPipeline,
    sharpen: wgpu::RenderPipeline,
    /// Scene-size display-encoded image.
    display: Option<Target>,
    /// Output-size resampled image (input of the sharpening).
    mid: Option<Target>,
    /// Output texture of [`PostChain::render_upscaled_to_ldr`].
    #[cfg(not(target_arch = "wasm32"))]
    readback: Option<(wgpu::Texture, wgpu::TextureView)>,
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    (w, h): (u32, u32),
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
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

/// Encodes one full-screen triangle.
fn fullscreen(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    groups: [&wgpu::BindGroup; 2],
    target: &wgpu::TextureView,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, groups[0], &[]);
    pass.set_bind_group(1, groups[1], &[]);
    pass.draw(0..3, 0..1);
}

impl Upscale {
    /// Builds the pipelines. `tex_layout` is the post chain's input layout
    /// (two textures and a sampler); `display_bloom` / `display_plain` are
    /// the chain's composite entry points built for [`DISPLAY_FORMAT`].
    pub(super) fn new(
        device: &wgpu::Device,
        tex_layout: &wgpu::BindGroupLayout,
        output_format: wgpu::TextureFormat,
        srgb_output: bool,
        display_bloom: wgpu::RenderPipeline,
        display_plain: Option<wgpu::RenderPipeline>,
    ) -> Upscale {
        let size = core::mem::size_of::<UpscaleUniform>() as u64;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post upscale uniform"),
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post upscale uniform"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size),
                },
                count: None,
            }],
        });
        let uniform_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post upscale uniform"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post_upscale"),
            source: wgpu::ShaderSource::Wgsl(UPSCALE_SOURCE.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post upscale"),
            bind_group_layouts: &[Some(&uniform_layout), Some(tex_layout)],
            immediate_size: 0,
        });
        let pipeline = |label: &str, entry: &str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Upscale {
            config: UpscaleConfig::default(),
            srgb_output,
            uniform,
            uniform_bind,
            display_bloom,
            display_plain,
            resample_mid: pipeline("post upscale mid", "fs_resample_mid", DISPLAY_FORMAT),
            resample_out: pipeline("post upscale out", "fs_resample_out", output_format),
            sharpen: pipeline("post sharpen", "fs_sharpen", output_format),
            display: None,
            mid: None,
            #[cfg(not(target_arch = "wasm32"))]
            readback: None,
        }
    }

    /// The resampling a frame needs ([`plan`]).
    pub(super) fn plan(
        &self,
        scene: (u32, u32),
        output: Option<(u32, u32)>,
        hdr_out: bool,
    ) -> Option<Plan> {
        plan(&self.config, scene, output, hdr_out)
    }

    /// Creates (only when the size changed) the intermediates `plan` needs
    /// and uploads the frame's upscale uniform.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        scene: (u32, u32),
        plan: Plan,
    ) {
        let make = |label: &str, size: (u32, u32)| {
            let tex = texture(
                device,
                label,
                size,
                DISPLAY_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let input = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: tex_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            });
            Target { size, view, input }
        };
        if self.display.as_ref().is_none_or(|t| t.size != scene) {
            self.display = Some(make("post upscale display", scene));
        }
        if plan.sharpen && self.mid.as_ref().is_none_or(|t| t.size != plan.output) {
            self.mid = Some(make("post upscale mid", plan.output));
        }
        let (sw, sh) = (scene.0 as f32, scene.1 as f32);
        let (ow, oh) = (plan.output.0 as f32, plan.output.1 as f32);
        let area = plan.output.0 < scene.0 || plan.output.1 < scene.1;
        let uniform = UpscaleUniform {
            src: [sw, sh, sw / ow, sh / oh],
            dst: [ow, oh, 0.0, 0.0],
            params: [
                self.config.sharpness,
                if self.srgb_output { 1.0 } else { 0.0 },
                if area { 1.0 } else { 0.0 },
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
    }

    /// The composite pipeline into the display intermediate.
    pub(super) fn display_pipeline(&self, bloom_on: bool) -> &wgpu::RenderPipeline {
        match (&self.display_plain, bloom_on) {
            (Some(plain), false) => plain,
            _ => &self.display_bloom,
        }
    }

    /// The display intermediate (after [`prepare`](Self::prepare)).
    pub(super) fn display_view(&self) -> &wgpu::TextureView {
        &self
            .display
            .as_ref()
            .expect("prepare creates the display target")
            .view
    }

    /// Encodes the resampling (and sharpening) passes of `plan` into
    /// `output`. Call after the composite wrote the display intermediate.
    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        plan: Plan,
        output: &wgpu::TextureView,
    ) {
        let display = self
            .display
            .as_ref()
            .expect("prepare creates the display target");
        match (&self.mid, plan.sharpen) {
            (Some(mid), true) => {
                fullscreen(
                    encoder,
                    "post upscale",
                    &self.resample_mid,
                    [&self.uniform_bind, &display.input],
                    &mid.view,
                );
                fullscreen(
                    encoder,
                    "post sharpen",
                    &self.sharpen,
                    [&self.uniform_bind, &mid.input],
                    output,
                );
            }
            _ => fullscreen(
                encoder,
                "post upscale",
                &self.resample_out,
                [&self.uniform_bind, &display.input],
                output,
            ),
        }
    }
}

impl PostChain {
    /// The upscaler settings (start: [`UpscaleConfig::default`]).
    pub fn upscale(&self) -> &UpscaleConfig {
        &self.upscale.config
    }

    /// Replaces the upscaler settings (stores `cfg.clamped()`). Takes
    /// effect on the next encode into an output view whose size differs from
    /// the chain's.
    pub fn set_upscale(&mut self, cfg: UpscaleConfig) {
        self.upscale.config = cfg.clamped();
    }

    /// Native only (not wasm32). Runs the whole chain with the final output
    /// at `output_size` and reads it back as an [`LdrImage`] of that size
    /// (BGRA outputs are swizzled to RGBA). With `output_size ==
    /// self.size()` it is byte-identical to
    /// [`render_to_ldr`](Self::render_to_ldr). Like `render_to_ldr` it does
    /// not advance the motion-blur camera history.
    ///
    /// # Errors
    /// A zero side or a side above the device's `max_texture_dimension_2d`
    /// ([`GpuError::InvalidArgument`]); a failed readback.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_upscaled_to_ldr(
        &mut self,
        ctx: &GpuContext,
        input: &wgpu::TextureView,
        frame: &PostFrame<'_>,
        output_size: (u32, u32),
    ) -> Result<LdrImage, GpuError> {
        if output_size == self.size() {
            return self.render_to_ldr(ctx, input, frame);
        }
        let (w, h) = output_size;
        let max = ctx.device().limits().max_texture_dimension_2d;
        if w == 0 || h == 0 || w > max || h > max {
            return Err(GpuError::InvalidArgument(format!(
                "upscaled output {w}x{h} (each side must be 1..={max})"
            )));
        }
        let format = self.output_format();
        if self
            .upscale
            .readback
            .as_ref()
            .is_none_or(|(t, _)| (t.width(), t.height()) != output_size)
        {
            let tex = texture(
                ctx.device(),
                "post upscaled readback",
                output_size,
                format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            );
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            self.upscale.readback = Some((tex, view));
        }
        let (tex, view) = self
            .upscale
            .readback
            .take()
            .expect("created above when missing");
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("post upscaled ldr"),
            });
        self.encode_impl(&mut encoder, input, frame, Some(&view), false);
        ctx.queue().submit([encoder.finish()]);
        let bytes = super::readback::read_layer(ctx, &tex, 0, 4);
        self.upscale.readback = Some((tex, view));
        let bgra = matches!(
            format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let pixels = bytes?
            .chunks_exact(4)
            .map(|p| {
                if bgra {
                    [p[2], p[1], p[0], p[3]]
                } else {
                    [p[0], p[1], p[2], p[3]]
                }
            })
            .collect();
        Ok(LdrImage {
            width: w,
            height: h,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests;
