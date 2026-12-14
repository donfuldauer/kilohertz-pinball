//! Normal, metallic-roughness and occlusion textures on a real adapter
//! (REQ-VIS-004; #94 KP-014), D30 order: analytic pixel assertions first,
//! then the sample images of the visual checklist (PNG files in the system
//! temp directory, never the repository). SKIP without an adapter unless
//! PIN_REQUIRE_GPU=1.

use super::math::{IDENTITY, Mat4, PbrCamera, translation};
use super::texture::decode_normal_texel;
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MaterialTextureSet,
    MaterialTexturesId, MeshGeometry, MeshId, PbrRenderer, PointLight, TextureImage, TextureWrap,
};
use crate::gpu::{GpuContext, GpuError, shared_context_for_tests};

const SIZE: u32 = 96;
const CAM_Z: f32 = 2.0;
const FOV_DEG: f32 = 30.0;

fn gpu(test: &str) -> Option<&'static GpuContext> {
    shared_context_for_tests(test)
}

fn camera_at(z: f32) -> PbrCamera {
    PbrCamera::look_at(
        [0.0, 0.0, z],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        FOV_DEG.to_radians(),
        1.0,
        0.05,
        100.0,
    )
}

/// A 1 m quad facing +z with u along +x and v along −y (glTF: UV (0, 0) at
/// the top-left), so the tangent is +x.
fn upload_uv_quad(r: &mut PbrRenderer) -> MeshId {
    let q = MeshGeometry::quad(1.0);
    let uvs: Vec<[f32; 2]> = q
        .positions
        .iter()
        .map(|p| [p[0] + 0.5, 0.5 - p[1]])
        .collect();
    r.upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
        .expect("uv quad")
}

/// A UV sphere (u around z, v from the +z pole down).
fn upload_uv_sphere(r: &mut PbrRenderer, radius: f32) -> MeshId {
    let (segments, rings) = (32u32, 16u32);
    let s = MeshGeometry::uv_sphere(radius, segments, rings);
    let mut uvs = Vec::with_capacity(s.positions.len());
    for ring in 0..=rings {
        for seg in 0..=segments {
            uvs.push([seg as f32 / segments as f32, ring as f32 / rings as f32]);
        }
    }
    r.upload_mesh_data_uv(&s.positions, &s.normals, &uvs, &s.indices)
        .expect("uv sphere")
}

fn solid(size: u32, px: [u8; 4]) -> Vec<u8> {
    px.repeat((size * size) as usize)
}

fn image(size: u32, data: &[u8]) -> TextureImage<'_> {
    TextureImage {
        width: size,
        height: size,
        rgba8: data,
        wrap: TextureWrap::Repeat,
    }
}

fn frame<'a>(
    cam: &'a PbrCamera,
    lights: &'a [PointLight],
    draws: &'a [DrawItem],
    environment: Environment,
) -> FrameDesc<'a> {
    FrameDesc {
        camera: cam,
        lights,
        draws,
        environment,
        gi: [0.0; 4],
        clear: [0.0, 0.0, 0.0, 1.0],
    }
}

fn draw(mesh: MeshId, model: Mat4, material: MaterialParams) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material,
        transparent: false,
        emission: 0.0,
        double_sided: false,
    }
}

fn bits(img: &HdrImage) -> Vec<u32> {
    img.pixels.iter().flatten().map(|v| v.to_bits()).collect()
}

/// One f16 ULP at `x` (the HDR target is Rgba16Float).
fn f16_ulp(x: f32) -> f32 {
    let x = x.abs();
    if x < 2f32.powi(-14) {
        2f32.powi(-24)
    } else {
        2f32.powi(x.log2().floor() as i32 - 10)
    }
}

/// Every channel of `a` and `b` within one f16 ULP; returns the number of
/// channels that differ at all.
fn within_one_f16_ulp(a: &HdrImage, b: &HdrImage, what: &str) -> usize {
    let mut differing = 0;
    for (i, (pa, pb)) in a.pixels.iter().zip(&b.pixels).enumerate() {
        for c in 0..4 {
            let (x, y) = (pa[c], pb[c]);
            if x.to_bits() != y.to_bits() {
                differing += 1;
                if differing <= 3 {
                    println!("[kp014] {what}: pixel {i} channel {c}: {x} vs {y}");
                }
            }
            assert!(
                (x - y).abs() <= f16_ulp(x.max(y)),
                "{what}: pixel {i} channel {c}: {x} vs {y}"
            );
        }
    }
    differing
}

