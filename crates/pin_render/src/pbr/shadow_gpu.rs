//! GPU side of the shadows (#96 KP-016, REQ-VIS-004): the shadow uniform
//! of group 0 (binding 4), the shadow map or its 1×1 dummy (binding 5),
//! the comparison sampler (binding 6), and the depth-only pipelines of the
//! shadow pass. The maths lives in [`super::shadows`].

use super::math::Mat4;
use super::renderer::DEPTH_FORMAT;
use super::shadows::{
    KeyLight, LightFrame, MAX_BLOCKER_DISTANCE, MAX_SHADOW_SPHERES, ShadowDetail, ShadowSettings,
    ShadowSphere, fit_focus_frame, fit_light_frame,
};

/// The depth-only shadow shader (`vs_shadow`).
pub(crate) const SHADOW_SOURCE: &str = include_str!("shaders/shadow.wgsl");

/// Bits of `ShadowUniform::flags[0]` (`SHADOW_*` in `forward.wgsl`).
pub(crate) const FLAG_KEY_LIGHT: u32 = 1;
pub(crate) const FLAG_MAP: u32 = 2;
pub(crate) const FLAG_CONTACT: u32 = 4;
/// The focus map is bound and fitted ([`ShadowDetail::focus`]).
pub(crate) const FLAG_FOCUS: u32 = 8;
/// Contact-hardening filtering of the focus map ([`ShadowDetail::soft`]).
pub(crate) const FLAG_SOFT: u32 = 16;
/// The transmittance map is bound ([`ShadowDetail::transmissive`]).
pub(crate) const FLAG_TRANSMIT: u32 = 32;
/// Glossy coats reflect the contact spheres (the balls).
pub(crate) const FLAG_REFLECT: u32 = 64;

/// Format of the transmittance map: RGB the product of the transmissive
/// faces in front of the opaque focus map, A the light-space clip depth of
/// the farthest one (blended with `Max`).
pub(crate) const TRANSMIT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Group 0 binding 4 (`ShadowUniform` in `forward.wgsl`).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ShadowUniform {
    pub(crate) light_view_proj: Mat4,
    pub(crate) key_dir: [f32; 4],
    pub(crate) key_radiance: [f32; 4],
    pub(crate) right: [f32; 4],
    pub(crate) up: [f32; 4],
    pub(crate) forward: [f32; 4],
    /// depth bias, normal bias, contact strength, texel edge (metres).
    pub(crate) params: [f32; 4],
    /// clip depth per metre, texel edge in uv, PCF kernel radius, unused.
    pub(crate) map: [f32; 4],
    /// `FLAG_*` bits, unused, unused, sphere count.
    pub(crate) flags: [u32; 4],
    pub(crate) spheres: [[f32; 4]; MAX_SHADOW_SPHERES],
    /// World → focus-map clip (same depth row as `light_view_proj`).
    pub(crate) focus_view_proj: Mat4,
    /// Focus map texel edge (metres), texel edge in uv, key light size
    /// (`tan θ`), blocker search radius (metres).
    pub(crate) focus: [f32; 4],
    /// The clip-depth slab of the focus box (min, max) plus a margin of
    /// the blocker search depth; receivers outside it (the room floor far
    /// below the playfield) use the room map. zw unused.
    pub(crate) focus_depth: [f32; 4],
}

/// Bytes of [`ShadowUniform`].
pub(crate) const SHADOW_UNIFORM_BYTES: u64 = core::mem::size_of::<ShadowUniform>() as u64;
const _: () = assert!(SHADOW_UNIFORM_BYTES == 544);

const IDENTITY: Mat4 = super::math::IDENTITY;

impl ShadowUniform {
    /// Everything off (flags 0): the forward shader skips the whole block.
    pub(crate) const OFF: ShadowUniform = ShadowUniform {
        light_view_proj: IDENTITY,
        key_dir: [0.0; 4],
        key_radiance: [0.0; 4],
        right: [0.0; 4],
        up: [0.0; 4],
        forward: [0.0; 4],
        params: [0.0; 4],
        map: [0.0; 4],
        flags: [0; 4],
        spheres: [[0.0; 4]; MAX_SHADOW_SPHERES],
        focus_view_proj: IDENTITY,
        focus: [0.0; 4],
        focus_depth: [0.0; 4],
    };
}

