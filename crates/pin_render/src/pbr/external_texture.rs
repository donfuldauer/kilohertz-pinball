//! Live GPU textures as material emission (#115 KP-034, REQ-VIEW-002).
//!
//! [`PbrRenderer::create_material_textures`] uploads CPU images; the 3D
//! backbox needs the display textures that the display renderers redraw on
//! the GPU (`pin_render::displays::{BackglassTexture, ScoreTexture}`) bound
//! as the emissive texture of a material, without a CPU readback. This adds
//! one constructor that binds a caller's `wgpu::TextureView` in the
//! emissive slot of group 3; everything else (the id type, the textured
//! pipelines, [`PbrRenderer::encode_textured`]) is shared with the image
//! path, so a constant texture bound here renders like the same constant
//! image uploaded through [`PbrRenderer::create_material_textures`].

use super::renderer::{PbrRenderer, material_bind_group};
use super::texture::MaterialTexturesId;
use crate::gpu::GpuError;

/// An emissive panel seen in a plane mirror. The corner order matches
/// the image as seen from its front. All positions are in world metres.
pub struct ReflectedPanel<'a> {
    /// Live sRGB view, subject to the external emissive texture checks.
    pub image: &'a wgpu::TextureView,
    /// Top-left, top-right and bottom-left corners.
    pub corners: [[f32; 3]; 3],
}

impl PbrRenderer {
    /// Bind up to two live display images for reflection by a transparent
    /// pane. The two colour slots carry the actual lit images, so the
    /// reflection follows animation without a copy or another render pass.
    /// Missing panels leave the environment visible.
    pub fn create_material_textures_glass(
        &mut self,
        panels: [Option<ReflectedPanel<'_>>; 2],
        radiance: f32,
    ) -> Result<MaterialTexturesId, GpuError> {
        if !radiance.is_finite() || radiance < 0.0 {
            return Err(GpuError::InvalidArgument(
                "invalid reflected radiance".into(),
            ));
        }
        let d = &self.textures;
        let mut views = [&d.white; 2];
        let mut rows = [[[0.; 4]; 3]; 2];
        for (i, panel) in panels.into_iter().enumerate() {
            if let Some(panel) = panel {
                check_external_texture(panel.image.texture())?;
                rows[i] = super::math::panel_coordinates(panel.corners)
                    .ok_or_else(|| GpuError::InvalidArgument("invalid display plane".into()))?;
                views[i] = panel.image;
            }
        }
        let id = u32::try_from(self.materials.len())
            .map_err(|_| GpuError::InvalidArgument("too many material texture sets".into()))?;
        self.materials.push(material_bind_group(
            &self.device,
            &d.layout,
            [
                (views[0], &d.clamp),
                (views[1], &d.clamp),
                (&d.flat_normal, &d.clamp),
                (&d.white_data, &d.clamp),
                (&d.white_data, &d.clamp),
            ],
            [radiance, 1.0, 1.0, 1.0],
            Some(rows),
        ));
        self.ensure_tex_pipelines();
        Ok(MaterialTexturesId(id))
    }

    /// Creates the material textures of a textured draw whose emissive
    /// texture is the live GPU texture behind `emissive` (#115 KP-034,
    /// REQ-VIEW-002): its linear RGB × `emissive_scale` is added to the
    /// material's emissive radiance, exactly as the emissive image of
    /// [`create_material_textures`](Self::create_material_textures). The
    /// other slots are the 1×1 defaults (white base colour, flat normal,
    /// white metallic-roughness and occlusion), so the rest of the material
    /// comes from the draw's [`MaterialParams`](super::MaterialParams).
    ///
    /// The view is sampled with the trilinear clamp-to-edge sampler of the
    /// image path (linear magnification, minification and mip filter). It
    /// is bound as given, not copied: later GPU writes to the texture show
    /// in the frames submitted after them, and the bind group (and so the
    /// id) stays valid as long as the renderer lives (the bind group keeps
    /// the texture alive).
    ///
    /// # Caller duties
    /// `emissive` must be a 2D view, created on this renderer's device, of
    /// a single-sample texture with `TEXTURE_BINDING` usage, **in the
    /// `Rgba8UnormSrgb` format** (an `Rgba8UnormSrgb` texture, or the
    /// `Rgba8UnormSrgb` view of an `Rgba8Unorm` texture that lists it in its
    /// `view_formats`, such as `BackglassTexture::sampled_view`), so the
    /// shader reads linear values. wgpu does not expose a view's format: a
    /// plain `Rgba8Unorm` view of an `Rgba8Unorm` texture passes the checks
    /// below and is then sampled as display-encoded values (too bright).
    ///
    /// # Errors
    /// [`GpuError::InvalidArgument`], with nothing created: an
    /// `emissive_scale` that is negative or not finite; a texture that is
    /// not 2D, is multisampled, lacks `TEXTURE_BINDING` usage, or whose
    /// format is neither `Rgba8UnormSrgb` nor `Rgba8Unorm`; more than
    /// `u32::MAX` material texture sets. Ids are never reused. Use the id in
    /// [`encode_textured`](Self::encode_textured).
    pub fn create_material_textures_external_emissive(
        &mut self,
        emissive: &wgpu::TextureView,
        emissive_scale: f32,
    ) -> Result<MaterialTexturesId, GpuError> {
        if !emissive_scale.is_finite() || emissive_scale < 0.0 {
            return Err(GpuError::InvalidArgument(format!(
                "emissive scale {emissive_scale} (must be finite and >= 0)"
            )));
        }
        check_external_texture(emissive.texture())?;
        let id = u32::try_from(self.materials.len())
            .map_err(|_| GpuError::InvalidArgument("too many material texture sets".into()))?;
        let d = &self.textures;
        let group = material_bind_group(
            &self.device,
            &d.layout,
            [
                (&d.white, &d.clamp),
                (emissive, &d.clamp),
                (&d.flat_normal, &d.clamp),
                (&d.white_data, &d.clamp),
                (&d.white_data, &d.clamp),
            ],
            [emissive_scale, 1.0, 1.0, 0.0],
            None,
        );
        self.materials.push(group);
        self.ensure_tex_pipelines();
        Ok(MaterialTexturesId(id))
    }
}

/// The checks wgpu lets us make on the texture behind an external emissive
/// view (see [`PbrRenderer::create_material_textures_external_emissive`]).
fn check_external_texture(t: &wgpu::Texture) -> Result<(), GpuError> {
    if t.dimension() != wgpu::TextureDimension::D2 {
        return Err(GpuError::InvalidArgument(format!(
            "external emissive texture is {:?}, not 2D",
            t.dimension()
        )));
    }
    if t.sample_count() != 1 {
        return Err(GpuError::InvalidArgument(format!(
            "external emissive texture has {} samples (must be 1)",
            t.sample_count()
        )));
    }
    if !t.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING) {
        return Err(GpuError::InvalidArgument(
            "external emissive texture lacks TEXTURE_BINDING usage".into(),
        ));
    }
    if t.format().remove_srgb_suffix() != wgpu::TextureFormat::Rgba8Unorm {
        return Err(GpuError::InvalidArgument(format!(
            "external emissive texture format {:?} (must be Rgba8UnormSrgb, or Rgba8Unorm \
             viewed as Rgba8UnormSrgb)",
            t.format()
        )));
    }
    Ok(())
}

