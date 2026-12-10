//! Shadows off is byte-identical to the renderer before #96 KP-016
//! (REQ-VIS-004, brief requirement 7).
//!
//! The oracle is a same-adapter A/B: the fixed scenes are rendered with
//! the head renderer and with a renderer built from the frozen base
//! forward shader (`shaders/fixtures/forward_556aad6.wgsl`, base commit
//! 556aad6), and the outputs must be bit-identical. That holds on every
//! adapter. The pinned FNV-1a/64 digests are secondary, per-adapter
//! evidence only: the same base code rasterises to different bytes on
//! llvmpipe LLVM 20.1.2 and LLVM 22.1.2, so a digest is only comparable on
//! the exact adapter it was recorded on. SKIP without an adapter unless
//! PIN_REQUIRE_GPU=1.

use super::math::{IDENTITY, Mat4, PbrCamera, scale_translation};
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialTextureSet, MeshGeometry,
    NO_PROBE, PbrRenderer, PointLight, ReflectionBinding, ShadowSettings, ShadowSphere,
    TextureImage, TextureWrap,
};
use crate::gpu::{GpuContext, shared_context_for_tests};

/// FNV-1a/64 of the little-endian bytes of every `f32` of `img`.
fn fnv1a64(img: &HdrImage) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in &img.pixels {
        for c in p {
            for b in c.to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

/// The forward module of base commit 556aad6, assembled exactly as
/// `FORWARD_SOURCE` is (brdf, reflection, forward, joined by newlines).
const BASE_FORWARD: &str = concat!(
    include_str!("shaders/brdf.wgsl"),
    "\n",
    include_str!("shaders/reflection.wgsl"),
    "\n",
    include_str!("shaders/fixtures/forward_556aad6.wgsl")
);

/// Pinned digests of [`render_scenes`] (untextured, untextured with 4x
/// MSAA, textured, reflected) keyed by the exact adapter name.
fn pinned_digests(adapter: &str) -> Option<[u64; 4]> {
    match adapter {
        "llvmpipe (LLVM 20.1.2, 256 bits)" => Some([
            10_624_894_320_209_053_725,
            6_288_155_106_361_389_741,
            4_583_457_415_082_241_063,
            5_558_143_668_212_764_741,
        ]),
        "llvmpipe (LLVM 22.1.2, 256 bits)" => Some([
            7_447_158_328_552_904_669,
            1_380_071_798_445_748_557,
            4_583_457_415_082_241_063,
            15_721_718_008_450_801_221,
        ]),
        _ => None,
    }
}

const W: u32 = 128;
const H: u32 = 96;

fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, -1.2, 0.9],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        50f32.to_radians(),
        W as f32 / H as f32,
        0.05,
        10.0,
    )
}

fn translate_scale(s: f32, t: [f32; 3]) -> Mat4 {
    scale_translation(s, t)
}

/// A checker texture (sRGB bytes), `n`×`n`.
fn checker(n: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let on = (x / 4 + y / 4) % 2 == 0;
            v.extend_from_slice(if on {
                &[220, 180, 60, 255]
            } else {
                &[30, 60, 140, 255]
            });
        }
    }
    v
}

/// Renders the fixed scenes with `r` (which must be a fresh renderer of
/// size `W`×`H`, or one whose shadow state is OFF / no key light / no
/// spheres) and returns the four images: untextured opaque + transparent
/// kinds, the same at 4x MSAA, a textured draw, a reflected draw.
fn render_scenes(ctx: &GpuContext, r: &mut PbrRenderer) -> [HdrImage; 4] {
    let cam = camera();
    let floor = r.upload_mesh(&MeshGeometry::quad(2.0)).unwrap();
    let sphere = r
        .upload_mesh(&MeshGeometry::uv_sphere(1.0, 24, 12))
        .unwrap();
    let q = MeshGeometry::quad(0.6);
    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let uv_quad = r
        .upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
        .unwrap();
    let lights = [
        PointLight::new([0.3, -0.2, 0.6], [1.0, 0.9, 0.8], 0.8, 3.0),
        PointLight::new([-0.4, 0.3, 0.4], [0.4, 0.6, 1.0], 0.5, 2.0),
    ];
    let mut draws = vec![
        DrawItem::new(floor, IDENTITY, MaterialKind::PlayfieldWood),
        DrawItem::new(
            sphere,
            translate_scale(0.13, [0.0, 0.0, 0.13]),
            MaterialKind::ChromeSteel,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.1, [0.3, 0.1, 0.1]),
            MaterialKind::Rubber,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.1, [-0.3, 0.1, 0.1]),
            MaterialKind::PowderCoatMetal,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.12, [0.15, -0.25, 0.15]),
            MaterialKind::Glass,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.1, [-0.2, -0.25, 0.12]),
            MaterialKind::Plastic,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.08, [-0.05, 0.3, 0.1]),
            MaterialKind::ClearAcrylic,
        ),
    ];
    let mut insert = DrawItem::new(
        sphere,
        translate_scale(0.05, [0.4, -0.3, 0.05]),
        MaterialKind::LightInsert,
    );
    insert.emission = 0.7;
    draws.push(insert);
    let mut frame = FrameDesc::new(&cam, &lights, &draws);
    frame.gi = [1.0, 0.9, 0.8, 0.5];
    frame.clear = [0.02, 0.03, 0.04, 1.0];

    let untextured = r.render_to_image(ctx, &frame).unwrap();
    r.set_msaa_samples(4).unwrap();
    let msaa = r.render_to_image(ctx, &frame).unwrap();
    r.set_msaa_samples(1).unwrap();

    // Textured: the checker on the UV quad over the floor.
    let tex = checker(16);
    let id = r
        .create_material_textures_pbr(&MaterialTextureSet {
            base_color: Some(TextureImage {
                width: 16,
                height: 16,
                rgba8: &tex,
                wrap: TextureWrap::Repeat,
            }),
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let tex_draws = [
        DrawItem::new(floor, IDENTITY, MaterialKind::PlayfieldWood),
        DrawItem::new(
            uv_quad,
            translate_scale(1.0, [0.0, 0.0, 0.01]),
            MaterialKind::PaintedWood,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.13, [0.0, 0.0, 0.13]),
            MaterialKind::ChromeSteel,
        ),
    ];
    let mut tex_frame = FrameDesc::new(&cam, &lights, &tex_draws);
    tex_frame.environment = Environment::STUDIO;
    let textured = r
        .render_textured_to_image(ctx, &tex_frame, &[None, Some(id), None])
        .unwrap();

    // Reflected: a two-layer probe atlas, the chrome ball on layer 1.
    let device = ctx.device();
    let atlas = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kp016 off atlas"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut texels = Vec::new();
    for layer in 0..2u16 {
        for i in 0..16u16 {
            // f16 bit patterns of small positive values.
            let v = 0x3000 + i * 0x40 + layer * 0x400;
            for c in [v, v / 2 + 0x1000, 0x3800, 0x3c00] {
                texels.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    ctx.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &atlas,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * 8),
            rows_per_image: Some(4),
        },
        atlas.size(),
    );
    let view = atlas.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("kp016 off reflections"),
        layout: r.reflection_layout(),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let layers = [NO_PROBE, 1, 0, NO_PROBE, 1];
    let binding = ReflectionBinding {
        bind_group: &group,
        draw_layers: &layers,
    };
    let reflected = r
        .render_reflected_to_image(ctx, &frame, Some(&binding))
        .unwrap();
    [untextured, msaa, textured, reflected]
}

