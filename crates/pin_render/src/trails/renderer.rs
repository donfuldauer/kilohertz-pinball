//! GPU side of the ball trails: the ribbon geometry (built on the CPU into a
//! fixed staging array, see [`build_vertices`]) and one alpha-over pipeline.

use super::{
    MAX_BALLS, TRAIL_CAPACITY, TrailColor, TrailHistory, TrailParams, TrailPoint, age_fraction,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::gpu::{GpuContext, GpuError};

/// The trail shader (WGSL): clip-space vertices with a straight colour.
pub(crate) const SHADER: &str = include_str!("shaders/trail.wgsl");

/// Vertices per ribbon segment (two triangles).
pub const VERTICES_PER_SEGMENT: usize = 6;

/// Capacity of the staging array and the GPU vertex buffer: every slot's
/// full ring as segments.
pub const MAX_TRAIL_VERTICES: usize = MAX_BALLS * (TRAIL_CAPACITY - 1) * VERTICES_PER_SEGMENT;

/// One ribbon vertex: clip-space position and straight RGBA (alpha is the
/// blend weight).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TrailVertex {
    /// Clip-space position (`view_proj · [x, y, z, 1]` plus the screen-space
    /// side offset).
    pub clip: [f32; 4],
    /// Linear RGB and alpha.
    pub color: [f32; 4],
}

/// An axis-aligned box drawn opaque (colour and depth) before the trails by
/// [`render_offscreen`]: test support for the depth test.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TrailOccluder {
    /// Minimum corner (world, m).
    pub min: [f32; 3],
    /// Maximum corner (world, m).
    pub max: [f32; 3],
    /// RGBA written where the box is visible.
    pub color: [f32; 4],
}

fn mul_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 4] {
    let mut out = [0.0f32; 4];
    for (r, o) in out.iter_mut().enumerate() {
        *o = m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    }
    out
}

/// Pixels per world metre at clip `w == 1` of `view_proj` on a
/// `viewport`-sized target: the mean of the x and y scales (equal for any
/// camera with square pixels).
fn pixels_per_metre(view_proj: &[[f32; 4]; 4], viewport: [f32; 2]) -> f32 {
    let row = |r: usize| {
        (view_proj[0][r] * view_proj[0][r]
            + view_proj[1][r] * view_proj[1][r]
            + view_proj[2][r] * view_proj[2][r])
            .sqrt()
    };
    0.5 * (row(0) * viewport[0] * 0.5 + row(1) * viewport[1] * 0.5)
}

fn finite_or(v: f32, d: f32) -> f32 {
    if v.is_finite() { v } else { d }
}