/// What one frame's shadows need: the uniform and, when the shadow pass
/// runs, the light frame it renders with.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct ShadowFrame {
    pub(crate) uniform: ShadowUniform,
    pub(crate) pass: Option<LightFrame>,
    /// The focus map's frame when its pass runs ([`add_focus`]).
    pub(crate) focus: Option<LightFrame>,
}

/// Builds the frame's shadow uniform (GPU-free, unit-tested).
///
/// * `main`: the camera's main pass (`false`: probe faces through
///   `encode_to_target`, which render the key light unshadowed and no
///   contact shadows).
/// * `map_size`: the edge of the allocated map (0 = none).
/// * `bounds`: the opaque draws' world bounding box.
pub(crate) fn build_frame(
    settings: &ShadowSettings,
    key: Option<&KeyLight>,
    spheres: &[ShadowSphere],
    main: bool,
    map_size: u32,
    bounds: Option<([f32; 3], [f32; 3])>,
) -> ShadowFrame {
    let mut u = ShadowUniform::OFF;
    let mut pass = None;
    let mut bits = 0;
    let to_light = key.and_then(KeyLight::to_light);
    if let (Some(k), Some(l)) = (key, to_light) {
        bits |= FLAG_KEY_LIGHT;
        u.key_dir = [l[0], l[1], l[2], 0.0];
        let rad = k.radiance();
        u.key_radiance = [rad[0], rad[1], rad[2], 0.0];
        if main && settings.enabled && map_size > 0 {
            // An empty scene still fits (the footprint slab alone).
            if let Some(f) = fit_light_frame(k, bounds, map_size) {
                bits |= FLAG_MAP;
                u.light_view_proj = f.view_proj;
                u.right = [f.right[0], f.right[1], f.right[2], 0.0];
                u.up = [f.up[0], f.up[1], f.up[2], 0.0];
                u.forward = [f.forward[0], f.forward[1], f.forward[2], 0.0];
                u.params[3] = f.texel_world;
                u.map = [
                    1.0 / f.depth_range(),
                    1.0 / map_size as f32,
                    settings.filter.kernel_radius() as f32,
                    0.0,
                ];
                pass = Some(f);
            }
        }
        // The cabinet key is centred over the playfield. Pass its focus
        // to both main and reflection views in the unused axis components.
        if k.center.iter().all(|v| v.is_finite()) {
            u.right[3] = k.center[0];
            u.up[3] = k.center[1];
            u.forward[3] = k.center[2];
        }
    }
    if main && settings.contact_active() {
        let mut n = 0usize;
        for s in spheres.iter().filter(|s| s.is_valid()) {
            if n == MAX_SHADOW_SPHERES {
                break;
            }
            u.spheres[n] = [s.center[0], s.center[1], s.center[2], s.radius];
            n += 1;
        }
        if n > 0 {
            bits |= FLAG_CONTACT;
            u.flags[3] = n as u32;
        }
    }
    u.params[0] = settings.depth_bias;
    u.params[1] = settings.normal_bias;
    u.params[2] = settings.contact_strength;
    u.flags[0] = bits;
    ShadowFrame {
        uniform: u,
        pass,
        focus: None,
    }
}

/// Turns on the balls' reflections in glossy coats ([`FLAG_REFLECT`])
/// when `on` and the frame carries contact spheres (the main pass with
/// contact shadows): the forward shader mirrors exactly those spheres.
pub(crate) fn add_reflections(frame: &mut ShadowFrame, on: bool) {
    if on && frame.uniform.flags[0] & FLAG_CONTACT != 0 {
        frame.uniform.flags[0] |= FLAG_REFLECT;
    }
}