/// REQ-VIS-004 (#96 KP-016, requirement 7): with shadows OFF, no key
/// light and no contact spheres, the render is bit-identical to the code
/// before shadows existed (the base shader rendered on the same adapter,
/// plus per-adapter pinned digests), and explicitly
/// configuring that state equals never configuring it.
#[test]
fn req_vis_004_shadows_off_is_byte_identical_to_base() {
    let Some(ctx) = shared_context_for_tests("req_vis_004_shadows_off_is_byte_identical_to_base")
    else {
        return;
    };
    let mut fresh = PbrRenderer::new(ctx, W, H).unwrap();
    let base = render_scenes(ctx, &mut fresh);
    let digests = base.each_ref().map(fnv1a64);
    println!("[kp016 off] digests {digests:#018x?}");
    for img in &base {
        assert!(img.pixels.iter().all(|p| p.iter().all(|c| c.is_finite())));
        // Non-trivial scenes: the centre is lit and differs from the clear.
        let centre = img.region_mean(W / 2 - 8, H / 2 - 8, W / 2 + 8, H / 2 + 8);
        println!("[kp016 off] centre mean {centre:?}");
        assert!(centre[0] + centre[1] + centre[2] > 0.05, "{centre:?}");
    }
    // Primary oracle: the base-commit forward shader on this adapter.
    let mut oracle = PbrRenderer::with_forward_source(ctx, W, H, BASE_FORWARD).unwrap();
    let base_shader = render_scenes(ctx, &mut oracle);
    for (k, (h, o)) in base.iter().zip(&base_shader).enumerate() {
        let (d_head, d_base) = (fnv1a64(h), fnv1a64(o));
        assert!(
            h == o,
            "scene {k}: head {d_head} differs from base-shader {d_base} on this adapter"
        );
    }
    // Explicitly configured OFF (after a round trip through ON) renders
    // exactly what the never-configured renderer renders.
    let mut configured = PbrRenderer::new(ctx, W, H).unwrap();
    configured.set_shadow_settings(ShadowSettings {
        enabled: true,
        map_size: 512,
        ..ShadowSettings::OFF
    });
    assert_eq!(configured.shadow_map_size(), Some(512));
    configured.set_contact_spheres(&[ShadowSphere {
        center: [0.0, 0.0, 0.13],
        radius: 0.13,
    }]);
    configured.set_shadow_settings(ShadowSettings::OFF);
    configured.set_key_light(None);
    configured.set_contact_spheres(&[]);
    assert_eq!(configured.shadow_map_size(), None);
    assert_eq!(configured.shadow_settings(), ShadowSettings::OFF);
    assert_eq!(configured.key_light(), None);
    assert!(configured.contact_spheres().is_empty());
    let again = render_scenes(ctx, &mut configured);
    for (k, (a, b)) in base.iter().zip(&again).enumerate() {
        assert!(
            a == b,
            "scene {k}: configured OFF differs from never configured"
        );
    }
    let info = ctx.adapter_info();
    println!("[kp016 off] adapter {:?}", info.name);
    if let Some(pinned) = pinned_digests(&info.name) {
        assert_eq!(digests, pinned, "output differs from pinned digests");
        println!("[kp016 off] pinned digests checked on {}", info.name);
    } else {
        eprintln!(
            "[kp016 off] adapter {} has no pinned digests: pinned check skipped",
            info.name
        );
    }
}