/// Builds the ribbon vertices of every slot of `history` into `out`
/// (triangle list, [`VERTICES_PER_SEGMENT`] per segment) and returns the
/// count; `scratch` holds one slot's points at a time (at least
/// [`TRAIL_CAPACITY`] long for full trails). Nothing is built when
/// `params` (sanitized) are disabled or fully transparent.
///
/// For a point `age_ms` old (`f = age_ms / length_ms`, `0..=1`) the alpha is
/// `opacity · (1 − fade · f)` and the half-width `radius · (1 − 0.5 · fade · f)`
/// world metres, expanded perpendicular to the path in screen space
/// (`viewport` pixels). A slot draws only with 2 or more points; a segment
/// with an end behind the camera (`w <= 0`) is skipped. Never allocates.
pub fn build_vertices(
    history: &TrailHistory,
    params: &TrailParams,
    view_proj: &[[f32; 4]; 4],
    viewport: [f32; 2],
    scratch: &mut [TrailPoint],
    out: &mut [TrailVertex],
) -> usize {
    let p = params.sanitized();
    let Some(newest) = history.last_tick() else {
        return 0;
    };
    if !p.enabled || p.opacity <= 0.0 || viewport[0] <= 0.0 || viewport[1] <= 0.0 {
        return 0;
    }
    let k = pixels_per_metre(view_proj, viewport);
    let half = [viewport[0] * 0.5, viewport[1] * 0.5];
    let mut count = 0usize;
    for slot in 0..MAX_BALLS {
        let n = history.collect(slot, p.length_ms, scratch);
        if n < 2 {
            continue;
        }
        let pts = &scratch[..n];
        let clip_of = |i: usize| mul_point(view_proj, pts[i].position);
        // Pixel position of point i (None behind the camera).
        let px = |i: usize| {
            let c = clip_of(i);
            (c[3] > 1e-6).then(|| [c[0] / c[3] * half[0], c[1] / c[3] * half[1]])
        };
        // Side offset (clip units, w-independent) and colour of point i.
        let corner = |i: usize| -> Option<([f32; 4], [f32; 2], [f32; 4])> {
            let c = clip_of(i);
            let here = px(i)?;
            let a = px(i.saturating_sub(1)).unwrap_or(here);
            let b = px((i + 1).min(n - 1)).unwrap_or(here);
            let mut t = [b[0] - a[0], b[1] - a[1]];
            let len = (t[0] * t[0] + t[1] * t[1]).sqrt();
            if len > 1e-6 && len.is_finite() {
                t = [t[0] / len, t[1] / len];
            } else {
                t = [1.0, 0.0];
            }
            let pt = &pts[i];
            let f = age_fraction(newest.saturating_sub(pt.tick), p.length_ms);
            let hw = finite_or(pt.radius, 0.0).max(0.0) * (1.0 - 0.5 * p.fade * f);
            let s = hw * k;
            let off = [-t[1] * s / half[0], t[0] * s / half[1]];
            let rgb = match p.color {
                TrailColor::BallTint => pt.tint.map(|v| finite_or(v, 0.0).clamp(0.0, 1.0)),
                TrailColor::Fixed(c) => c,
            };
            let alpha = p.opacity * (1.0 - p.fade * f);
            Some((c, off, [rgb[0], rgb[1], rgb[2], alpha]))
        };
        let mut prev = corner(0);
        for i in 1..n {
            let next = corner(i);
            if let (Some((ca, oa, ka)), Some((cb, ob, kb))) = (prev, next) {
                if count + VERTICES_PER_SEGMENT > out.len() {
                    return count;
                }
                let v = |c: [f32; 4], o: [f32; 2], s: f32, color: [f32; 4]| TrailVertex {
                    clip: [c[0] + o[0] * s, c[1] + o[1] * s, c[2], c[3]],
                    color,
                };
                let (am, ap) = (v(ca, oa, -1.0, ka), v(ca, oa, 1.0, ka));
                let (bm, bp) = (v(cb, ob, -1.0, kb), v(cb, ob, 1.0, kb));
                out[count..count + VERTICES_PER_SEGMENT].copy_from_slice(&[am, ap, bp, am, bp, bm]);
                count += VERTICES_PER_SEGMENT;
            }
            prev = next;
        }
    }
    count
}

