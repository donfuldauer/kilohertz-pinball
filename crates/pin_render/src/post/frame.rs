//! The whole frame: reflections, PBR and the post chain.

use super::{AaResolution, LdrImage, MotionBall, PostChain, PostConfig, PostFrame};
use crate::gpu::{GpuContext, GpuError};
use crate::pbr::{FrameDesc, HdrImage, PbrRenderer};
use crate::reflections::{
    MAX_PROBES, OctahedralProbes, ProbeConfig, ProbeStats, ReflectionSource, ReflectiveBall,
};

/// A ball in a [`FrameRenderer`] frame: its draw (index into
/// [`FrameDesc::draws`]), centre, velocity (world, SI) and radius.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SceneBall {
    /// Index of the ball's draw in [`FrameDesc::draws`].
    pub draw: usize,
    /// Centre (m).
    pub position: [f32; 3],
    /// Velocity (m/s).
    pub velocity: [f32; 3],
    /// Radius (m).
    pub radius: f32,
}

/// What [`FrameRenderer::render`] reads back.
#[derive(Clone, Debug)]
pub struct RenderedFrame {
    /// The display image (after the post chain).
    pub ldr: LdrImage,
    /// The PBR output with reflections, before post (linear RGB).
    /// Motion visibility metadata stays internal to the post pass. The
    /// readback of a motion frame has opaque alpha. Raw: specular
    /// peaks are not firefly-clamped here (a roughness-0.06 chrome
    /// highlight reaches ~1.5·10⁴), only the f16 range is. The clamp
    /// ([`BloomConfig::firefly_clamp`](super::BloomConfig::firefly_clamp))
    /// and tone mapping happen in the [`PostChain`]; anything that shows
    /// or encodes the frame (display, screenshots, 8-bit goldens) must go
    /// through the chain ([`ldr`](Self::ldr), or
    /// `PostChain::render_to_hdr` for a linear composite). Use this field
    /// only for analytic radiance checks.
    pub hdr: HdrImage,
    /// Reflection budget counters after this frame.
    pub probes: ProbeStats,
}

/// PBR + reflections + post for one view.
///
/// Per frame ([`step`](Self::step)): the reflection source prepares
/// (probe captures, each submitted on its own), then one command buffer
/// holds the main PBR pass (MSAA per [`PostConfig::aa`]) and the post chain
/// into the chain's output texture.
///
/// The constructors apply the configuration's AA mode as resolved by the
/// device's [`AaCapabilities`](super::AaCapabilities) (an unsupported mode
/// falls back with a reason instead of failing; see
/// [`aa_resolution`](Self::aa_resolution)).
pub struct FrameRenderer {
    pbr: PbrRenderer,
    reflections: Box<dyn ReflectionSource>,
    post: PostChain,
    reflective: Vec<ReflectiveBall>,
    motion: Vec<MotionBall>,
    aa_resolution: AaResolution,
}

impl FrameRenderer {
    /// A `width`×`height` renderer with octahedral probes
    /// ([`ProbeConfig::default`]) and `config`; output `Rgba8Unorm`.
    pub fn new(
        ctx: &GpuContext,
        width: u32,
        height: u32,
        config: PostConfig,
    ) -> Result<FrameRenderer, GpuError> {
        let pbr = PbrRenderer::new(ctx, width, height)?;
        let probes = OctahedralProbes::new(ctx, &pbr, ProbeConfig::default())?;
        Self::assemble(ctx, pbr, Box::new(probes), config)
    }

    /// Like [`new`](Self::new) with a reflection source built for the
    /// renderer's PBR pass (`make` gets the PBR renderer to take its
    /// [`reflection_layout`](PbrRenderer::reflection_layout) from).
    pub fn with_reflections(
        ctx: &GpuContext,
        width: u32,
        height: u32,
        config: PostConfig,
        make: impl FnOnce(&PbrRenderer) -> Result<Box<dyn ReflectionSource>, GpuError>,
    ) -> Result<FrameRenderer, GpuError> {
        let pbr = PbrRenderer::new(ctx, width, height)?;
        let source = make(&pbr)?;
        Self::assemble(ctx, pbr, source, config)
    }

    fn assemble(
        ctx: &GpuContext,
        mut pbr: PbrRenderer,
        reflections: Box<dyn ReflectionSource>,
        config: PostConfig,
    ) -> Result<FrameRenderer, GpuError> {
        let (w, h) = pbr.size();
        let aa_resolution = pbr.aa_capabilities().resolve(config.aa);
        let config = PostConfig {
            aa: aa_resolution.mode,
            ..config
        };
        pbr.set_msaa_samples(config.aa.samples())?;
        let mut post = PostChain::new(ctx, w, h, wgpu::TextureFormat::Rgba8Unorm)?;
        post.set_config(config);
        Ok(FrameRenderer {
            pbr,
            reflections,
            post,
            reflective: Vec::with_capacity(MAX_PROBES),
            motion: Vec::with_capacity(MAX_PROBES),
            aa_resolution,
        })
    }

    /// The PBR renderer (upload meshes with [`pbr_mut`](Self::pbr_mut)).
    pub fn pbr(&self) -> &PbrRenderer {
        &self.pbr
    }

    /// The PBR renderer, mutable.
    pub fn pbr_mut(&mut self) -> &mut PbrRenderer {
        &mut self.pbr
    }