/// Adds the focus map to `frame` (GPU-free, unit-tested): when the room
/// map's pass runs, `detail.focus` is on, a focus map of `map_size` texels
/// exists and `focus_box` fits ([`fit_focus_frame`]), sets
/// [`FLAG_FOCUS`] (with [`FLAG_SOFT`] / [`FLAG_TRANSMIT`] as `detail`
/// asks), the focus view-projection and its texel sizes, the light size
/// and the blocker search radius (`light_size · MAX_BLOCKER_DISTANCE`).
pub(crate) fn add_focus(
    frame: &mut ShadowFrame,
    detail: &ShadowDetail,
    focus_box: Option<([f32; 3], [f32; 3])>,
    map_size: u32,
) {
    let detail = detail.clamped();
    let (Some(wide), Some(focus_box)) = (frame.pass.as_ref(), focus_box) else {
        return;
    };
    if !detail.focus || map_size == 0 {
        return;
    }
    let Some(f) = fit_focus_frame(wide, focus_box, map_size) else {
        return;
    };
    let u = &mut frame.uniform;
    u.flags[0] |= FLAG_FOCUS;
    if detail.soft {
        u.flags[0] |= FLAG_SOFT;
    }
    if detail.transmissive {
        u.flags[0] |= FLAG_TRANSMIT;
    }
    u.focus_view_proj = f.view_proj;
    u.focus = [
        f.texel_world,
        1.0 / map_size as f32,
        detail.light_size,
        detail.light_size * MAX_BLOCKER_DISTANCE,
    ];
    let (lo, hi) = focus_box;
    let mut z = [f32::INFINITY, f32::NEG_INFINITY];
    for k in 0..8 {
        let p = [
            if k & 1 == 0 { lo[0] } else { hi[0] },
            if k & 2 == 0 { lo[1] } else { hi[1] },
            if k & 4 == 0 { lo[2] } else { hi[2] },
        ];
        let c = f.project(p)[2];
        z = [z[0].min(c), z[1].max(c)];
    }
    let pad = MAX_BLOCKER_DISTANCE / f.depth_range();
    u.focus_depth = [z[0] - pad, z[1] + pad, 0.0, 0.0];
    frame.focus = Some(f);
}

/// The depth-only pipelines of the two vertex layouts (24- and 48-byte
/// strides), no culling (single-sided geometry casts from both sides).
pub(crate) struct ShadowPipelines {
    pub(crate) position_normal: wgpu::RenderPipeline,
    pub(crate) uv_tangent: wgpu::RenderPipeline,
}

fn make_pipelines(
    device: &wgpu::Device,
    pass_layout: &wgpu::BindGroupLayout,
    draw_layout: &wgpu::BindGroupLayout,
) -> ShadowPipelines {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pbr_shadow"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_SOURCE.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pbr shadow"),
        bind_group_layouts: &[Some(pass_layout), Some(draw_layout)],
        immediate_size: 0,
    });
    const ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
    let make = |label: &str, stride: u64| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: stride,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &ATTRIBUTES,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        })
    };
    ShadowPipelines {
        position_normal: make("pbr shadow", 24),
        uv_tangent: make("pbr shadow uv", 48),
    }
}

/// The pipelines of the transmittance pass (two vertex strides): each
/// transmissive face multiplies its [`sheet_transmittance`] into the
/// colour and raises the alpha to its clip depth (`Max`), depth-tested
/// against the opaque focus map without writing it.
///
/// [`sheet_transmittance`]: super::shadows::sheet_transmittance
fn make_transmit_pipelines(
    device: &wgpu::Device,
    pass_layout: &wgpu::BindGroupLayout,
    draw_layout: &wgpu::BindGroupLayout,
) -> ShadowPipelines {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pbr shadow transmit"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_SOURCE.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pbr shadow transmit"),
        bind_group_layouts: &[Some(pass_layout), Some(draw_layout)],
        immediate_size: 0,
    });
    const ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
    let make = |label: &str, stride: u64| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: stride,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &ATTRIBUTES,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_transmit"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: TRANSMIT_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::Src,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Max,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    ShadowPipelines {
        position_normal: make("pbr shadow transmit", 24),
        uv_tangent: make("pbr shadow transmit uv", 48),
    }
}

/// An allocated shadow map.
pub(crate) struct ShadowMap {
    pub(crate) size: u32,
    pub(crate) view: wgpu::TextureView,
}

