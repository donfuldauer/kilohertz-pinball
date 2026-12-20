//! KP-234 implementer GPU tests: every anti-aliasing mode rendered through
//! the whole frame (PBR + post), the live MSAA / post-AA switch, and
//! anisotropic filtering of the material textures (gpu-tests; skips
//! without an adapter unless `PIN_REQUIRE_GPU=1`).
//!
//! The device enables `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` where the
//! adapter offers it, so MSAA 2× and 8× run where the adapter supports them;
//! a count it does not support is checked for its fallback and reason
//! instead. Image policy (R12): analytic assertions only (edge error against
//! an 8× supersampled reference, intermediate edge values, flat regions);
//! the images for the visual checklist go to
//! `<target tmp>/kp234_images/` and are not snapshots.
#![cfg(feature = "gpu-tests")]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, GpuOptions, REQUIRE_GPU_ENV, require_gpu};
use pin_render::pbr::math::{Mat4, PbrCamera};
use pin_render::pbr::{
    ANISOTROPY_LEVELS, DrawItem, Environment, FrameDesc, HdrImage, MaterialParams,
    MaterialTextureSet, MeshGeometry, PbrRenderer, TextureImage, TextureWrap, snap_anisotropy,
};
use pin_render::post::{AaCapabilities, AaMode, FrameRenderer, LdrImage, PostConfig};

const N: u32 = 96;
/// Super-sampling factor of the reference.
const SS: u32 = 8;
/// Linear radiance of the shapes (display ≈ 231 under the linear tone map).
const BRIGHT: f32 = 0.8;

fn ctx() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| {
        match GpuContext::new_headless_with_features(
            &GpuOptions::from_env(),
            wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
        ) {
            Ok(ctx) => {
                let info = ctx.adapter_info();
                println!(
                    "[kp234_aa_gpu] adapter: {} ({:?}), MSAA counts {:?}",
                    info.name,
                    info.backend,
                    AaCapabilities::query(&ctx).supported_sample_counts()
                );
                Some(ctx)
            }
            Err(e) if require_gpu() => panic!("[kp234_aa_gpu] {REQUIRE_GPU_ENV}=1 but {e}"),
            Err(e) => {
                println!("[kp234_aa_gpu] SKIP: {e}");
                None
            }
        }
    })
    .as_ref()
}

fn image_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("kp234_images");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save_rgba(name: &str, w: u32, h: u32, rgba: &[u8]) {
    let path = image_dir().join(format!("{name}.png"));
    image::save_buffer(&path, rgba, w, h, image::ColorType::Rgba8).unwrap();
    println!("[{name}] image: {}", path.display());
}

fn srgb8(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    255.0
        * if x <= 0.003_130_8 {
            x * 12.92
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
}

/// Camera on −y looking at the origin, z up (image plane: x right, z up).
fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.1,
        20.0,
    )
}

/// A uniformly glowing material (no lighting term).
fn glow() -> MaterialParams {
    let mut m = MaterialParams::lambert([0.0; 3]);
    m.emissive = [BRIGHT; 3];
    m
}

/// The test scene: a large quad facing the camera, rotated 20° in the image
/// plane so its right edge is a slanted straight line, and a sphere (a
/// disc on screen), both glowing on black.
fn scene(pbr: &mut PbrRenderer) -> Vec<DrawItem> {
    let quad = pbr.upload_mesh(&MeshGeometry::quad(1.6)).unwrap();
    let sphere = pbr
        .upload_mesh(&MeshGeometry::uv_sphere(0.28, 96, 48))
        .unwrap();
    let (s, c) = 20f32.to_radians().sin_cos();
    // Columns: local x and y in the image plane (rotated), local z → −y.
    let quad_model: Mat4 = [
        [c, 0.0, s, 0.0],
        [-s, 0.0, c, 0.0],
        [0.0, -1.0, 0.0, 0.0],
        [-0.75, 0.0, 0.0, 1.0],
    ];
    let sphere_model: Mat4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.4, 0.0, -0.3, 1.0],
    ];
    let item = |mesh, model| DrawItem {
        mesh,
        model,
        material: glow(),
        transparent: false,
        emission: 0.0,
        double_sided: false,
    };
    vec![item(quad, quad_model), item(sphere, sphere_model)]
}