/// GPU tests (one shared lib-test context). SKIP without an adapter unless
/// `PIN_REQUIRE_GPU=1`, which makes the context itself fail.
#[cfg(all(test, feature = "gpu-tests"))]
mod gpu_tests {
    use super::super::math::{IDENTITY, PbrCamera};
    use super::super::{
        DrawItem, Environment, FrameDesc, HdrImage, MaterialParams, MeshGeometry, PbrRenderer,
        TextureImage, TextureWrap,
    };
    use crate::gpu::{GpuContext, GpuError, shared_context_for_tests};
    use wgpu::util::DeviceExt;

    const SIZE: u32 = 48;

    fn camera() -> PbrCamera {
        PbrCamera::look_at(
            [0.0, 0.0, 2.0],
            [0.0; 3],
            [0.0, 1.0, 0.0],
            30f32.to_radians(),
            1.0,
            0.05,
            100.0,
        )
    }

    /// A black, non-reflective emitter: base black, specular 0, rough.
    fn emitter() -> MaterialParams {
        MaterialParams {
            base_color: [0.0, 0.0, 0.0, 1.0],
            specular: 0.0,
            roughness: 1.0,
            metallic: 0.0,
            ..MaterialParams::DEFAULT
        }
    }

    /// A `side × side` texture of `format` (single level, or the
    /// `Rgba8Unorm` storage with an sRGB view format when `srgb_view`)
    /// filled with `px`, with `usage`.
    fn solid_texture(
        ctx: &GpuContext,
        side: u32,
        px: [u8; 4],
        format: wgpu::TextureFormat,
        srgb_view: bool,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        let data = px.repeat((side * side) as usize);
        let view_formats: &[wgpu::TextureFormat] = if srgb_view {
            &[wgpu::TextureFormat::Rgba8UnormSrgb]
        } else {
            &[]
        };
        ctx.device().create_texture_with_data(
            ctx.queue(),
            &wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
                label: Some("kp115 external emissive"),
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::COPY_DST,
                view_formats,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &data,
        )
    }