/// The renderer's shadow state and resources.
pub(crate) struct ShadowResources {
    pub(crate) settings: ShadowSettings,
    pub(crate) key_light: Option<KeyLight>,
    pub(crate) spheres: [ShadowSphere; MAX_SHADOW_SPHERES],
    pub(crate) sphere_count: usize,
    /// Group 0 binding 4 (also the shadow pass's group 0 binding 0).
    pub(crate) buffer: wgpu::Buffer,
    pub(crate) sampler: wgpu::Sampler,
    /// The 1×1 depth texture bound while no map exists.
    dummy: wgpu::TextureView,
    pub(crate) map: Option<ShadowMap>,
    pass_layout: wgpu::BindGroupLayout,
    pub(crate) pass_bind: wgpu::BindGroup,
    pub(crate) pipelines: Option<ShadowPipelines>,
    /// Playfield detail (clamped) and the focus box it is fitted to.
    pub(crate) detail: ShadowDetail,
    pub(crate) focus_box: Option<([f32; 3], [f32; 3])>,
    /// Glossy coats reflect the balls ([`add_reflections`]).
    pub(crate) reflections: bool,
    /// The focus map (same size as the room map) while `detail.focus`.
    pub(crate) focus_map: Option<ShadowMap>,
    /// The transmittance map ([`TRANSMIT_FORMAT`], same size) while
    /// `detail.transmissive`.
    pub(crate) transmit: Option<ShadowMap>,
    dummy_transmit: wgpu::TextureView,
    /// The focus passes' view-projection (group 0 binding 0 of the shadow
    /// pipelines).
    pub(crate) focus_buffer: wgpu::Buffer,
    pub(crate) focus_pass_bind: wgpu::BindGroup,
    pub(crate) transmit_pipelines: Option<ShadowPipelines>,
}