fn frame<'a>(cam: &'a PbrCamera, draws: &'a [DrawItem]) -> FrameDesc<'a> {
    let mut f = FrameDesc::new(cam, &[], draws);
    f.environment = Environment::BLACK;
    f.clear = [0.0, 0.0, 0.0, 1.0];
    f
}

/// The display value an ideal area filter gives each pixel: the sRGB
/// encoding of the mean linear radiance over 8×8 samples.
fn reference(ctx: &GpuContext) -> Vec<f32> {
    let cam = camera();
    let mut big = PbrRenderer::new(ctx, N * SS, N * SS).unwrap();
    let draws = scene(&mut big);
    let hi = big.render_to_image(ctx, &frame(&cam, &draws)).unwrap();
    (0..N * N)
        .map(|i| {
            let (x, y) = (i % N, i / N);
            let mut s = 0.0;
            for dy in 0..SS {
                for dx in 0..SS {
                    s += hi.at(x * SS + dx, y * SS + dy)[1];
                }
            }
            srgb8(s / (SS * SS) as f32)
        })
        .collect()
}

fn render(ctx: &GpuContext, fr: &mut FrameRenderer) -> LdrImage {
    let cam = camera();
    let draws = scene(fr.pbr_mut());
    fr.render(ctx, &frame(&cam, &draws), &[]).unwrap().ldr
}

struct Metrics {
    /// Mean |output − reference| over edge pixels (display units).
    error: f64,
    /// Distinct intermediate values over the image.
    values: usize,
    /// Intermediate pixels (edge spread) summed over the rows.
    spread: usize,
}

fn metrics(out: &LdrImage, reference: &[f32]) -> Metrics {
    let full = srgb8(BRIGHT);
    let (mut err, mut n) = (0.0f64, 0u32);
    let mut values = BTreeSet::new();
    let mut spread = 0;
    for (p, &r) in out.pixels.iter().zip(reference) {
        if r > 1.0 && r < full - 1.0 {
            err += f64::from((f32::from(p[1]) - r).abs());
            n += 1;
        }
        let v = f32::from(p[1]);
        if v > 2.0 && v < full - 2.0 {
            values.insert(p[1]);
            spread += 1;
        }
    }
    Metrics {
        error: err / f64::from(n.max(1)),
        values: values.len(),
        spread,
    }
}

/// Pixels whose 5×5 neighbourhood in the reference is all background or
/// all shape (no edge within 2 px).
fn flat_pixels(reference: &[f32]) -> Vec<(u32, u32)> {
    let full = srgb8(BRIGHT);
    let mut out = Vec::new();
    for y in 0..N {
        for x in 0..N {
            let (mut lo, mut hi) = (false, false);
            for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let px = (x as i32 + dx).clamp(0, N as i32 - 1) as u32;
                    let py = (y as i32 + dy).clamp(0, N as i32 - 1) as u32;
                    let r = reference[(py * N + px) as usize];
                    lo |= r < full - 0.5;
                    hi |= r > 0.5;
                }
            }
            if !(lo && hi) {
                out.push((x, y));
            }
        }
    }
    out
}