/// Writes `img` × `exposure` as a PNG in the system temp directory for
/// the visual checklist; returns the path.
fn save(img: &HdrImage, name: &str, exposure: f32) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("kp014_visual");
    std::fs::create_dir_all(&dir).expect("visual dir");
    let scaled = HdrImage {
        width: img.width,
        height: img.height,
        pixels: img
            .pixels
            .iter()
            .map(|p| [p[0] * exposure, p[1] * exposure, p[2] * exposure, 1.0])
            .collect(),
    };
    let path = dir.join(name);
    image::save_buffer(
        &path,
        &scaled.to_srgb8(),
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .expect("write png");
    println!("[kp014] wrote {}", path.display());
    path
}

/// A normal-map texel of the tangent-space direction `n` (unit, z >= 0):
/// `128 + 127 · n`, rounded.
fn normal_texel(n: [f32; 3]) -> [u8; 4] {
    let b = |v: f32| (128.0 + 127.0 * v).round().clamp(0.0, 255.0) as u8;
    [b(n[0]), b(n[1]), b(n[2]), 255]
}

/// A mixed scene: a lit, double-sided, mirrored and transparent set of
/// UV draws under two lights, the studio environment and GI.
struct Scene {
    cam: PbrCamera,
    lights: [PointLight; 2],
    draws: Vec<DrawItem>,
}

fn mixed_scene(r: &mut PbrRenderer) -> Scene {
    let q = upload_uv_quad(r);
    let s = upload_uv_sphere(r, 0.3);
    let mirrored: Mat4 = [
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.2, 0.0, -0.2, 1.0],
    ];
    let mut glass = DrawItem::new(q, translation([0.0, 0.0, 0.2]), MaterialKind::ClearAcrylic);
    glass.transparent = true;
    let mut chrome = MaterialKind::ChromeSteel.params();
    chrome.roughness = 0.35;
    Scene {
        cam: camera_at(CAM_Z),
        lights: [
            PointLight::new([0.5, 0.5, 1.5], [1.0, 0.9, 0.8], 6.0, 20.0),
            PointLight::new([-0.6, -0.2, 1.0], [0.4, 0.6, 1.0], 3.0, 10.0),
        ],
        draws: vec![
            DrawItem::new(q, IDENTITY, MaterialKind::PlayfieldWood).with_double_sided(true),
            draw(q, mirrored, chrome),
            DrawItem::new(s, translation([0.1, 0.1, 0.4]), MaterialKind::CeramicPearl),
            glass,
        ],
    }
}

impl Scene {
    fn frame(&self) -> FrameDesc<'_> {
        FrameDesc {
            gi: [1.0, 0.8, 0.6, 1.0],
            ..frame(&self.cam, &self.lights, &self.draws, Environment::STUDIO)
        }
    }
}