fn transmit_texture(
    device: &wgpu::Device,
    label: &str,
    size: u32,
    render: bool,
) -> wgpu::TextureView {
    let mut usage = wgpu::TextureUsages::TEXTURE_BINDING;
    if render {
        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    device
        .create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some(label),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TRANSMIT_FORMAT,
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn depth_texture(device: &wgpu::Device, label: &str, size: u32, render: bool) -> wgpu::TextureView {
    let mut usage = wgpu::TextureUsages::TEXTURE_BINDING;
    if render {
        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    device
        .create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some(label),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

impl ShadowResources {
    /// Shadows off, no key light, no spheres; a dummy map.
    pub(crate) fn new(device: &wgpu::Device) -> ShadowResources {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr shadow uniform"),
            size: SHADOW_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pbr shadow comparison"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let pass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr shadow pass"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(64),
                },
                count: None,
            }],
        });
        let pass_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr shadow pass"),
            layout: &pass_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let focus_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr shadow focus"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let focus_pass_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr shadow focus pass"),
            layout: &pass_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: focus_buffer.as_entire_binding(),
            }],
        });
        ShadowResources {
            settings: ShadowSettings::OFF,
            key_light: None,
            spheres: [ShadowSphere {
                center: [0.0; 3],
                radius: 0.0,
            }; MAX_SHADOW_SPHERES],
            sphere_count: 0,
            buffer,
            sampler,
            dummy: depth_texture(device, "pbr shadow dummy", 1, false),
            map: None,
            pass_layout,
            pass_bind,
            pipelines: None,
            detail: ShadowDetail::OFF,
            reflections: false,
            focus_box: None,
            focus_map: None,
            transmit: None,
            dummy_transmit: transmit_texture(device, "pbr shadow transmit dummy", 1, false),
            focus_buffer,
            focus_pass_bind,
            transmit_pipelines: None,
        }
    }

    /// The view bound at group 0 binding 7: the focus map, or the 1×1
    /// dummy depth texture.
    pub(crate) fn bound_focus_view(&self) -> &wgpu::TextureView {
        self.focus_map.as_ref().map_or(&self.dummy, |m| &m.view)
    }

    /// The view bound at group 0 binding 8: the transmittance map, or its
    /// 1×1 dummy.
    pub(crate) fn bound_transmit_view(&self) -> &wgpu::TextureView {
        self.transmit
            .as_ref()
            .map_or(&self.dummy_transmit, |m| &m.view)
    }

    /// The view bound at group 0 binding 5: the map, or the 1×1 dummy.
    pub(crate) fn bound_view(&self) -> &wgpu::TextureView {
        self.map.as_ref().map_or(&self.dummy, |m| &m.view)
    }

    /// Applies `settings` (already clamped): allocates the map at
    /// `min(map_size, max_side)` when enabled and the size changed, drops
    /// it when disabled, builds the pipelines on the first enable. Returns
    /// whether the bound view changed (group 0 must be rebuilt).
    ///
    /// `detail` (clamped) adds the focus map (`focus`) and the
    /// transmittance map (`transmissive`), both of the room map's size,
    /// and drops them when off.
    pub(crate) fn apply(
        &mut self,
        device: &wgpu::Device,
        draw_layout: &wgpu::BindGroupLayout,
        settings: ShadowSettings,
        detail: ShadowDetail,
        max_side: u32,
    ) -> bool {
        self.settings = settings;
        self.detail = detail.clamped();
        if !settings.enabled {
            let a = self.map.take().is_some();
            let b = self.focus_map.take().is_some();
            let c = self.transmit.take().is_some();
            return a || b || c;
        }
        if self.pipelines.is_none() {
            self.pipelines = Some(make_pipelines(device, &self.pass_layout, draw_layout));
        }
        let size = settings.map_size.min(prev_power_of_two(max_side.max(1)));
        let mut changed = false;
        if !self.map.as_ref().is_some_and(|m| m.size == size) {
            self.map = Some(ShadowMap {
                size,
                view: depth_texture(device, "pbr shadow map", size, true),
            });
            changed = true;
        }
        if !self.detail.focus {
            changed |= self.focus_map.take().is_some();
        } else if !self.focus_map.as_ref().is_some_and(|m| m.size == size) {
            self.focus_map = Some(ShadowMap {
                size,
                view: depth_texture(device, "pbr shadow focus map", size, true),
            });
            changed = true;
        }
        if !self.detail.transmissive {
            changed |= self.transmit.take().is_some();
        } else {
            if self.transmit_pipelines.is_none() {
                self.transmit_pipelines = Some(make_transmit_pipelines(
                    device,
                    &self.pass_layout,
                    draw_layout,
                ));
            }
            if !self.transmit.as_ref().is_some_and(|m| m.size == size) {
                self.transmit = Some(ShadowMap {
                    size,
                    view: transmit_texture(device, "pbr shadow transmit map", size, true),
                });
                changed = true;
            }
        }
        changed
    }

    /// The contact spheres currently set.
    pub(crate) fn spheres(&self) -> &[ShadowSphere] {
        &self.spheres[..self.sphere_count]
    }

    /// Stores the first valid [`MAX_SHADOW_SPHERES`] of `spheres`.
    pub(crate) fn set_spheres(&mut self, spheres: &[ShadowSphere]) {
        self.sphere_count = 0;
        for s in spheres
            .iter()
            .filter(|s| s.is_valid())
            .take(MAX_SHADOW_SPHERES)
        {
            self.spheres[self.sphere_count] = *s;
            self.sphere_count += 1;
        }
    }
}