    fn render_quad(
        ctx: &GpuContext,
        r: &mut PbrRenderer,
        id: super::MaterialTexturesId,
    ) -> HdrImage {
        let q = MeshGeometry::quad(1.0);
        let uvs: Vec<[f32; 2]> = q
            .positions
            .iter()
            .map(|p| [p[0] + 0.5, 0.5 - p[1]])
            .collect();
        let mesh = r
            .upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
            .unwrap();
        let cam = camera();
        let draws = [DrawItem {
            mesh,
            model: IDENTITY,
            material: emitter(),
            transparent: false,
            emission: 0.0,
            double_sided: false,
        }];
        let f = FrameDesc {
            camera: &cam,
            lights: &[],
            draws: &draws,
            environment: Environment::BLACK,
            gi: [0.0; 4],
            clear: [0.0, 0.0, 0.0, 1.0],
        };
        r.render_textured_to_image(ctx, &f, &[Some(id)]).unwrap()
    }

    /// #115 KP-034, REQ-VIEW-002: a constant-colour texture bound through
    /// `create_material_textures_external_emissive` (an `Rgba8UnormSrgb`
    /// texture, and the sRGB view of an `Rgba8Unorm` texture as the display
    /// textures provide) renders the same pixels as
    /// `create_material_textures(None, Some(<same colour image>), scale)`,
    /// within 1/255 (the quad's own pixels are checked to be lit, so the
    /// comparison is not of two black frames).
    #[test]
    fn kp115_impl_external_emissive_matches_the_image_path() {
        let Some(ctx) = shared_context_for_tests("kp115_impl_external_emissive") else {
            return;
        };
        let px = [200, 120, 40, 255];
        let scale = 1.5;
        let mut reference = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let data = px.repeat(16);
        let img = TextureImage {
            width: 4,
            height: 4,
            rgba8: &data,
            wrap: TextureWrap::Clamp,
        };
        let id = reference
            .create_material_textures(None, Some(img), scale)
            .unwrap();
        let want = render_quad(ctx, &mut reference, id);
        let centre = want.pixels[(SIZE / 2 * SIZE + SIZE / 2) as usize];
        let srgb = |b: u8| {
            let c = f32::from(b) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        for c in 0..3 {
            let expect = srgb(px[c]) * scale;
            assert!(
                (centre[c] - expect).abs() <= 0.01 * expect + 1.0 / 255.0,
                "reference centre {centre:?} vs decoded {expect} (channel {c})"
            );
        }
        let use_ = wgpu::TextureUsages::TEXTURE_BINDING;
        for (format, srgb_view) in [
            (wgpu::TextureFormat::Rgba8UnormSrgb, false),
            (wgpu::TextureFormat::Rgba8Unorm, true),
        ] {
            let tex = solid_texture(ctx, 8, px, format, srgb_view, use_);
            let view = tex.create_view(&wgpu::TextureViewDescriptor {
                format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
                ..Default::default()
            });
            let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
            let id = r
                .create_material_textures_external_emissive(&view, scale)
                .unwrap();
            let got = render_quad(ctx, &mut r, id);
            let mut worst = 0f32;
            for (a, b) in got.pixels.iter().zip(&want.pixels) {
                for c in 0..4 {
                    worst = worst.max((a[c] - b[c]).abs());
                }
            }
            assert!(
                worst <= 1.0 / 255.0,
                "{format:?} (srgb view {srgb_view}): worst channel difference {worst}"
            );
        }
    }

    /// A mirror in z=0 viewed from (x,-2,2), looking at the origin.
    /// The reflected centre ray hits a vertical panel at (-x/2,1,1).
    /// Translation across the glass must select a different image, then
    /// the unlit room. Only the Fresnel share of radiance reaches the eye.
    #[test]
    fn glass_reflects_live_displays_at_the_specular_angle() {
        let Some(ctx) = shared_context_for_tests("glass_reflects_live_displays") else {
            return;
        };
        const SIDE: u32 = 65;
        let mut renderer = PbrRenderer::new(ctx, SIDE, SIDE).unwrap();
        let source = |px| {
            solid_texture(
                ctx,
                4,
                px,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                false,
                wgpu::TextureUsages::TEXTURE_BINDING,
            )
        };
        let red = source([255, 0, 0, 255]);
        let blue = source([0, 0, 255, 255]);
        let a = red.create_view(&Default::default());
        let b = blue.create_view(&Default::default());
        let panel = |image, x: f32| super::ReflectedPanel {
            image,
            corners: [
                [x - 0.14, 1., 1.20],
                [x + 0.14, 1., 1.20],
                [x - 0.14, 1., 0.80],
            ],
        };
        let id = renderer
            .create_material_textures_glass([Some(panel(&a, 0.)), Some(panel(&b, 0.4))], 1.5)
            .unwrap();
        let q = MeshGeometry::quad(1.);
        let uvs: Vec<_> = q.positions.iter().map(|p| [p[0], p[1]]).collect();
        let mesh = renderer
            .upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
            .unwrap();
        let draws = [DrawItem {
            mesh,
            model: IDENTITY,
            material: super::super::MaterialKind::Glass.params(),
            transparent: true,
            emission: 0.,
            double_sided: false,
        }];
        let mut reflected = |x| {
            let camera = PbrCamera::look_at(
                [x, -2., 2.],
                [0.; 3],
                [0., 0., 1.],
                30f32.to_radians(),
                1.,
                0.05,
                100.,
            );
            let frame = FrameDesc {
                camera: &camera,
                lights: &[],
                draws: &draws,
                environment: Environment::BLACK,
                gi: [0.; 4],
                clear: [0., 0., 0., 1.],
            };
            let image = renderer
                .render_textured_to_image(ctx, &frame, &[Some(id)])
                .unwrap();
            image.pixels[(SIDE * SIDE / 2) as usize]
        };
        let check = |px: [f32; 4], bright: usize| {
            for (i, &v) in px[..3].iter().enumerate() {
                if i == bright {
                    // 4% normal incidence, about 4.2% here, times 1.5.
                    assert!((0.060..0.067).contains(&v), "reflected {px:?}");
                } else {
                    assert!(v.abs() < 0.0001, "unexpected reflection {px:?}");
                }
            }
        };
        check(reflected(0.), 0);
        check(reflected(-0.8), 2);
        check(reflected(0.8), 3);
        // A changed frame must be visible through the same material.
        ctx.queue().write_texture(
            red.as_image_copy(),
            &[0, 255, 0, 255].repeat(16),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16),
                rows_per_image: None,
            },
            red.size(),
        );
        check(reflected(0.), 1);
    }

    /// #115 KP-034: bad arguments are `GpuError::InvalidArgument` and
    /// create nothing (the next valid id is still the next index).
    #[test]
    fn kp115_impl_external_emissive_rejects_bad_arguments() {
        let Some(ctx) = shared_context_for_tests("kp115_impl_external_emissive_errors") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, 8, 8).unwrap();
        let use_ = wgpu::TextureUsages::TEXTURE_BINDING;
        let good = solid_texture(
            ctx,
            4,
            [1, 2, 3, 255],
            wgpu::TextureFormat::Rgba8UnormSrgb,
            false,
            use_,
        );
        let gv = good.create_view(&Default::default());
        for s in [-0.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(matches!(
                r.create_material_textures_external_emissive(&gv, s),
                Err(GpuError::InvalidArgument(_))
            ));
        }
        let float = solid_texture(ctx, 4, [0; 4], wgpu::TextureFormat::Rgba8Snorm, false, use_);
        assert!(matches!(
            r.create_material_textures_external_emissive(
                &float.create_view(&Default::default()),
                1.0
            ),
            Err(GpuError::InvalidArgument(_))
        ));
        let no_binding = solid_texture(
            ctx,
            4,
            [0; 4],
            wgpu::TextureFormat::Rgba8UnormSrgb,
            false,
            wgpu::TextureUsages::COPY_SRC,
        );
        assert!(matches!(
            r.create_material_textures_external_emissive(
                &no_binding.create_view(&Default::default()),
                1.0
            ),
            Err(GpuError::InvalidArgument(_))
        ));
        let a = r
            .create_material_textures_external_emissive(&gv, 0.0)
            .unwrap();
        let b = r
            .create_material_textures_external_emissive(&gv, 2.0)
            .unwrap();
        assert_eq!(a.0, 0, "failed calls created nothing");
        assert_eq!(b.0, 1);
    }
}