/// Acceptance criterion (a) and requirements 2–3: per mode (Off, PostAa,
/// MSAA 2×, 4×, 8×) the whole frame of a slanted straight edge and a disc.
/// Every AA mode has more intermediate edge values and a wider edge spread
/// than Off, a lower mean edge error against the 8× supersampled reference,
/// and flat regions equal to Off within 1 LSB; MSAA 8× is at least as good
/// as 4×, and 4× as 2×. A count the adapter does not support is not run:
/// its fallback and reason are asserted instead.
#[test]
fn every_aa_mode_reduces_edge_aliasing() {
    let Some(ctx) = ctx() else { return };
    let caps = AaCapabilities::query(ctx);
    let reference = reference(ctx);
    let flat = flat_pixels(&reference);
    assert!(flat.len() > (N * N / 2) as usize, "{} flat px", flat.len());
    let mut off = None;
    let mut errors = Vec::new();
    for mode in AaMode::ALL {
        let config = PostConfig {
            aa: mode,
            ..PostConfig::neutral()
        };
        if let Err(why) = caps.check(mode) {
            println!("{mode:?}: not supported here ({why}); checking the fallback");
            let fr = FrameRenderer::new(ctx, N, N, config).unwrap();
            let r = fr.aa_resolution();
            assert_eq!(r.requested, mode);
            assert_ne!(r.mode, mode);
            assert!(caps.check(r.mode).is_ok());
            let reason = r.reason.as_deref().unwrap();
            assert!(reason.contains(mode.label()) && reason.contains(r.mode.label()));
            assert_eq!(fr.pbr().msaa_samples(), r.mode.samples());
            continue;
        }
        let mut fr = FrameRenderer::new(ctx, N, N, config).unwrap();
        assert!(fr.aa_resolution().is_exact());
        assert_eq!(fr.pbr().msaa_samples(), mode.samples());
        let out = render(ctx, &mut fr);
        assert_eq!(
            fr.post().stats().aa_passes,
            u32::from(mode == AaMode::PostAa)
        );
        save_rgba(&format!("kp234_{mode:?}"), N, N, &out.to_rgba8());
        let m = metrics(&out, &reference);
        println!(
            "{mode:?}: edge error {:.2}, {} intermediate values, spread {} px",
            m.error, m.values, m.spread
        );
        // Grey stays grey (no colour fringes).
        assert!(out.pixels.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
        match &off {
            None => {
                assert_eq!(mode, AaMode::Off);
                off = Some((out, m));
            }
            Some((off_img, off_m)) => {
                assert!(
                    m.values > off_m.values,
                    "{mode:?}: {} intermediate values vs Off {}",
                    m.values,
                    off_m.values
                );
                assert!(
                    m.spread > off_m.spread,
                    "{mode:?}: spread {} vs Off {}",
                    m.spread,
                    off_m.spread
                );
                assert!(
                    m.error < 0.75 * off_m.error,
                    "{mode:?}: edge error {} vs Off {}",
                    m.error,
                    off_m.error
                );
                for &(x, y) in &flat {
                    let (p, q) = (out.at(x, y), off_img.at(x, y));
                    assert!(
                        (0..3).all(|c| p[c].abs_diff(q[c]) <= 1),
                        "{mode:?}: flat pixel {x},{y} {p:?} vs Off {q:?}"
                    );
                }
                if mode.samples() > 1 {
                    errors.push((mode.samples(), m.error));
                }
            }
        }
    }
    for w in errors.windows(2) {
        assert!(
            w[1].1 <= w[0].1 + 0.5,
            "MSAA {}x error {} above {}x error {}",
            w[1].0,
            w[1].1,
            w[0].0,
            w[0].1
        );
    }
}

/// Requirements 3 and 5: switching modes live on one renderer (4× → 8× → 2×
/// → Off → PostAa → 4×) renders, after every switch, the same frame as a
/// renderer built for that mode; the switch keeps meshes and needs no new
/// device. `set_config_resolved` reports each resolution.
#[test]
fn live_aa_switch_renders_correct_frames() {
    let Some(ctx) = ctx() else { return };
    let caps = AaCapabilities::query(ctx);
    let cam = camera();
    let mut live = FrameRenderer::new(ctx, N, N, PostConfig::neutral()).unwrap();
    let draws = scene(live.pbr_mut());
    let sequence = [
        AaMode::Msaa4,
        AaMode::Msaa8,
        AaMode::Msaa2,
        AaMode::Off,
        AaMode::PostAa,
        AaMode::Msaa4,
        AaMode::Msaa8,
    ];
    for mode in sequence {
        let config = PostConfig {
            aa: mode,
            ..PostConfig::neutral()
        };
        let r = live.set_config_resolved(config).unwrap();
        assert_eq!(r, caps.resolve(mode));
        assert_eq!(live.aa_resolution(), &r);
        assert_eq!(live.pbr().msaa_samples(), r.mode.samples());
        assert_eq!(live.post().config().aa, r.mode);
        let got = live.render(ctx, &frame(&cam, &draws), &[]).unwrap().ldr;
        let mut fresh = FrameRenderer::new(
            ctx,
            N,
            N,
            PostConfig {
                aa: r.mode,
                ..PostConfig::neutral()
            },
        )
        .unwrap();
        let want = render(ctx, &mut fresh);
        assert!(
            got == want,
            "{mode:?} (applied {:?}): live frame differs",
            r.mode
        );
    }
}

/// Requirement 3: `set_msaa_samples` accepts only 1, 2, 4, 8 that the device
/// supports (a refusal carries the reason and changes nothing) and the same
/// count is a no-op; the strict `set_config` refuses an unsupported mode.
#[test]
fn msaa_sample_count_checks() {
    let Some(ctx) = ctx() else { return };
    let mut pbr = PbrRenderer::new(ctx, 16, 16).unwrap();
    let caps = pbr.aa_capabilities().clone();
    assert_eq!(caps, AaCapabilities::query(ctx));
    for bad in [0, 3, 5, 16, 32] {
        let e = pbr.set_msaa_samples(bad).unwrap_err().to_string();
        assert!(e.contains(&bad.to_string()), "{e}");
        assert_eq!(pbr.msaa_samples(), 1);
    }
    for n in [2, 4, 8, 4, 4, 1, 8, 2] {
        match pbr.set_msaa_samples(n) {
            Ok(()) => assert_eq!(pbr.msaa_samples(), n),
            Err(e) => {
                assert!(!caps.supports_samples(n), "{n}: {e}");
                assert!(e.to_string().contains("not supported"), "{e}");
            }
        }
    }
}

/// A 64×64 checker of 4-texel squares (black / white).
fn checker() -> Vec<u8> {
    let mut v = Vec::with_capacity(64 * 64 * 4);
    for y in 0..64u32 {
        for x in 0..64u32 {
            let c = if ((x / 4) + (y / 4)) % 2 == 0 { 255 } else { 0 };
            v.extend_from_slice(&[c, c, c, 255]);
        }
    }
    v
}

const PLANE: f32 = 24.0;
const REPEAT: f32 = 24.0;

/// A glowing checker plane (z = 0) seen at a grazing angle.
struct Grazing {
    pbr: PbrRenderer,
    draws: Vec<DrawItem>,
    material: pin_render::pbr::MaterialTexturesId,
}

/// `level`: set the anisotropy before the material is created.
fn grazing(ctx: &GpuContext, level: Option<u32>) -> Grazing {
    let mut pbr = PbrRenderer::new(ctx, 128, 128).unwrap();
    if let Some(level) = level {
        pbr.set_anisotropy(level);
    }
    let q = MeshGeometry::quad(PLANE);
    let uvs: Vec<[f32; 2]> = q
        .positions
        .iter()
        .map(|p| [(p[0] / PLANE + 0.5) * REPEAT, (p[1] / PLANE + 0.5) * REPEAT])
        .collect();
    let mesh = pbr
        .upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
        .unwrap();
    let texels = checker();
    let material = pbr
        .create_material_textures_pbr(&MaterialTextureSet {
            emissive: Some(TextureImage {
                width: 64,
                height: 64,
                rgba8: &texels,
                wrap: TextureWrap::Repeat,
            }),
            emissive_scale: 1.0,
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let mut m = MaterialParams::lambert([0.0; 3]);
    m.emissive = [0.0; 3];
    let draws = vec![DrawItem {
        mesh,
        model: pin_render::pbr::math::IDENTITY,
        material: m,
        transparent: false,
        emission: 0.0,
        double_sided: true,
    }];
    Grazing {
        pbr,
        draws,
        material,
    }
}

fn grazing_camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, -11.5, 0.35],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        40f32.to_radians(),
        1.0,
        0.05,
        50.0,
    )
}