    /// The post chain.
    pub fn post(&self) -> &PostChain {
        &self.post
    }

    /// The post chain, mutable (prefer [`set_config`](Self::set_config),
    /// which also applies the AA mode).
    pub fn post_mut(&mut self) -> &mut PostChain {
        &mut self.post
    }

    /// The reflection source.
    pub fn reflections(&self) -> &dyn ReflectionSource {
        self.reflections.as_ref()
    }

    /// Replaces the post configuration and applies its AA mode (strict: an
    /// AA mode the device does not support is refused with
    /// [`GpuError::InvalidArgument`] carrying the reason, and nothing
    /// changes; use [`set_config_resolved`](Self::set_config_resolved) to
    /// fall back instead).
    pub fn set_config(&mut self, config: PostConfig) -> Result<(), GpuError> {
        self.pbr
            .aa_capabilities()
            .check(config.aa)
            .map_err(GpuError::InvalidArgument)?;
        self.pbr.set_msaa_samples(config.aa.samples())?;
        self.post.set_config(config);
        self.aa_resolution = AaResolution::exact(config.aa);
        Ok(())
    }

    /// Replaces the post configuration, resolving its AA mode against the
    /// device's [`AaCapabilities`](super::AaCapabilities) first: an
    /// unsupported MSAA count falls back to the next lower supported one
    /// (else `Off`), and the effective mode is applied to the PBR pass and
    /// the post chain. Returns the resolution (requested mode, applied mode,
    /// reason) so the caller can show why. Only render targets and pipelines
    /// are rebuilt (no device or surface change).
    pub fn set_config_resolved(&mut self, config: PostConfig) -> Result<AaResolution, GpuError> {
        let resolution = self.pbr.aa_capabilities().resolve(config.aa);
        self.set_config(PostConfig {
            aa: resolution.mode,
            ..config
        })?;
        self.aa_resolution = resolution.clone();
        Ok(resolution)
    }

    /// How the last configuration's AA mode was applied (by the
    /// constructor, [`set_config`](Self::set_config) or
    /// [`set_config_resolved`](Self::set_config_resolved)).
    pub fn aa_resolution(&self) -> &AaResolution {
        &self.aa_resolution
    }

    /// Resizes the PBR and post targets.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), GpuError> {
        self.pbr.resize(width, height)?;
        self.post.resize(width, height)
    }

    /// Renders one frame (reflections, PBR, post into
    /// [`PostChain::output_view`]) and submits it, without readback.
    pub fn step(
        &mut self,
        ctx: &GpuContext,
        frame: &FrameDesc<'_>,
        balls: &[SceneBall],
    ) -> Result<ProbeStats, GpuError> {
        self.step_with_coverage(ctx, frame, balls)
            .map(|(stats, _)| stats)
    }

    // Return whether this frame's HDR alpha carries motion metadata.
    fn step_with_coverage(
        &mut self,
        ctx: &GpuContext,
        frame: &FrameDesc<'_>,
        balls: &[SceneBall],
    ) -> Result<(ProbeStats, bool), GpuError> {
        self.reflective.clear();
        self.motion.clear();
        for b in balls {
            self.reflective.push(ReflectiveBall {
                position: b.position,
                radius: b.radius,
                draw: b.draw,
            });
            self.motion.push(MotionBall {
                position: b.position,
                velocity: b.velocity,
                radius: b.radius,
            });
        }
        self.reflections
            .prepare(ctx, &mut self.pbr, frame, &self.reflective)?;
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        self.post.set_motion_draws(
            &mut self.pbr,
            balls.iter().enumerate().map(|(i, ball)| (ball.draw, i)),
        );
        // Main PBR encoding drains the tags into the per-draw uniforms.
        let coverage = !self.pbr.motion_draws().is_empty();
        let binding = self.reflections.binding();
        self.pbr
            .encode_reflected(&mut encoder, frame, Some(&binding));
        let post_frame = PostFrame {
            camera: frame.camera,
            balls: &self.motion,
        };
        let out = self.post.output_view().clone();
        self.post
            .encode(&mut encoder, self.pbr.hdr_view(), &post_frame, &out);
        // The uniforms now own the tags. Standalone draws via pbr_mut()
        // and post_mut() must start with ordinary RGBA.
        self.post.set_motion_draws(&mut self.pbr, []);
        ctx.queue().submit([encoder.finish()]);
        Ok((self.reflections.stats(), coverage))
    }

    /// [`step`](Self::step), then reads back the display image and the
    /// PBR output.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render(
        &mut self,
        ctx: &GpuContext,
        frame: &FrameDesc<'_>,
        balls: &[SceneBall],
    ) -> Result<RenderedFrame, GpuError> {
        let (probes, coverage) = self.step_with_coverage(ctx, frame, balls)?;
        let ldr = self.post.read_ldr(ctx)?;
        let mut hdr = super::readback::read_hdr_layer(ctx, self.pbr.hdr_texture(), 0)?;
        if coverage {
            // The post shader consumes signed ball tags and occluder
            // depths in the attachment's alpha lane. The scene is opaque
            // after composition. Restore its alpha on the host copy only.
            for pixel in &mut hdr.pixels {
                pixel[3] = 1.0;
            }
        }
        Ok(RenderedFrame { ldr, hdr, probes })
    }
}
