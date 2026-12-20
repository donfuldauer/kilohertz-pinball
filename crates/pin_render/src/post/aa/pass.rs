//! GPU side of the post-process AA pass: its pipelines and the scene-size
//! display intermediate the composite writes for it.

use super::POST_AA_SOURCE;
use crate::post::upscale::DISPLAY_FORMAT;

/// A scene-size display intermediate and its input bind group.
struct Input {
    size: (u32, u32),
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// Pipelines (built on first use) and the input intermediate.
pub(in crate::post) struct PostAaPass {
    /// Output format of the chain and whether it is sRGB.
    output_format: wgpu::TextureFormat,
    srgb_output: bool,
    /// Built by [`prepare`](Self::prepare).
    pipelines: Option<Pipelines>,
    /// The composite's target (the pass input).
    input: Option<Input>,
    /// The pass output before the bilinear upscale (built on first use).
    mid: Option<Input>,
}

struct Pipelines {
    /// AA into [`DISPLAY_FORMAT`] (the upscalers' input).
    to_display: wgpu::RenderPipeline,
    /// AA into the output format (same size).
    to_output: wgpu::RenderPipeline,
    /// Bilinear upscale of the AA result into the output format.
    bilinear: wgpu::RenderPipeline,
}

/// Where [`PostAaPass::encode`] writes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(in crate::post) enum AaTarget {
    /// A scene-size [`DISPLAY_FORMAT`] view (the edge-adaptive / area
    /// upscaler's input).
    Display,
    /// A scene-size view of the output format.
    Output,
    /// A larger view of the output format: the AA result is upscaled
    /// bilinearly (the [`Bilinear`](crate::post::Upscaler::Bilinear)
    /// upscaler with post-process AA).
    Bilinear,
}

fn input(
    device: &wgpu::Device,
    tex_layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    label: &str,
    scene: (u32, u32),
) -> Input {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some(label),
        size: wgpu::Extent3d {
            width: scene.0,
            height: scene.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DISPLAY_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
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
    Input {
        size: scene,
        view,
        group,
    }
}

impl PostAaPass {
    /// A pass for a chain writing `output_format` (`srgb_output`: the format
    /// encodes sRGB on write). Creates nothing on the GPU yet.
    pub(in crate::post) fn new(output_format: wgpu::TextureFormat, srgb_output: bool) -> Self {
        PostAaPass {
            output_format,
            srgb_output,
            pipelines: None,
            input: None,
            mid: None,
        }
    }

    /// Builds the pipelines (once) and the scene-size input (when the size
    /// changed), and the scene-size intermediate of the bilinear upscale
    /// when `bilinear`. `tex_layout` / `sampler` are the post chain's input layout
    /// (texture, texture, filtering sampler) and its linear clamp sampler.
    pub(in crate::post) fn prepare(
        &mut self,
        device: &wgpu::Device,
        tex_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        scene: (u32, u32),
        bilinear: bool,
    ) {
        if self.pipelines.is_none() {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("post_aa"),
                source: wgpu::ShaderSource::Wgsl(POST_AA_SOURCE.into()),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("post aa"),
                bind_group_layouts: &[Some(tex_layout)],
                immediate_size: 0,
            });
            let pipeline = |entry: &str, format| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("post aa"),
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
            let (aa, up) = if self.srgb_output {
                ("fs_post_aa_srgb", "fs_bilinear_srgb")
            } else {
                ("fs_post_aa", "fs_bilinear")
            };
            self.pipelines = Some(Pipelines {
                to_display: pipeline("fs_post_aa", DISPLAY_FORMAT),
                to_output: pipeline(aa, self.output_format),
                bilinear: pipeline(up, self.output_format),
            });
        }
        if self.input.as_ref().is_none_or(|i| i.size != scene) {
            self.input = Some(input(device, tex_layout, sampler, "post aa input", scene));
        }
        if bilinear && self.mid.as_ref().is_none_or(|i| i.size != scene) {
            self.mid = Some(input(device, tex_layout, sampler, "post aa mid", scene));
        }
    }

    /// The scene-size display intermediate the composite writes (after
    /// [`prepare`](Self::prepare)).
    pub(in crate::post) fn input_view(&self) -> &wgpu::TextureView {
        &self.input.as_ref().expect("prepare creates the input").view
    }

    /// Encodes the pass from the input into `target` (see [`AaTarget`];
    /// [`AaTarget::Bilinear`] encodes the AA pass into the intermediate,
    /// then the upscale into `target`).
    pub(in crate::post) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        kind: AaTarget,
        target: &wgpu::TextureView,
    ) {
        let p = self.pipelines.as_ref().expect("prepare builds them");
        let input = self.input.as_ref().expect("prepare creates the input");
        match kind {
            AaTarget::Display => draw(encoder, &p.to_display, &input.group, target),
            AaTarget::Output => draw(encoder, &p.to_output, &input.group, target),
            AaTarget::Bilinear => {
                let mid = self.mid.as_ref().expect("prepare creates it");
                draw(encoder, &p.to_display, &input.group, &mid.view);
                draw(encoder, &p.bilinear, &mid.group, target);
            }
        }
    }
}

/// One full-screen triangle with `pipeline` reading `group` into `target`.
fn draw(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
    target: &wgpu::TextureView,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("post aa"),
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
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}