fn render_grazing(ctx: &GpuContext, g: &mut Grazing) -> HdrImage {
    let cam = grazing_camera();
    let mut f = FrameDesc::new(&cam, &[], &g.draws);
    f.environment = Environment::BLACK;
    g.pbr
        .render_textured_to_image(ctx, &f, &[Some(g.material)])
        .unwrap()
}

/// Mean horizontal gradient of the far plane (rows just below the horizon,
/// where the checker recedes fastest): the detail anisotropy keeps.
fn far_detail(img: &HdrImage) -> f64 {
    let (mut sum, mut n) = (0.0f64, 0u32);
    for y in 0..img.height {
        let row_mean: f32 = (0..img.width).map(|x| img.at(x, y)[1]).sum::<f32>() / img.width as f32;
        // Rows with plane coverage only, far half of the plane.
        if row_mean <= 0.01 || y > img.height / 2 + 12 {
            continue;
        }
        for x in 1..img.width {
            sum += f64::from((img.at(x, y)[1] - img.at(x - 1, y)[1]).abs());
            n += 1;
        }
    }
    sum / f64::from(n.max(1))
}

fn save_hdr(name: &str, img: &HdrImage) {
    let rgba: Vec<u8> = img
        .pixels
        .iter()
        .flat_map(|p| {
            let v = srgb8(p[1]).round() as u8;
            [v, v, v, 255]
        })
        .collect();
    save_rgba(name, img.width, img.height, &rgba);
}