/// REQ-VIS-004 acceptance: an identity normal map, a constant white
/// metallic-roughness texture, a constant white occlusion texture and a
/// black occlusion texture at strength 0 each render byte-identical to the
/// set without them (opaque, double-sided, mirrored, transparent; also
/// with MSAA ×4); and the set without them matches the untextured render
/// within one f16 ULP (the #93 tolerance).
#[test]
fn req_vis_004_identity_textures_are_byte_identical_to_none() {
    let Some(ctx) = gpu("req_vis_004_identity_textures_are_byte_identical_to_none") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
    let scene = mixed_scene(&mut r);
    let flat = solid(8, [128, 128, 255, 255]);
    let white = solid(8, [255; 4]);
    let black = solid(8, [0, 0, 0, 255]);
    let none = r
        .create_material_textures_pbr(&MaterialTextureSet::default())
        .unwrap();
    let variants: [(&str, MaterialTextureSet<'_>); 5] = [
        (
            "identity normal",
            MaterialTextureSet {
                normal: Some(image(8, &flat)),
                normal_scale: 2.5,
                ..MaterialTextureSet::default()
            },
        ),
        (
            "white metallic-roughness",
            MaterialTextureSet {
                metallic_roughness: Some(image(8, &white)),
                ..MaterialTextureSet::default()
            },
        ),
        (
            "white occlusion",
            MaterialTextureSet {
                occlusion: Some(image(8, &white)),
                occlusion_strength: 0.7,
                ..MaterialTextureSet::default()
            },
        ),
        (
            "black occlusion at strength 0",
            MaterialTextureSet {
                occlusion: Some(image(8, &black)),
                occlusion_strength: 0.0,
                ..MaterialTextureSet::default()
            },
        ),
        (
            "all three",
            MaterialTextureSet {
                normal: Some(image(8, &flat)),
                metallic_roughness: Some(image(8, &white)),
                occlusion: Some(image(8, &white)),
                ..MaterialTextureSet::default()
            },
        ),
    ];
    let ids: Vec<(&str, MaterialTexturesId)> = variants
        .iter()
        .map(|(n, set)| (*n, r.create_material_textures_pbr(set).unwrap()))
        .collect();
    let f = scene.frame();
    for samples in [1u32, 4] {
        r.set_msaa_samples(samples).unwrap();
        let reference = r
            .render_textured_to_image(ctx, &f, &[Some(none); 4])
            .unwrap();
        assert!(
            reference.pixels.iter().filter(|p| p[0] > 0.0).count() > 1000,
            "empty render"
        );
        for (name, id) in &ids {
            let img = r
                .render_textured_to_image(ctx, &f, &[Some(*id); 4])
                .unwrap();
            assert_eq!(
                bits(&img),
                bits(&reference),
                "{name} (samples {samples}) is not byte-identical to none"
            );
        }
        let untextured = r.render_to_image(ctx, &f).unwrap();
        let differing = within_one_f16_ulp(&untextured, &reference, "default set vs untextured");
        println!("[kp014] samples {samples}: {differing} channels differ from untextured");
    }
}

/// `create_material_textures(base, emissive, s)` is the set with only those
/// fields: byte-identical renders.
#[test]
fn req_vis_004_create_material_textures_equals_the_set() {
    let Some(ctx) = gpu("req_vis_004_create_material_textures_equals_the_set") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
    let scene = mixed_scene(&mut r);
    let mut art = Vec::new();
    for y in 0..16u32 {
        for x in 0..16u32 {
            art.extend_from_slice(&[(x * 16) as u8, (y * 16) as u8, 90, 255]);
        }
    }
    let old = r
        .create_material_textures(Some(image(16, &art)), Some(image(16, &art)), 0.4)
        .unwrap();
    let new = r
        .create_material_textures_pbr(&MaterialTextureSet {
            base_color: Some(image(16, &art)),
            emissive: Some(image(16, &art)),
            emissive_scale: 0.4,
            ..MaterialTextureSet::default()
        })
        .unwrap();
    assert_ne!(old, new);
    let f = scene.frame();
    let a = r
        .render_textured_to_image(ctx, &f, &[Some(old); 4])
        .unwrap();
    let b = r
        .render_textured_to_image(ctx, &f, &[Some(new); 4])
        .unwrap();
    assert_eq!(bits(&a), bits(&b));
}

/// Light `D` metres away in the xz plane at `theta` degrees from +z
/// (towards +x), intensity scaled so the irradiance is `E0` at the origin.
const D: f32 = 100.0;
const E0: f32 = 2.0;

fn distant_light(theta_deg: f32) -> PointLight {
    let t = theta_deg.to_radians();
    PointLight::new(
        [D * t.sin(), 0.0, D * t.cos()],
        [1.0; 3],
        E0 * D * D,
        1000.0 * D,
    )
}

/// The irradiance window of [`distant_light`] at the origin.
fn window() -> f32 {
    let ratio: f32 = 1.0 / 1000.0;
    (1.0 - ratio.powi(4)).powi(2)
}

/// REQ-VIS-004 acceptance: a normal map tilted 30° (towards +x, and
/// towards −x) under a distant light at angle θ in the xz plane gives the
/// Lambert radiance (albedo / π) · E · cos(θ − tilt) within 3 % over the
/// quad interior, for θ in −30°..60°; the flat quad gives cos θ.
#[test]
fn req_vis_004_tilted_normal_map_matches_cosine_law() {
    let Some(ctx) = gpu("req_vis_004_tilted_normal_map_matches_cosine_law") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
    let q = upload_uv_quad(&mut r);
    let tilt = 30f32.to_radians();
    let plus = solid(4, normal_texel([tilt.sin(), 0.0, tilt.cos()]));
    let minus = solid(4, normal_texel([-tilt.sin(), 0.0, tilt.cos()]));
    // The tilt the decoded texel actually encodes (byte rounding).
    let decoded = |data: &[u8]| {
        let n = decode_normal_texel([data[0], data[1], data[2]], 1.0);
        assert_eq!(n[1], 0.0);
        n[0].atan2(n[2])
    };
    let (a_plus, a_minus) = (decoded(&plus), decoded(&minus));
    assert!((a_plus - tilt).abs() < 0.5f32.to_radians(), "{a_plus}");
    assert!((a_minus + tilt).abs() < 0.5f32.to_radians(), "{a_minus}");
    let flat = r
        .create_material_textures_pbr(&MaterialTextureSet::default())
        .unwrap();
    let id_plus = r
        .create_material_textures_pbr(&MaterialTextureSet {
            normal: Some(image(4, &plus)),
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let id_minus = r
        .create_material_textures_pbr(&MaterialTextureSet {
            normal: Some(image(4, &minus)),
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let cam = camera_at(CAM_Z);
    let albedo = 0.8;
    let draws = [draw(q, IDENTITY, MaterialParams::lambert([albedo; 3]))];
    // Quad interior: the central third (the quad spans about 90 px at z = 2).
    let (x0, x1) = (SIZE / 2 - 16, SIZE / 2 + 16);
    for theta in [-30.0f32, 0.0, 30.0, 45.0, 60.0] {
        let lights = [distant_light(theta)];
        let f = frame(&cam, &lights, &draws, Environment::BLACK);
        for (name, id, alpha) in [
            ("flat", flat, 0.0f32),
            ("+x", id_plus, a_plus),
            ("-x", id_minus, a_minus),
        ] {
            let img = r.render_textured_to_image(ctx, &f, &[Some(id)]).unwrap();
            let cos = (theta.to_radians() - alpha).cos().max(0.0);
            let full = albedo / core::f32::consts::PI * E0 * window();
            let want = full * cos;
            // 3 % of the expected value; near grazing (cos < 0.2, only the
            // −x tilt at θ 60° where θ − tilt ≈ 90°) a relative bound is
            // meaningless, so 3 % of the full-scale (normal-incidence)
            // value applies there.
            let tol = 0.03 * if cos < 0.2 { full } else { want };
            let mean = img.region_mean(x0, x0, x1, x1);
            for (c, m) in mean.iter().take(3).enumerate() {
                assert!(
                    (m - want).abs() <= tol,
                    "{name} θ {theta}: channel {c} {m} vs {want}"
                );
            }
            // Flat field: every interior pixel within 3 % too.
            for y in x0..x1 {
                for x in x0..x1 {
                    let p = img.at(x, y)[0];
                    assert!(
                        (p - want).abs() <= tol,
                        "{name} θ {theta} ({x}, {y}): {p} vs {want}"
                    );
                }
            }
        }
    }
}

/// REQ-VIS-004 acceptance: a constant metallic-roughness texture
/// (G = g/255, B = b/255) renders like the untextured draw with roughness
/// × g/255 and metallic × b/255, within one f16 ULP per channel (and the
/// textured draw clearly differs from the factors alone, so the texture
/// is read).
#[test]
fn req_vis_004_constant_metallic_roughness_matches_uniform_draw() {
    let Some(ctx) = gpu("req_vis_004_constant_metallic_roughness_matches_uniform_draw") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
    let s = upload_uv_sphere(&mut r, 0.4);
    let cam = camera_at(CAM_Z);
    let lights = [
        PointLight::new([0.8, 0.6, 1.6], [1.0; 3], 8.0, 20.0),
        PointLight::new([-0.7, -0.3, 1.2], [0.5, 0.6, 1.0], 3.0, 10.0),
    ];
    let mut params = MaterialParams::DEFAULT;
    params.base_color = [0.9, 0.6, 0.3, 1.0];
    params.metallic = 0.9;
    params.roughness = 0.8;
    params.clearcoat = 0.3;
    for (g, b) in [(64u8, 200u8), (128, 255), (200, 40), (255, 0)] {
        let tex = solid(4, [17, g, b, 99]);
        let id = r
            .create_material_textures_pbr(&MaterialTextureSet {
                metallic_roughness: Some(image(4, &tex)),
                ..MaterialTextureSet::default()
            })
            .unwrap();
        let textured = [draw(s, IDENTITY, params)];
        let mut equivalent = params;
        equivalent.roughness = params.roughness * (f32::from(g) / 255.0);
        equivalent.metallic = params.metallic * (f32::from(b) / 255.0);
        let uniform = [draw(s, IDENTITY, equivalent)];
        let a = r
            .render_textured_to_image(
                ctx,
                &frame(&cam, &lights, &textured, Environment::STUDIO),
                &[Some(id)],
            )
            .unwrap();
        let want = r
            .render_to_image(ctx, &frame(&cam, &lights, &uniform, Environment::STUDIO))
            .unwrap();
        let differing = within_one_f16_ulp(&want, &a, &format!("MR ({g}, {b})"));
        println!("[kp014] MR ({g}, {b}): {differing} channels differ by one f16 ULP");
        let plain = r
            .render_to_image(ctx, &frame(&cam, &lights, &textured, Environment::STUDIO))
            .unwrap();
        let changed = plain
            .pixels
            .iter()
            .zip(&a.pixels)
            .filter(|(p, q)| (p[0] - q[0]).abs() > 0.02 * p[0].abs().max(0.01))
            .count();
        assert!(changed > 200, "MR ({g}, {b}) had no visible effect");
    }
}

/// REQ-VIS-004 acceptance: a constant occlusion texture c at strength s
/// scales an environment-only render by 1 + s (c − 1) within 1 %, and
/// leaves a lights-only render (with emission) byte-identical.
#[test]
fn req_vis_004_constant_occlusion_scales_only_the_environment() {
    let Some(ctx) = gpu("req_vis_004_constant_occlusion_scales_only_the_environment") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
    let s = upload_uv_sphere(&mut r, 0.4);
    let cam = camera_at(CAM_Z);
    let none = r
        .create_material_textures_pbr(&MaterialTextureSet::default())
        .unwrap();
    let mut params = MaterialParams::DEFAULT;
    params.base_color = [0.7, 0.7, 0.6, 1.0];
    params.metallic = 0.4;
    params.roughness = 0.4;
    params.clearcoat = 0.5;
    for (c, strength) in [(64u8, 0.75f32), (0, 1.0), (191, 0.5)] {
        let tex = solid(4, [c, 255, 255, 255]);
        let id = r
            .create_material_textures_pbr(&MaterialTextureSet {
                occlusion: Some(image(4, &tex)),
                occlusion_strength: strength,
                ..MaterialTextureSet::default()
            })
            .unwrap();
        let k = 1.0 + strength * (f32::from(c) / 255.0 - 1.0);
        // Environment only.
        let draws = [draw(s, IDENTITY, params)];
        let f = frame(&cam, &[], &draws, Environment::STUDIO);
        let reference = r.render_textured_to_image(ctx, &f, &[Some(none)]).unwrap();
        let occluded = r.render_textured_to_image(ctx, &f, &[Some(id)]).unwrap();
        let mut counted = 0;
        for (p, q) in reference.pixels.iter().zip(&occluded.pixels) {
            for ch in 0..3 {
                if p[ch] > 0.02 {
                    counted += 1;
                    let want = p[ch] * k;
                    assert!(
                        (q[ch] - want).abs() <= 0.01 * want + f16_ulp(want),
                        "c {c} s {strength}: {} vs {want}",
                        q[ch]
                    );
                }
            }
        }
        assert!(counted > 1000, "environment render too dark");
        // Lights only, with constant, GI and lamp emission: unchanged.
        let lights = [PointLight::new([0.8, 0.6, 1.6], [1.0; 3], 8.0, 20.0)];
        let mut lit = params;
        lit.emissive = [0.05, 0.02, 0.0];
        lit.gi_emissive = 0.1;
        lit.lamp_emissive = 0.2;
        let draws = [DrawItem {
            emission: 0.5,
            ..draw(s, IDENTITY, lit)
        }];
        let f = FrameDesc {
            gi: [1.0, 0.5, 0.2, 1.0],
            ..frame(&cam, &lights, &draws, Environment::BLACK)
        };
        let reference = r.render_textured_to_image(ctx, &f, &[Some(none)]).unwrap();
        let occluded = r.render_textured_to_image(ctx, &f, &[Some(id)]).unwrap();
        assert!(reference.pixels.iter().any(|p| p[0] > 0.1));
        assert_eq!(
            bits(&occluded),
            bits(&reference),
            "c {c} s {strength}: direct light or emission was occluded"
        );
    }
}

/// REQ-VIS-004 (deliverable 8): every invalid input is `InvalidArgument`
/// and creates nothing (the next valid id is the next index).
#[test]
fn req_vis_004_invalid_sets_are_errors() {
    let Some(ctx) = gpu("req_vis_004_invalid_sets_are_errors") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, 16, 16).unwrap();
    let first = r
        .create_material_textures_pbr(&MaterialTextureSet::default())
        .unwrap();
    let invalid = |r: &mut PbrRenderer, set: MaterialTextureSet<'_>| {
        let res = r.create_material_textures_pbr(&set);
        assert!(
            matches!(res, Err(GpuError::InvalidArgument(_))),
            "{set:?}: {res:?}"
        );
    };
    static PX: [u8; 16] = [255; 16];
    let short = TextureImage {
        width: 2,
        height: 2,
        rgba8: &PX[..15],
        wrap: TextureWrap::Clamp,
    };
    let empty = TextureImage {
        width: 0,
        height: 2,
        rgba8: &PX[..0],
        wrap: TextureWrap::Clamp,
    };
    let huge = TextureImage {
        width: 16_385,
        height: 1,
        rgba8: &PX[..],
        wrap: TextureWrap::Repeat,
    };
    let d = MaterialTextureSet::default();
    for bad in [short, empty, huge] {
        invalid(
            &mut r,
            MaterialTextureSet {
                normal: Some(bad),
                ..d
            },
        );
        invalid(
            &mut r,
            MaterialTextureSet {
                metallic_roughness: Some(bad),
                ..d
            },
        );
        invalid(
            &mut r,
            MaterialTextureSet {
                occlusion: Some(bad),
                ..d
            },
        );
        invalid(
            &mut r,
            MaterialTextureSet {
                base_color: Some(bad),
                ..d
            },
        );
        invalid(
            &mut r,
            MaterialTextureSet {
                emissive: Some(bad),
                ..d
            },
        );
    }
    // Larger than the device allows (if the device limit is below 16384).
    let max = ctx.device().limits().max_texture_dimension_2d;
    if max < 16_384 {
        let side = max + 1;
        let data = vec![0u8; side as usize * 4];
        invalid(
            &mut r,
            MaterialTextureSet {
                normal: Some(TextureImage {
                    width: side,
                    height: 1,
                    rgba8: &data,
                    wrap: TextureWrap::Clamp,
                }),
                ..d
            },
        );
    }
    for v in [f32::NAN, f32::INFINITY, -1.0] {
        invalid(
            &mut r,
            MaterialTextureSet {
                emissive_scale: v,
                ..d
            },
        );
        invalid(
            &mut r,
            MaterialTextureSet {
                normal_scale: v,
                ..d
            },
        );
    }
    for v in [f32::NAN, f32::NEG_INFINITY, -0.01, 1.01] {
        invalid(
            &mut r,
            MaterialTextureSet {
                occlusion_strength: v,
                ..d
            },
        );
    }
    // A valid image elsewhere does not rescue a bad one.
    let ok = TextureImage {
        width: 2,
        height: 2,
        rgba8: &PX,
        wrap: TextureWrap::Clamp,
    };
    invalid(
        &mut r,
        MaterialTextureSet {
            base_color: Some(ok),
            occlusion: Some(short),
            ..d
        },
    );
    let next = r
        .create_material_textures_pbr(&MaterialTextureSet {
            normal: Some(ok),
            metallic_roughness: Some(ok),
            occlusion: Some(ok),
            normal_scale: 0.0,
            occlusion_strength: 0.0,
            emissive_scale: 0.0,
            ..d
        })
        .unwrap();
    assert_eq!(next.0, first.0 + 1, "nothing was created on error");
}

/// A 64² dome normal map: a hemisphere bump of radius 28 texels in the
/// middle (+x towards increasing u, +y towards increasing v = down the
/// image), flat elsewhere.
fn dome(size: u32) -> Vec<u8> {
    let c = (size as f32 - 1.0) * 0.5;
    let radius = 28.0;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = ((x as f32 - c) / radius, (y as f32 - c) / radius);
            let r2 = dx * dx + dy * dy;
            let n = if r2 < 1.0 {
                [dx, dy, (1.0 - r2).sqrt()]
            } else {
                [0.0, 0.0, 1.0]
            };
            data.extend_from_slice(&normal_texel(n));
        }
    }
    data
}

/// R12 visual checklist (after the analytic tests above): a quad lit at
/// 45° with no normal map, a 30° tilt towards +x, a tilt towards −x and a
/// dome; a sphere row with roughness 0.15..0.95 from metallic-roughness
/// textures; and a sphere with occlusion 0.25. Each image is also checked
/// analytically: the +x tilt is brighter and the −x tilt darker than flat,
/// the dome's +x side (facing the light) is brighter than its −x side, the
/// highlight peak falls monotonically with roughness, occlusion darkens
/// only the ambient part, and no pixel is NaN.
#[test]
fn req_vis_004_visual_checklist_images() {
    let Some(ctx) = gpu("req_vis_004_visual_checklist_images") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
    let q = upload_uv_quad(&mut r);
    let tilt = 30f32.to_radians();
    let plus = solid(4, normal_texel([tilt.sin(), 0.0, tilt.cos()]));
    let minus = solid(4, normal_texel([-tilt.sin(), 0.0, tilt.cos()]));
    let bump = dome(64);
    let mut ids = Vec::new();
    for normal in [
        None,
        Some(image(4, &plus)),
        Some(image(4, &minus)),
        Some(TextureImage {
            width: 64,
            height: 64,
            rgba8: &bump,
            wrap: TextureWrap::Clamp,
        }),
    ] {
        ids.push(
            r.create_material_textures_pbr(&MaterialTextureSet {
                normal,
                ..MaterialTextureSet::default()
            })
            .unwrap(),
        );
    }
    let cam = camera_at(CAM_Z);
    let lights = [distant_light(45.0)];
    let draws = [draw(q, IDENTITY, MaterialParams::lambert([0.8; 3]))];
    // A dim uniform environment, so faces turned from the light are dark
    // grey rather than black.
    let dim = Environment {
        sky: [0.05; 3],
        horizon: [0.05; 3],
        ground: [0.05; 3],
    };
    let f = frame(&cam, &lights, &draws, dim);
    let (x0, x1) = (SIZE / 2 - 16, SIZE / 2 + 16);
    let mut means = Vec::new();
    let mut flat_corner = None;
    for (name, id) in ["a_flat", "b_tilt_plus_x", "c_tilt_minus_x", "d_dome"]
        .into_iter()
        .zip(&ids)
    {
        let img = r.render_textured_to_image(ctx, &f, &[Some(*id)]).unwrap();
        assert!(img.pixels.iter().flatten().all(|v| v.is_finite()), "{name}");
        save(&img, &format!("kp014_quad_{name}.png"), 1.2);
        means.push(img.region_mean(x0, x0, x1, x1)[0]);
        if name == "a_flat" {
            flat_corner = Some(img.region_mean(6, 6, 10, 10)[0]);
        }
        if name == "d_dome" {
            // The dome spans the middle 7/8 of the quad (the quad is about
            // 90 px wide): compare its +x and −x sides on the centre rows.
            let (cx, cy) = (SIZE / 2, SIZE / 2);
            let right = img.region_mean(cx + 6, cy - 4, cx + 18, cy + 4)[0];
            let left = img.region_mean(cx - 18, cy - 4, cx - 6, cy + 4)[0];
            assert!(right > 1.3 * left, "dome lit side {right} vs {left}");
            // Outside the bump (quad corner, UV < 0.08) the flat result.
            let corner = img.region_mean(6, 6, 10, 10)[0];
            let flat_corner = flat_corner.unwrap();
            assert!((corner - flat_corner).abs() <= 0.03 * flat_corner);
            // No black texel inside the quad: at least half the ambient
            // (albedo 0.8 × environment 0.05) everywhere, shadowed side
            // included.
            for y in 8..SIZE - 8 {
                for x in 8..SIZE - 8 {
                    assert!(img.at(x, y)[0] > 0.02, "black texel at ({x}, {y})");
                }
            }
        }
    }
    assert!(means[1] > 1.2 * means[0], "+x tilt {means:?}");
    assert!(means[2] < 0.8 * means[0], "-x tilt {means:?}");

    // Sphere row: roughness from the MR texture, left to right.
    let mut r = PbrRenderer::new(ctx, 5 * SIZE, SIZE).unwrap();
    let s = upload_uv_sphere(&mut r, 0.4);
    // A distant, narrow camera (little perspective stretch at the sides).
    let row_fov = 10f32.to_radians();
    let cam = PbrCamera::look_at(
        [0.0, 0.0, 12.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        row_fov,
        5.0,
        0.05,
        100.0,
    );
    let roughness = [0.15f32, 0.35, 0.55, 0.75, 0.95];
    let textures: Vec<Vec<u8>> = roughness
        .iter()
        .map(|&g| solid(4, [0, (g * 255.0).round() as u8, 0, 255]))
        .collect();
    let mut params = MaterialParams::DEFAULT;
    params.base_color = [0.6, 0.1, 0.1, 1.0];
    params.roughness = 1.0;
    let mut draws = Vec::new();
    let mut materials = Vec::new();
    // One sphere per SIZE-pixel column: SIZE px span 2 · 12 · tan 5° m at
    // the camera distance 12.
    let spacing = 24.0 * (row_fov * 0.5).tan();
    for (k, tex) in textures.iter().enumerate() {
        let x = (k as f32 - 2.0) * spacing;
        draws.push(draw(s, translation([x, 0.0, 0.0]), params));
        let id = r
            .create_material_textures_pbr(&MaterialTextureSet {
                metallic_roughness: Some(image(4, tex)),
                ..MaterialTextureSet::default()
            })
            .unwrap();
        materials.push(Some(id));
    }
    let lights = [PointLight::new([0.0, 1.5, 4.0], [1.0; 3], 40.0, 100.0)];
    let f = frame(&cam, &lights, &draws, Environment::STUDIO);
    let img = r.render_textured_to_image(ctx, &f, &materials).unwrap();
    assert!(img.pixels.iter().flatten().all(|v| v.is_finite()));
    save(&img, "kp014_sphere_row_roughness.png", 0.8);
    let peaks: Vec<f32> = (0..5u32)
        .map(|k| {
            let mut peak = 0.0f32;
            for y in 0..SIZE {
                for x in k * SIZE..(k + 1) * SIZE {
                    peak = peak.max(img.at(x, y)[1]);
                }
            }
            peak
        })
        .collect();
    assert!(
        peaks.windows(2).all(|w| w[0] > w[1]),
        "highlight peak not monotonic in roughness: {peaks:?}"
    );

    // Occlusion 0.25: darker ambient, the same direct highlight.
    let occ = solid(4, [64, 255, 255, 255]);
    let occluded = r
        .create_material_textures_pbr(&MaterialTextureSet {
            occlusion: Some(image(4, &occ)),
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let open = r
        .create_material_textures_pbr(&MaterialTextureSet::default())
        .unwrap();
    let mut grey = MaterialParams::DEFAULT;
    grey.base_color = [0.7; 4];
    grey.roughness = 0.3;
    let pair = [
        draw(s, translation([-0.5 * spacing, 0.0, 0.0]), grey),
        draw(s, translation([0.5 * spacing, 0.0, 0.0]), grey),
    ];
    let f = frame(&cam, &lights, &pair, Environment::STUDIO);
    let img = r
        .render_textured_to_image(ctx, &f, &[Some(open), Some(occluded)])
        .unwrap();
    assert!(img.pixels.iter().flatten().all(|v| v.is_finite()));
    save(&img, "kp014_occlusion_pair.png", 0.8);
    let env_only = frame(&cam, &[], &pair, Environment::STUDIO);
    let amb = r
        .render_textured_to_image(ctx, &env_only, &[Some(open), Some(occluded)])
        .unwrap();
    // Sphere centres: half a column left and right of the image centre.
    let half = 5 * SIZE / 2;
    let (lc, rc) = (half - SIZE / 2, half + SIZE / 2);
    let cy = SIZE / 2;
    let amb_l = amb.region_mean(lc - 6, cy - 6, lc + 6, cy + 6)[0];
    let amb_r = amb.region_mean(rc - 6, cy - 6, rc + 6, cy + 6)[0];
    let k = 64.0 / 255.0;
    assert!(
        (amb_r - amb_l * k).abs() <= 0.02 * amb_l * k,
        "occluded ambient {amb_r} vs {}",
        amb_l * k
    );
    // Direct = lit − ambient: the same on both spheres.
    let lit_l = img.region_mean(lc - 6, cy - 6, lc + 6, cy + 6)[0];
    let lit_r = img.region_mean(rc - 6, cy - 6, rc + 6, cy + 6)[0];
    let (direct_l, direct_r) = (lit_l - amb_l, lit_r - amb_r);
    assert!(
        (direct_l - direct_r).abs() <= 0.02 * direct_l,
        "direct {direct_l} vs {direct_r}"
    );
}

/// REQ-VIS-004: the bitangent follows increasing v in world space also for
/// a mirroring model matrix (`vs_main_tex` negates w when det < 0): a
/// normal map tilted towards +B (G > 128) brightens the quad under a light
/// on the −y side (B = −y for this UV layout), both for the identity model
/// and for a model mirrored in x, by the same cos(θ − tilt) factor.
#[test]
fn req_vis_004_mirrored_model_keeps_bitangent_handedness() {
    let Some(ctx) = gpu("req_vis_004_mirrored_model_keeps_bitangent_handedness") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
    let q = upload_uv_quad(&mut r);
    let tilt = 30f32.to_radians();
    let map = solid(4, normal_texel([0.0, tilt.sin(), tilt.cos()]));
    let flat = r
        .create_material_textures_pbr(&MaterialTextureSet::default())
        .unwrap();
    let tilted = r
        .create_material_textures_pbr(&MaterialTextureSet {
            normal: Some(image(4, &map)),
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let mirrored: Mat4 = [
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let cam = camera_at(CAM_Z);
    let t = 45f32.to_radians();
    let lights = [PointLight::new(
        [0.0, -D * t.sin(), D * t.cos()],
        [1.0; 3],
        E0 * D * D,
        1000.0 * D,
    )];
    let (x0, x1) = (SIZE / 2 - 16, SIZE / 2 + 16);
    let n = decode_normal_texel([map[0], map[1], map[2]], 1.0);
    let alpha = n[1].atan2(n[2]);
    let ratio = (t - alpha).cos() / t.cos();
    for (name, model) in [("identity", IDENTITY), ("mirrored", mirrored)] {
        let draws = [draw(q, model, MaterialParams::lambert([0.8; 3]))];
        let f = frame(&cam, &lights, &draws, Environment::BLACK);
        let a = r.render_textured_to_image(ctx, &f, &[Some(flat)]).unwrap();
        let b = r
            .render_textured_to_image(ctx, &f, &[Some(tilted)])
            .unwrap();
        let (ma, mb) = (
            a.region_mean(x0, x0, x1, x1)[0],
            b.region_mean(x0, x0, x1, x1)[0],
        );
        assert!(ma > 0.1, "{name}: flat quad not lit ({ma})");
        assert!(
            (mb / ma - ratio).abs() <= 0.03 * ratio,
            "{name}: tilted / flat = {} vs {ratio}",
            mb / ma
        );
    }
}