fn make_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    color_format: wgpu::TextureFormat,
    depth: Option<(wgpu::TextureFormat, bool)>,
    blend: bool,
    samples: u32,
) -> wgpu::RenderPipeline {
    const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if blend {
            "ball trails"
        } else {
            "trail occluders"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: core::mem::size_of::<TrailVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ATTRIBUTES,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: depth.map(|(format, write)| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(write),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: samples,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: color_format,
                blend: blend.then_some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                // The trails keep the target's alpha (the HDR target's
                // coverage channel); occluders write everything.
                write_mask: if blend {
                    wgpu::ColorWrites::COLOR
                } else {
                    wgpu::ColorWrites::ALL
                },
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn layout_and_module(device: &wgpu::Device) -> (wgpu::PipelineLayout, wgpu::ShaderModule) {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ball trails"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ball trails"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    (layout, module)
}

/// Draws the trails of a [`TrailHistory`] over a colour target: one
/// alpha-over pipeline and a vertex buffer for every slot's full ring
/// ([`MAX_TRAIL_VERTICES`]), with its CPU staging array, all made in
/// [`new`](Self::new); drawing never grows them.
pub struct TrailRenderer {
    /// Depth-tested pipeline (`None` without a depth format).
    depth_pipeline: Option<wgpu::RenderPipeline>,
    /// Pipeline for passes without a depth attachment.
    plain_pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    staging: Box<[TrailVertex]>,
    scratch: Box<[TrailPoint]>,
    samples: u32,
    last_vertices: usize,
}

impl std::fmt::Debug for TrailRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrailRenderer")
            .field("samples", &self.samples)
            .field("depth", &self.depth_pipeline.is_some())
            .field("last_vertices", &self.last_vertices)
            .finish()
    }
}

impl TrailRenderer {
    /// A single-sample renderer drawing into `color_format` targets,
    /// depth-tested against `depth_format` depth attachments when given.
    pub fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: Option<wgpu::TextureFormat>,
    ) -> TrailRenderer {
        TrailRenderer::with_samples(device, color_format, depth_format, 1)
    }

    /// Like [`new`](Self::new) for targets of `samples` samples per pixel
    /// (MSAA; draw with [`draw_resolved`](Self::draw_resolved)). A count of
    /// 0 counts as 1.
    pub fn with_samples(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: Option<wgpu::TextureFormat>,
        samples: u32,
    ) -> TrailRenderer {
        let samples = samples.max(1);
        let (layout, module) = layout_and_module(device);
        let depth_pipeline = depth_format.map(|d| {
            make_pipeline(
                device,
                &module,
                &layout,
                color_format,
                Some((d, false)),
                true,
                samples,
            )
        });
        let plain_pipeline =
            make_pipeline(device, &module, &layout, color_format, None, true, samples);
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ball trail vertices"),
            size: (MAX_TRAIL_VERTICES * core::mem::size_of::<TrailVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        TrailRenderer {
            depth_pipeline,
            plain_pipeline,
            vertex_buffer,
            staging: vec![TrailVertex::default(); MAX_TRAIL_VERTICES].into_boxed_slice(),
            scratch: vec![TrailPoint::default(); TRAIL_CAPACITY].into_boxed_slice(),
            samples,
            last_vertices: 0,
        }
    }

    /// Samples per pixel of the targets this renderer draws into.
    #[must_use]
    pub fn sample_count(&self) -> u32 {
        self.samples
    }

    /// Whether this renderer can depth-test (it was built with a depth
    /// format).
    #[must_use]
    pub fn has_depth(&self) -> bool {
        self.depth_pipeline.is_some()
    }

    /// Length of the CPU staging array (vertices); fixed at
    /// [`MAX_TRAIL_VERTICES`].
    #[must_use]
    pub fn staging_capacity(&self) -> usize {
        self.staging.len()
    }

    /// Byte size of the GPU vertex buffer; fixed.
    #[must_use]
    pub fn vertex_buffer_size(&self) -> u64 {
        self.vertex_buffer.size()
    }

    /// Vertices drawn by the last [`draw`](Self::draw) (0 when it drew
    /// nothing).
    #[must_use]
    pub fn last_vertex_count(&self) -> usize {
        self.last_vertices
    }

    /// Draws every slot's trail over `color` (loaded, never cleared),
    /// depth-tested (compare `Less`, no depth write) against `depth` when
    /// given and this renderer has a depth format. The vertex upload uses
    /// `queue.write_buffer`, which takes effect at the next submit: one
    /// call per submitted command buffer. Records nothing when there is
    /// nothing to draw (trails off, fully transparent, empty history).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        color: &wgpu::TextureView,
        depth: Option<&wgpu::TextureView>,
        view_proj: &[[f32; 4]; 4],
        history: &TrailHistory,
        params: &TrailParams,
    ) {
        self.draw_resolved(
            encoder, queue, color, None, depth, view_proj, history, params,
        );
    }

    /// Like [`draw`](Self::draw) into a multisampled `color` (this
    /// renderer's [`sample_count`](Self::sample_count)) resolved into
    /// `resolve` at the end of the pass (`None`: no resolve).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_resolved(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        color: &wgpu::TextureView,
        resolve: Option<&wgpu::TextureView>,
        depth: Option<&wgpu::TextureView>,
        view_proj: &[[f32; 4]; 4],
        history: &TrailHistory,
        params: &TrailParams,
    ) {
        let size = color.texture().size();
        let n = build_vertices(
            history,
            params,
            view_proj,
            [size.width as f32, size.height as f32],
            &mut self.scratch,
            &mut self.staging,
        );
        self.last_vertices = n;
        if n == 0 {
            return;
        }
        queue.write_buffer(
            &self.vertex_buffer,
            0,
            bytemuck::cast_slice(&self.staging[..n]),
        );
        let (pipeline, depth) = match (&self.depth_pipeline, depth) {
            (Some(p), Some(d)) => (p, Some(d)),
            _ => (&self.plain_pipeline, None),
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ball trails"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: resolve,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: depth.map(|view| wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        let bytes = (n * core::mem::size_of::<TrailVertex>()) as u64;
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..bytes));
        pass.draw(0..n as u32, 0..1);
    }
}