/// Requirement 4: anisotropy 1 (default) renders exactly as before the
/// setting existed; 16× keeps more far detail than 1× (and 4× is in
/// between or equal); setting the level live, after the material's bind
/// group exists, changes the image without re-creating the material (same
/// id), and going back to 1 restores the original bytes. Levels snap to
/// [1, 2, 4, 8, 16].
#[test]
fn anisotropy_sharpens_grazing_textures_live() {
    let Some(ctx) = ctx() else { return };
    let mut g = grazing(ctx, None);
    assert_eq!(g.pbr.anisotropy(), 1);
    let base = render_grazing(ctx, &mut g);
    // The same scene on a renderer whose anisotropy was never touched.
    assert_eq!(g.pbr.set_anisotropy(1), 1);
    let same = render_grazing(ctx, &mut g);
    assert!(same.pixels == base.pixels, "anisotropy 1 changed the image");
    let mut detail = Vec::new();
    for level in [1u32, 4, 16] {
        assert_eq!(g.pbr.set_anisotropy(level), level as u16);
        assert_eq!(g.pbr.anisotropy(), level as u16);
        let img = render_grazing(ctx, &mut g);
        let d = far_detail(&img);
        println!("anisotropy {level}x: far detail {d:.5}");
        save_hdr(&format!("kp234_aniso_{level}x"), &img);
        detail.push((level, d, img));
    }
    let (d1, d4, d16) = (detail[0].1, detail[1].1, detail[2].1);
    assert!(d16 > 1.1 * d1, "16x far detail {d16} not above 1x {d1}");
    assert!(d4 >= d1 && d16 >= d4 * 0.98, "1x {d1}, 4x {d4}, 16x {d16}");
    assert!(
        detail[2].2.pixels != base.pixels,
        "16x left the image unchanged"
    );
    // Back to 1: the original bytes.
    assert_eq!(g.pbr.set_anisotropy(0), 1);
    let back = render_grazing(ctx, &mut g);
    assert!(back.pixels == base.pixels, "returning to 1x differs");
    // Snapping, and a material created after the change uses the level.
    assert_eq!(g.pbr.set_anisotropy(12), 8);
    assert_eq!(g.pbr.set_anisotropy(1000), 16);
    assert_eq!(snap_anisotropy(1000), *ANISOTROPY_LEVELS.last().unwrap());
    let later = grazing_with(ctx, 16);
    assert!(
        later.pixels == detail[2].2.pixels,
        "a later material ignores 16x"
    );
}

/// The grazing scene on a renderer whose anisotropy is set before the
/// material is created.
fn grazing_with(ctx: &GpuContext, level: u32) -> HdrImage {
    let mut g = grazing(ctx, Some(level));
    render_grazing(ctx, &mut g)
}