/// The largest power of two `<= x` (`x >= 1`).
pub(crate) fn prev_power_of_two(x: u32) -> u32 {
    1 << (31 - x.max(1).leading_zeros())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> KeyLight {
        KeyLight {
            direction: [0.3, 0.0, -1.0],
            color: [1.0, 0.9, 0.8],
            irradiance: 2.0,
            center: [0.0; 3],
            radius: 0.5,
        }
    }

    /// The playfield focus map: flags follow the detail; it is fitted only
    /// with a room map, a box and `focus`; its depth slab holds every
    /// corner of the box with the blocker-search margin and leaves out a
    /// receiver far below it (the room floor keeps the room map).
    #[test]
    fn focus_frame_flags_and_depth_slab() {
        let k = key();
        let on = ShadowSettings {
            enabled: true,
            ..ShadowSettings::OFF
        };
        let room = Some(([-1.0, -1.0, -0.9], [1.0, 1.0, 0.2]));
        let focus = ([-0.3, -0.5, 0.0], [0.3, 0.5, 0.1]);
        let detail = ShadowDetail {
            focus: true,
            soft: true,
            light_size: 0.1,
            transmissive: true,
        };
        let mut f = build_frame(&on, Some(&k), &[], true, 1024, room);
        add_focus(&mut f, &ShadowDetail::OFF, Some(focus), 1024);
        assert!(f.focus.is_none());
        assert_eq!(
            f.uniform.flags[0] & (FLAG_FOCUS | FLAG_SOFT | FLAG_TRANSMIT),
            0
        );
        add_focus(&mut f, &detail, None, 1024);
        assert!(f.focus.is_none());
        let mut off = build_frame(&ShadowSettings::OFF, Some(&k), &[], true, 0, room);
        add_focus(&mut off, &detail, Some(focus), 1024);
        assert!(off.focus.is_none());
        add_focus(&mut f, &detail, Some(focus), 1024);
        assert_eq!(
            f.uniform.flags[0] & (FLAG_FOCUS | FLAG_SOFT | FLAG_TRANSMIT),
            FLAG_FOCUS | FLAG_SOFT | FLAG_TRANSMIT
        );
        let ff = f.focus.as_ref().unwrap();
        let [lo, hi, ..] = f.uniform.focus_depth;
        let pad = MAX_BLOCKER_DISTANCE / ff.depth_range();
        for p in [focus.0, focus.1, [0.3, -0.5, 0.0], [-0.3, 0.5, 0.1]] {
            let z = ff.project(p)[2];
            assert!(
                z >= lo + 0.99 * pad && z <= hi - 0.99 * pad,
                "{z} in {lo}..{hi}"
            );
        }
        let floor = ff.project([0.0, 0.0, -0.8])[2];
        assert!(floor > hi, "floor {floor} beyond {hi}");
        assert_eq!(f.uniform.focus[2], 0.1);
        assert_eq!(f.uniform.focus[1], 1.0 / 1024.0);
    }

    /// REQ-VIS-004: everything off gives the all-zero flags the forward
    /// shader tests once (byte-identical off).
    #[test]
    fn req_vis_004_off_uniform_has_no_flags() {
        let f = build_frame(&ShadowSettings::OFF, None, &[], true, 0, None);
        assert_eq!(f.uniform.flags, [0; 4]);
        assert!(f.pass.is_none());
        let ball = ShadowSphere {
            center: [0.0, 0.0, 0.01],
            radius: 0.01,
        };
        // Spheres without `enabled`: still off.
        let f = build_frame(&ShadowSettings::OFF, None, &[ball], true, 0, None);
        assert_eq!(f.uniform.flags[0], 0);
        // An invalid key light is ignored.
        let mut k = key();
        k.direction = [0.0; 3];
        let f = build_frame(&ShadowSettings::OFF, Some(&k), &[], true, 0, None);
        assert_eq!(f.uniform.flags[0], 0);
    }

    /// REQ-VIS-004: the key light alone is an unshadowed directional
    /// light; enabled with a map adds the map; spheres add the contact
    /// term (main pass only); probe faces get the unshadowed key light.
    /// Coat reflections need the contact spheres: the flag is set only
    /// when asked for and the frame carries spheres (the main pass with
    /// contact shadows), and it adds nothing else.
    #[test]
    fn coat_reflections_follow_the_contact_spheres() {
        let k = key();
        let on = ShadowSettings {
            enabled: true,
            ..ShadowSettings::OFF
        };
        let ball = ShadowSphere {
            center: [0.0, 0.0, 0.01],
            radius: 0.01,
        };
        let bounds = Some(([-0.5, -0.5, 0.0], [0.5, 0.5, 0.1]));
        let with = build_frame(&on, Some(&k), &[ball], true, 1024, bounds);
        assert_ne!(with.uniform.flags[0] & FLAG_CONTACT, 0);
        let mut f = with;
        add_reflections(&mut f, false);
        assert_eq!(f, with);
        add_reflections(&mut f, true);
        assert_eq!(f.uniform.flags[0], with.uniform.flags[0] | FLAG_REFLECT);
        f.uniform.flags[0] &= !FLAG_REFLECT;
        assert_eq!(f, with);
        for spheres in [&[][..], &[ball][..]] {
            for (main, settings) in [(true, ShadowSettings::OFF), (false, on)] {
                let mut f = build_frame(&settings, Some(&k), spheres, main, 1024, bounds);
                add_reflections(&mut f, true);
                assert_eq!(f.uniform.flags[0] & FLAG_REFLECT, 0);
            }
        }
        let mut f = build_frame(&on, Some(&k), &[], true, 1024, bounds);
        add_reflections(&mut f, true);
        assert_eq!(f.uniform.flags[0] & FLAG_REFLECT, 0);
    }

    #[test]
    fn req_vis_004_flags_follow_settings() {
        let k = key();
        let f = build_frame(&ShadowSettings::OFF, Some(&k), &[], true, 0, None);
        assert_eq!(f.uniform.flags[0], FLAG_KEY_LIGHT);
        let l = k.to_light().unwrap();
        assert_eq!(&f.uniform.key_dir[..3], &l);
        assert_eq!(f.uniform.key_radiance, [2.0, 1.8, 1.6, 0.0]);
        let on = ShadowSettings {
            enabled: true,
            filter: super::super::shadows::ShadowFilter::Pcf5x5,
            ..ShadowSettings::OFF
        };
        let ball = ShadowSphere {
            center: [0.0, 0.0, 0.01],
            radius: 0.01,
        };
        let bad = ShadowSphere {
            center: [0.0; 3],
            radius: -1.0,
        };
        let bounds = Some(([-0.5, -0.5, 0.0], [0.5, 0.5, 0.1]));
        let f = build_frame(&on, Some(&k), &[bad, ball], true, 1024, bounds);
        assert_eq!(
            f.uniform.flags,
            [FLAG_KEY_LIGHT | FLAG_MAP | FLAG_CONTACT, 0, 0, 1]
        );
        assert_eq!(f.uniform.spheres[0], [0.0, 0.0, 0.01, 0.01]);
        assert_eq!(f.uniform.map[1], 1.0 / 1024.0);
        assert_eq!(f.uniform.map[2], 2.0);
        let pass = f.pass.unwrap();
        assert_eq!(pass.texel_world, 1.0 / 1024.0);
        assert_eq!(f.uniform.light_view_proj, pass.view_proj);
        assert_eq!(
            f.uniform.params,
            [
                on.depth_bias,
                on.normal_bias,
                on.contact_strength,
                pass.texel_world
            ]
        );
        // Probe faces: the key light only.
        let f = build_frame(&on, Some(&k), &[ball], false, 1024, bounds);
        assert_eq!(f.uniform.flags[0], FLAG_KEY_LIGHT);
        assert!(f.pass.is_none());
        // Contact without a key light: the ambient term only.
        let f = build_frame(&on, None, &[ball], true, 1024, bounds);
        assert_eq!(f.uniform.flags[0], FLAG_CONTACT);
        // More spheres than the cap.
        let many = [ball; MAX_SHADOW_SPHERES + 3];
        let f = build_frame(&on, None, &many, true, 1024, bounds);
        assert_eq!(f.uniform.flags[3], MAX_SHADOW_SPHERES as u32);
        // contact_shadows off.
        let no_contact = ShadowSettings {
            contact_shadows: false,
            ..on
        };
        let f = build_frame(&no_contact, None, &[ball], true, 1024, bounds);
        assert_eq!(f.uniform.flags[0], 0);
        // An unshadowable key light (radius 0) is still a light.
        let mut k0 = k;
        k0.radius = 0.0;
        let f = build_frame(&on, Some(&k0), &[], true, 1024, bounds);
        assert_eq!(f.uniform.flags[0], FLAG_KEY_LIGHT);
    }

    #[test]
    fn prev_power_of_two_rounds_down() {
        assert_eq!(prev_power_of_two(0), 1);
        assert_eq!(prev_power_of_two(1), 1);
        assert_eq!(prev_power_of_two(2048), 2048);
        assert_eq!(prev_power_of_two(3000), 2048);
        assert_eq!(prev_power_of_two(u32::MAX), 1 << 31);
    }
}