/// The 36 clip-space vertices (12 triangles) of `b` under `view_proj`.
#[must_use]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn box_vertices(b: &TrailOccluder, view_proj: &[[f32; 4]; 4]) -> [TrailVertex; 36] {
    let (lo, hi) = (b.min, b.max);
    let corner = |i: usize| {
        [
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ]
    };
    // Faces as corner quads (bit 0 = x, bit 1 = y, bit 2 = z).
    const FACES: [[usize; 4]; 6] = [
        [0, 2, 6, 4], // -x
        [1, 3, 7, 5], // +x
        [0, 1, 5, 4], // -y
        [2, 3, 7, 6], // +y
        [0, 1, 3, 2], // -z
        [4, 5, 7, 6], // +z
    ];
    let mut out = [TrailVertex::default(); 36];
    let mut k = 0;
    for f in FACES {
        for i in [f[0], f[1], f[2], f[0], f[2], f[3]] {
            out[k] = TrailVertex {
                clip: mul_point(view_proj, corner(i)),
                color: b.color,
            };
            k += 1;
        }
    }
    out
}

/// Renders `occluders` (opaque, writing colour and depth, compare `Less`)
/// and then the trails of `history` with `params` into a
/// `width`×`height` RGBA8 unorm (not sRGB) image cleared to `clear` (depth
/// cleared to 1), and reads it back: tightly packed rows of `width · 4`
/// bytes, row 0 = top. `view_proj` follows
/// [`Camera`](crate::debug::Camera)'s convention (column-major,
/// `clip = view_proj · [x, y, z, 1]`, depth range `0..1`).
///
/// # Errors
/// A size of 0 or beyond the device limit ([`GpuError::InvalidArgument`]);
/// readback failures.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub fn render_offscreen(
    ctx: &GpuContext,
    width: u32,
    height: u32,
    clear: [f32; 4],
    view_proj: &[[f32; 4]; 4],
    occluders: &[TrailOccluder],
    history: &TrailHistory,
    params: &TrailParams,
) -> Result<Vec<u8>, GpuError> {
    let device = ctx.device();
    let max = device.limits().max_texture_dimension_2d;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(GpuError::InvalidArgument(format!(
            "image size {width}x{height} (each side must be 1..={max})"
        )));
    }
    let queue = ctx.queue();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = |label, format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let color = texture(
        "trail offscreen",
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let depth = texture(
        "trail offscreen depth",
        depth_format,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
    );
    let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("trail offscreen"),
    });
    let boxes: Vec<TrailVertex> = occluders
        .iter()
        .flat_map(|b| box_vertices(b, view_proj))
        .collect();
    let (layout, module) = layout_and_module(device);
    let occluder_pipeline = make_pipeline(
        device,
        &module,
        &layout,
        format,
        Some((depth_format, true)),
        false,
        1,
    );
    let box_buffer = (!boxes.is_empty()).then(|| {
        let b = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("trail occluders"),
            size: core::mem::size_of_val(&boxes[..]) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&b, 0, bytemuck::cast_slice(&boxes));
        b
    });
    {
        let [r, g, b, a] = clear.map(f64::from);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("trail offscreen clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(buf) = &box_buffer {
            pass.set_pipeline(&occluder_pipeline);
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..boxes.len() as u32, 0..1);
        }
    }
    let mut trails = TrailRenderer::new(device, format, Some(depth_format));
    trails.draw(
        &mut encoder,
        queue,
        &color_view,
        Some(&depth_view),
        view_proj,
        history,
        params,
    );
    read_texture(ctx, encoder, &color)
}

/// Copies an RGBA8 `texture` (usage `COPY_SRC`) into a tightly packed byte
/// vector after submitting `encoder`.
#[cfg(not(target_arch = "wasm32"))]
fn read_texture(
    ctx: &GpuContext,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
) -> Result<Vec<u8>, GpuError> {
    let device = ctx.device();
    let size = texture.size();
    let (width, height) = (size.width, size.height);
    let row = width as usize * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let padded = row.div_ceil(align) * align;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("trail readback"),
        size: crate::gpu::readback_buffer_size(device, padded, height)?,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    ctx.queue().submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    crate::gpu::finish_map(device, &readback, &rx, crate::gpu::READBACK_WAIT_TIMEOUT)?;
    let mut out = Vec::with_capacity(row * height as usize);
    {
        let mapped = readback
            .get_mapped_range(..)
            .map_err(|e| GpuError::Readback(format!("get_mapped_range: {e:?}")))?;
        for y in 0..height as usize {
            out.extend_from_slice(&mapped[y * padded..y * padded + row]);
        }
    }
    readback.unmap();
    Ok(out)
}
