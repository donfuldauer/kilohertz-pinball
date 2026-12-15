//! The HDR post chain on a real adapter (5.2 verification 2 and the
//! tone-mapping, motion-blur and anti-aliasing criteria; gpu-tests, skips
//! without an adapter unless `PIN_REQUIRE_GPU=1`).
//!
//! Inputs are mostly CPU-made HDR images (`HdrInput`), so every expected
//! value is analytic. Snapshot: `tests/fixtures/post/bloom_spot.png`
//! (`PIN_UPDATE_SNAPSHOTS=1` rewrites). Images for the visual checklist go
//! to `<target dir>/tmp/5_2_images/`.
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::IDENTITY;
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MeshGeometry,
    PbrCamera, PbrRenderer, PointLight,
};
use pin_render::post::{
    AaMode, BloomConfig, FrameRenderer, HdrInput, LdrImage, MotionBall, MotionBlurConfig,
    PostChain, PostConfig, PostFrame, SceneBall, ToneMap, aces_film, luminance, screen_motion,
};
use std::path::PathBuf;
use std::sync::OnceLock;

fn ctx() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("post_gpu")).as_ref()
}

const N: u32 = 128;

fn image_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("5_2_images");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save_ldr(name: &str, img: &LdrImage) {
    let path = image_dir().join(format!("{name}.png"));
    image::save_buffer(
        &path,
        &img.to_rgba8(),
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!("[{name}] image: {}", path.display());
}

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

fn flat(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 3]) -> HdrImage {
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = f(x, y);
            pixels.push([c[0], c[1], c[2], 1.0]);
        }
    }
    HdrImage {
        width: w,
        height: h,
        pixels,
    }
}

fn srgb8(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

fn total_lum(img: &HdrImage) -> f64 {
    img.pixels
        .iter()
        .map(|p| f64::from(luminance([p[0], p[1], p[2]])))
        .sum()
}

fn chain(ctx: &GpuContext, w: u32, h: u32, config: PostConfig) -> PostChain {
    let mut c = PostChain::new(ctx, w, h, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    c.set_config(config);
    c
}

/// The ACES curve on the GPU matches the reference fit at sample points
/// (through 8-bit sRGB: ±1 code), with exposure applied first.
#[test]
fn aces_matches_the_reference_fit_at_sample_points() {
    let Some(ctx) = ctx() else { return };
    let samples = [
        0.0f32, 0.01, 0.05, 0.1, 0.18, 0.3, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 5.0, 8.0, 16.0, 100.0,
    ];
    let img = flat(16, 4, |x, _| [samples[x as usize]; 3]);
    let input = HdrInput::from_image(ctx, &img).unwrap();
    for exposure in [1.0f32, 0.5, 2.0] {
        let cfg = PostConfig {
            exposure,
            tone_map: ToneMap::AcesFilm,
            ..PostConfig::neutral()
        };
        let mut c = chain(ctx, 16, 4, cfg);
        let cam = camera();
        let out = c
            .render_to_ldr(
                ctx,
                &input.view,
                &PostFrame {
                    camera: &cam,
                    balls: &[],
                },
            )
            .unwrap();
        for (x, &s) in samples.iter().enumerate() {
            let want = srgb8(aces_film(s * exposure));
            for y in 0..4 {
                let got = out.at(x as u32, y);
                for k in 0..3 {
                    assert!(
                        got[k].abs_diff(want) <= 1,
                        "exposure {exposure}, x = {s}: got {got:?}, want {want}"
                    );
                }
                assert_eq!(got[3], 255);
            }
        }
    }
    // The curve itself at the classic reference points.
    assert!((aces_film(0.18) - 0.2670).abs() < 1e-3);
    assert!((aces_film(1.0) - 0.8038).abs() < 1e-3);
}

/// Neutral settings: the chain is the identity (HDR out equals HDR in;
/// LDR equals the plain sRGB encoding); sRGB and BGRA outputs agree.
#[test]
fn neutral_chain_is_the_identity_and_formats_agree() {
    let Some(ctx) = ctx() else { return };
    let img = flat(40, 24, |x, y| {
        [
            x as f32 / 40.0,
            y as f32 / 24.0,
            0.25 + 0.5 * ((x + y) % 2) as f32,
        ]
    });
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let mut c = chain(ctx, 40, 24, PostConfig::neutral());
    let hdr = c.render_to_hdr(ctx, &input.view, &frame).unwrap();
    for (a, b) in hdr.pixels.iter().zip(&img.pixels) {
        for k in 0..3 {
            assert!((a[k] - b[k]).abs() <= 1e-3 * (1.0 + b[k]), "{a:?} vs {b:?}");
        }
    }
    let ldr = c.render_to_ldr(ctx, &input.view, &frame).unwrap();
    for (got, p) in ldr.pixels.iter().zip(&img.pixels) {
        for k in 0..3 {
            assert!(got[k].abs_diff(srgb8(p[k])) <= 1, "{got:?} vs {p:?}");
        }
    }
    for format in [
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
    ] {
        let mut other = PostChain::new(ctx, 40, 24, format).unwrap();
        other.set_config(PostConfig::neutral());
        assert_eq!(other.output_format(), format);
        let o = other.render_to_ldr(ctx, &input.view, &frame).unwrap();
        for (a, b) in o.pixels.iter().zip(&ldr.pixels) {
            for k in 0..4 {
                assert!(a[k].abs_diff(b[k]) <= 1, "{format:?}: {a:?} vs {b:?}");
            }
        }
    }
    assert!(PostChain::new(ctx, 40, 24, wgpu::TextureFormat::Rgba16Float).is_err());
    assert!(PostChain::new(ctx, 0, 24, wgpu::TextureFormat::Rgba8Unorm).is_err());
    assert!(c.resize(0, 3).is_err());
    c.resize(20, 10).unwrap();
    assert_eq!(c.size(), (20, 10));
    assert!(
        HdrInput::from_image(
            ctx,
            &HdrImage {
                width: 2,
                height: 2,
                pixels: vec![]
            }
        )
        .is_err()
    );
}

/// A 4×4 spot centred on the pixel corner (64, 64), which every bloom mip
/// level shares, so the halo is exactly symmetric.
fn spot_image(value: f32, background: f32) -> HdrImage {
    flat(N, N, |x, y| {
        if (62..=65).contains(&x) && (62..=65).contains(&y) {
            [value; 3]
        } else {
            [background; 3]
        }
    })
}

/// Verification 2 (analytic part): bloom moves only the above-threshold
/// light and conserves the total luminance; the halo is centred and smooth.
#[test]
fn bloom_conserves_energy_and_is_centred() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let img = spot_image(40.0, 0.1);
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let mut cfg = PostConfig::neutral();
    cfg.bloom = BloomConfig::default();
    let mut c = chain(ctx, N, N, cfg);
    let out = c.render_to_hdr(ctx, &input.view, &frame).unwrap();
    assert_eq!(c.stats().bloom_levels, 6);
    let (before, after) = (total_lum(&img), total_lum(&out));
    let rel = (after - before) / before;
    println!("bloom energy: before {before:.3}, after {after:.3}, relative {rel:+.5}");
    assert!(rel.abs() < 0.01, "bloom changes the total by {rel:+.4}");
    // What moved: intensity × the above-threshold part of the spot.
    let moved = 16.0 * 0.15 * f64::from(luminance([40.0 - 1.0; 3]));
    let spot_after: f64 = (62..=65)
        .flat_map(|y| (62..=65).map(move |x| (x, y)))
        .map(|(x, y)| f64::from(luminance(rgb(out.at(x, y)))))
        .sum();
    let spot_before = 16.0 * f64::from(luminance([40.0; 3]));
    println!(
        "spot lost {:.3}, expected about {moved:.3}",
        spot_before - spot_after
    );
    assert!(spot_before - spot_after > 0.6 * moved && spot_before - spot_after < moved);
    // Far below the threshold and far from the spot: unchanged.
    for (x, y) in [(2, 2), (125, 3), (5, 120)] {
        let p = out.at(x, y);
        assert!((p[0] - 0.1).abs() < 2e-3, "background at {x},{y}: {p:?}");
    }
    // A visible halo, symmetric about the spot (four directions agree).
    for d in [4u32, 8, 16] {
        let s = [
            out.at(64 + d, 64)[0],
            out.at(63 - d, 64)[0],
            out.at(64, 64 + d)[0],
            out.at(64, 63 - d)[0],
        ];
        let mean = s.iter().sum::<f32>() / 4.0;
        println!("halo at {d}px: {s:?}");
        assert!(mean > 0.1 + 1e-3, "no halo at {d}px");
        for v in s {
            assert!(
                (v - mean).abs() < 0.1 * (mean - 0.1) + 2e-3,
                "asymmetric halo at {d}: {s:?}"
            );
        }
    }
    // Smooth: no blocky steps along a row (second difference small).
    let row: Vec<f32> = (40..90).map(|x| out.at(x, 70)[0]).collect();
    for w in row.windows(3) {
        let dd = (w[0] - 2.0 * w[1] + w[2]).abs();
        assert!(
            dd < 0.05 + 0.2 * w[1].abs().min(1.0),
            "step in halo row: {w:?}"
        );
    }

    // Whole-image bloom (threshold 0) conserves energy too.
    cfg.bloom.threshold = 0.0;
    cfg.bloom.knee = 0.0;
    cfg.bloom.firefly_clamp = 0.0;
    c.set_config(cfg);
    let out0 = c.render_to_hdr(ctx, &input.view, &frame).unwrap();
    let rel0 = (total_lum(&out0) - before) / before;
    println!("threshold 0: relative {rel0:+.5}");
    assert!(rel0.abs() < 0.01);
}

/// 5.2 review B1: the bloom chain conserves energy for any image size and
/// any source position (odd sizes used to drop every other source pixel
/// and double the rest). One 41-luminance pixel on black, firefly clamp
/// off, stepped through every parity, near the borders and in the corner.
#[test]
fn bloom_is_energy_conserving_at_every_position_and_odd_size() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let mut cfg = PostConfig::neutral();
    cfg.bloom = BloomConfig {
        firefly_clamp: 0.0,
        ..BloomConfig::default()
    };
    let k = f64::from(cfg.bloom.intensity);
    for (w, h) in [(127u32, 93u32), (96, 64), (1365, 767), (1919, 1079)] {
        let mut c = chain(ctx, w, h, cfg);
        let (cx, cy) = (w / 2, h / 2);
        let mut positions: Vec<(u32, u32, bool)> =
            [(0, 0), (1, 0), (0, 1), (1, 1), (2, 0), (3, 1), (2, 3)]
                .iter()
                .map(|&(dx, dy)| (cx + dx, cy + dy, true))
                .collect();
        positions.extend([
            (1, cy, false),
            (w - 2, cy, false),
            (w - 1, h - 1, false),
            (0, 0, false),
        ]);
        let mut halos = Vec::new();
        for (x, y, interior) in positions {
            let img = flat(w, h, |px, py| {
                if (px, py) == (x, y) {
                    [41.0; 3]
                } else {
                    [0.0; 3]
                }
            });
            let input = HdrInput::from_image(ctx, &img).unwrap();
            let out = c.render_to_hdr(ctx, &input.view, &frame).unwrap();
            let total = total_lum(&out);
            let src = f64::from(luminance(rgb(out.at(x, y))));
            let halo = (total - src) / (k * 40.0);
            let rel = (total - 41.0) / 41.0;
            let err = (total - 41.0) / (k * 40.0);
            println!(
                "{w}x{h} pixel ({x},{y}): total {rel:+.5} ({err:+.4} of the scattered part), halo / (k·40) {halo:.4}"
            );
            if interior {
                assert!(
                    rel.abs() < 0.005,
                    "{w}x{h} ({x},{y}): bloom changes the total by {rel:+.4}"
                );
                assert!(
                    (0.85..=1.0).contains(&halo),
                    "{w}x{h} ({x},{y}): halo {halo}"
                );
                halos.push(halo);
            } else {
                // Borders: mirrored levels; exact at edges that stay even
                // through the levels, else within 30 % of the scattered part
                // (DECISIONS "5.2 — fix round 1").
                let tol = if w % 2 == 0 && h % 2 == 0 { 0.01 } else { 0.3 };
                assert!(
                    err.abs() < tol,
                    "{w}x{h} ({x},{y}): border error {err:+.4} of the scattered part"
                );
            }
        }
        let (lo, hi) = halos
            .iter()
            .fold((f64::MAX, 0.0f64), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(
            hi - lo < 0.03,
            "{w}x{h}: halo depends on the position: {halos:?}"
        );
    }
}

/// SPEC §5.2, REQ-VIS-005. Check individual halo pixels against the
/// separable binomial impulse response (DECISIONS 5.2 B1/N1). A constant
/// field or a total-energy test cannot detect a misplaced tap.
#[test]
fn bloom_impulses_match_two_level_kernel_near_high_edges() {
    // Build a one-dimensional analysis filter and its doubled transpose
    // on a mirrored lattice. Fold indices after selecting the six taps.
    fn axis(n: usize, source: usize) -> [Vec<f64>; 2] {
        fn filter(input: &[f64], size: usize, twice_edge: usize, up: bool) -> Vec<f64> {
            let sample = |i: isize| {
                let j = if i < 0 { -1 - i } else { i } as usize;
                input[j.min(twice_edge - 1 - j)]
            };
            (0..size)
                .map(|i| {
                    let mut sum = 0.0;
                    for (k, weight) in [1., 5., 10., 10., 5., 1.].into_iter().enumerate() {
                        let offset = k as isize - 2;
                        let p = i as isize;
                        if !up {
                            sum += weight * sample(2 * p + offset) / 32.0;
                        } else if (p - offset) % 2 == 0 {
                            sum += weight * sample((p - offset) / 2) / 16.0;
                        }
                    }
                    sum
                })
                .collect()
        }
        let mut impulse = vec![0.; n];
        impulse[source] = 1.;
        let half = filter(&impulse, n.div_ceil(2), 2 * n, false);
        let quarter = filter(&half, n.div_ceil(4), n, false);
        // n = 4m or 4m−1. The quarter-level high edge rounds to
        // the boundary m in both cases (nearest even half-texel).
        let wide = filter(&quarter, half.len(), 2 * quarter.len(), true);
        [filter(&half, n, n, true), filter(&wide, n, n, true)]
    }

    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let mut cfg = PostConfig::neutral();
    cfg.bloom = BloomConfig {
        threshold: 0.0,
        knee: 0.0,
        firefly_clamp: 0.0,
        intensity: 0.5,
        radius: 0.5,
        max_levels: 2,
        ..BloomConfig::default()
    };
    for (w, h) in [(96, 64), (95, 63)] {
        let mut c = chain(ctx, w, h, cfg);
        for (x, y) in [(w - 9, h - 8), (w - 4, h - 3), (w - 1, h - 2)] {
            let img = flat(
                w,
                h,
                |i, j| if (i, j) == (x, y) { [16.; 3] } else { [0.; 3] },
            );
            let input = HdrInput::from_image(ctx, &img).unwrap();
            let out = c.render_to_hdr(ctx, &input.view, &frame).unwrap();
            assert_eq!(c.stats().bloom_levels, 2);
            let [ax, bx] = axis(w as usize, x as usize);
            let [ay, by] = axis(h as usize, y as usize);
            for j in h - 14..h {
                for i in w - 14..w {
                    let direct = if (i, j) == (x, y) { 8.0 } else { 0.0 };
                    let want = direct
                        + 4.0 * (ax[i as usize] * ay[j as usize] + bx[i as usize] * by[j as usize]);
                    let got = f64::from(out.at(i, j)[0]);
                    // Half-float intermediates and subnormal flush.
                    assert!(
                        (got - want).abs() <= 0.005 * want + 0.0001,
                        "{w}×{h} source ({x},{y}) at ({i},{j}) got {got}, expected {want}"
                    );
                }
            }
        }
    }
}

fn rgb(p: [f32; 4]) -> [f32; 3] {
    [p[0], p[1], p[2]]
}

/// The chrome-highlight case of 5.1 review N7: a single 3000-radiance pixel
/// feeds at most `firefly_clamp` into the bloom.
#[test]
fn firefly_clamp_bounds_the_halo() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let img = flat(N, N, |x, y| {
        if (x, y) == (64, 64) {
            [3000.0; 3]
        } else {
            [0.0; 3]
        }
    });
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let mut cfg = PostConfig::neutral();
    cfg.bloom = BloomConfig::default();
    let mut c = chain(ctx, N, N, cfg);
    let out = c.render_to_hdr(ctx, &input.view, &frame).unwrap();
    let halo: f64 = total_lum(&out) - f64::from(luminance(rgb(out.at(64, 64))));
    let bound = f64::from(cfg.bloom.intensity * cfg.bloom.firefly_clamp);
    println!("firefly halo {halo:.3} (bound {bound:.3})");
    assert!(halo <= bound * 1.01 && halo > 0.5 * bound);
    assert!(out.pixels.iter().all(|p| p.iter().all(|v| v.is_finite())));
    // Tone-mapped: no pixel next to the firefly saturates.
    let ldr = c.render_to_ldr(ctx, &input.view, &frame).unwrap();
    assert!(ldr.at(66, 64)[0] < 255);
}

/// Verification 2 (golden): the bloomed spot through ACES matches the
/// stored image, and the image energies agree.
#[test]
fn bloom_matches_the_golden_image() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let img = flat(N, N, |x, y| {
        let d2 = (x as f32 - 50.0).powi(2) + (y as f32 - 70.0).powi(2);
        let e2 = (x as f32 - 90.0).powi(2) + (y as f32 - 40.0).powi(2);
        let mut c = [0.05, 0.06, 0.08];
        if d2 < 16.0 {
            c = [30.0, 20.0, 8.0];
        }
        if e2 < 4.0 {
            c = [4.0, 8.0, 40.0];
        }
        c
    });
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let cfg = PostConfig {
        aa: AaMode::Off,
        motion_blur: MotionBlurConfig {
            enabled: false,
            ..Default::default()
        },
        ..PostConfig::default()
    };
    let mut c = chain(ctx, N, N, cfg);
    let hdr = c.render_to_hdr(ctx, &input.view, &frame).unwrap();
    let rel = (total_lum(&hdr) - total_lum(&img)) / total_lum(&img);
    assert!(rel.abs() < 0.01, "energy {rel:+.4}");
    let ldr = c.render_to_ldr(ctx, &input.view, &frame).unwrap();
    save_ldr("post_bloom_spots", &ldr);
    check_golden("bloom_spot", &ldr);
}

fn check_golden(name: &str, img: &LdrImage) {
    let got = img.to_rgba8();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/post")
        .join(format!("{name}.png"));
    if std::env::var("PIN_UPDATE_SNAPSHOTS").is_ok_and(|v| v.trim() == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::save_buffer(&path, &got, img.width, img.height, image::ColorType::Rgba8).unwrap();
        println!("[{name}] snapshot written to {}", path.display());
        return;
    }
    let want = image::open(&path)
        .unwrap_or_else(|e| panic!("[{name}] missing snapshot {} ({e})", path.display()))
        .to_rgba8();
    // A cropped or resized fixture must not pass on its first pixels.
    assert_eq!(
        want.dimensions(),
        (img.width, img.height),
        "[{name}] snapshot size"
    );
    let want = want.into_raw();
    assert_eq!(got.len(), want.len(), "[{name}] snapshot byte count");
    let (mut sum, mut far) = (0u64, 0usize);
    // Energy of the 8-bit images (linearised) must agree too.
    let lin = |v: u8| {
        let s = f64::from(v) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let (mut eg, mut ew) = (0.0f64, 0.0f64);
    for (g, w) in got.chunks(4).zip(want.chunks(4)) {
        let d: Vec<u32> = (0..3).map(|k| u32::from(g[k].abs_diff(w[k]))).collect();
        sum += u64::from(d.iter().sum::<u32>());
        far += usize::from(d.iter().any(|&v| v > 16));
        for k in 0..3 {
            eg += lin(g[k]);
            ew += lin(w[k]);
        }
    }
    let px = (img.width * img.height) as usize;
    let mean = sum as f64 / (px * 3) as f64;
    println!(
        "[{name}] snapshot: mean |diff| {mean:.3}/255, {far} px off by > 16/255, energy {eg:.2} vs {ew:.2}"
    );
    assert!(
        mean <= 3.0 && far * 50 <= px,
        "[{name}] differs from the golden"
    );
    assert!(
        (eg - ew).abs() <= 0.02 * ew,
        "[{name}] energy {eg} vs golden {ew}"
    );
}

/// A grey background with a textured disc where `ball` projects.
fn ball_image(cam: &PbrCamera, ball: &MotionBall) -> HdrImage {
    let m = screen_motion(cam, ball, 0.0, N, N).unwrap();
    flat(N, N, |x, y| {
        let (dx, dy) = (
            x as f32 + 0.5 - m.center_px[0],
            y as f32 + 0.5 - m.center_px[1],
        );
        if dx * dx + dy * dy < m.radius_px * m.radius_px {
            [
                0.9 + 0.05 * (dx / m.radius_px),
                0.85,
                0.8 + 0.05 * (dy / m.radius_px),
            ]
        } else {
            [0.1, 0.12, 0.15]
        }
    })
}

/// Mass, centroid and covariance `(sxx, syy, sxy)` of the luminance above
/// the background (`bg`): the ball's footprint.
fn ball_moments(img: &HdrImage, bg: f32) -> (f64, [f64; 2], [f64; 3]) {
    let (mut w, mut mx, mut my) = (0.0f64, 0.0f64, 0.0f64);
    let mut pts = Vec::new();
    for y in 0..N {
        for x in 0..N {
            let d = f64::from(luminance(rgb(img.at(x, y))) - bg);
            if d.abs() > 1e-4 {
                let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                pts.push((px, py, d));
                w += d;
                mx += d * px;
                my += d * py;
            }
        }
    }
    let (mx, my) = (mx / w, my / w);
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for (x, y, d) in pts {
        sxx += d * (x - mx) * (x - mx);
        syy += d * (y - my) * (y - my);
        sxy += d * (x - mx) * (y - my);
    }
    (w, [mx, my], [sxx / w, syy / w, sxy / w])
}

/// Motion blur: none for a still ball (bit-identical), and a streak along
/// the screen velocity for a moving one.
#[test]
fn motion_blur_is_zero_when_still_and_follows_the_velocity() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let mut cfg = PostConfig::neutral();
    cfg.motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_s: 1.0 / 60.0,
        samples: 32,
        max_length_px: 64.0,
    };
    let still = MotionBall {
        position: [0.0; 3],
        velocity: [0.0; 3],
        radius: 0.12,
    };
    let img = ball_image(&cam, &still);
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let mut c = chain(ctx, N, N, cfg);
    let out = c
        .render_to_hdr(
            ctx,
            &input.view,
            &PostFrame {
                camera: &cam,
                balls: &[still],
            },
        )
        .unwrap();
    assert_eq!(c.stats().blurred_balls, 0);
    // Bit-identical to the neutral chain without balls.
    let mut plain = chain(ctx, N, N, PostConfig::neutral());
    let reference = plain
        .render_to_hdr(
            ctx,
            &input.view,
            &PostFrame {
                camera: &cam,
                balls: &[],
            },
        )
        .unwrap();
    assert_eq!(out.pixels, reference.pixels, "a still ball must not blur");

    // Directions (pixel frame, y down): +x (screen right), +z (screen up),
    // diagonal.
    for (v, want) in [
        ([6.0f32, 0.0, 0.0], 0.0f32),
        ([0.0, 0.0, 6.0], -core::f32::consts::FRAC_PI_2),
        ([4.0, 0.0, 4.0], -core::f32::consts::FRAC_PI_4),
    ] {
        let ball = MotionBall {
            velocity: v,
            ..still
        };
        let m = screen_motion(&cam, &ball, cfg.motion_blur.shutter_s, N, N).unwrap();
        let out = c
            .render_to_hdr(
                ctx,
                &input.view,
                &PostFrame {
                    camera: &cam,
                    balls: &[ball],
                },
            )
            .unwrap();
        assert_eq!(c.stats().blurred_balls, 1);
        // Analytic: a centred shutter smears the footprint by a box of
        // length s = |displacement| along the velocity, so the footprint
        // covariance grows by (s²/12)·d̂d̂ᵀ (exactly (1 − 1/n²)·s²/12 for n
        // samples) and the centroid and mass stay put.
        let bg = luminance([0.1, 0.12, 0.15]);
        let (m_ref, c_ref, v_ref) = ball_moments(&reference, bg);
        let (m_out, c_out, v_out) = ball_moments(&out, bg);
        let dv = [
            v_out[0] - v_ref[0],
            v_out[1] - v_ref[1],
            v_out[2] - v_ref[2],
        ];
        let angle = (0.5 * (2.0 * dv[2]).atan2(dv[0] - dv[1])) as f32;
        let s = f64::from(m.displacement_px[0].hypot(m.displacement_px[1]));
        let n = f64::from(cfg.motion_blur.samples);
        let want_growth = (1.0 - 1.0 / (n * n)) * s * s / 12.0;
        let (ca, sa) = (f64::from(angle).cos(), f64::from(angle).sin());
        let along = ca * ca * dv[0] + 2.0 * ca * sa * dv[2] + sa * sa * dv[1];
        let across = sa * sa * dv[0] - 2.0 * ca * sa * dv[2] + ca * ca * dv[1];
        let vel_angle = m.displacement_px[1].atan2(m.displacement_px[0]);
        // Axis angle modulo π.
        let mut diff = (angle - vel_angle).rem_euclid(core::f32::consts::PI);
        if diff > core::f32::consts::FRAC_PI_2 {
            diff = core::f32::consts::PI - diff;
        }
        let shift = (c_out[0] - c_ref[0]).hypot(c_out[1] - c_ref[1]);
        println!(
            "velocity {v:?}: streak {:?} px, axis {:.1}° (velocity {:.1}°, want {:.1}°), variance growth along {along:.2} (analytic {want_growth:.2}) across {across:.3} px², centroid shift {shift:.3} px, mass {:+.4}",
            m.displacement_px,
            angle.to_degrees(),
            vel_angle.to_degrees(),
            want.to_degrees(),
            (m_out - m_ref) / m_ref
        );
        // Screen y points down: +z (up) moves towards row 0.
        assert!(
            (vel_angle - want).abs() < 1e-3,
            "screen motion direction {vel_angle}"
        );
        assert!(
            diff < 5f32.to_radians(),
            "streak axis off by {}°",
            diff.to_degrees()
        );
        assert!(
            (along - want_growth).abs() < 0.1 * want_growth,
            "streak variance {along} vs analytic {want_growth}"
        );
        assert!(
            across.abs() < 0.1 * want_growth,
            "blur across the velocity: {across}"
        );
        assert!(shift < 0.25, "centroid moved by {shift} px");
        // Energy roughly conserved (the ball smears, it does not vanish).
        let rel = (total_lum(&out) - total_lum(&reference)) / total_lum(&reference);
        assert!(rel.abs() < 0.03, "blur changes energy by {rel:+.4}");
        if v[0] > 5.0 {
            let mut ldr_cfg = cfg;
            ldr_cfg.tone_map = ToneMap::AcesFilm;
            c.set_config(ldr_cfg);
            let ldr = c
                .render_to_ldr(
                    ctx,
                    &input.view,
                    &PostFrame {
                        camera: &cam,
                        balls: &[ball],
                    },
                )
                .unwrap();
            save_ldr("post_motion_blur_streak", &ldr);
            c.set_config(cfg);
        }
    }
    // Length clamp.
    let fast = MotionBall {
        velocity: [600.0, 0.0, 0.0],
        ..still
    };
    let _ = c
        .render_to_hdr(
            ctx,
            &input.view,
            &PostFrame {
                camera: &cam,
                balls: &[fast],
            },
        )
        .unwrap();
    assert!((c.stats().max_blur_px - 64.0).abs() < 1e-3);
}

/// Two streaks that cross: every ball over a pixel during the shutter
/// contributes (not only the first in the list), so the image does not
/// depend on the order of `balls`, and it matches the per-sample model
/// "the ball over the pixel at that time, else the image".
#[test]
fn crossing_motion_blur_streaks_composite_in_any_order() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let mut cfg = PostConfig::neutral();
    cfg.motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_s: 1.0 / 60.0,
        samples: 32,
        max_length_px: 64.0,
    };
    // Red moves right through the crossing late in the shutter, green moves
    // up through it early: they are never over it at the same time.
    let red = MotionBall {
        position: [-0.2, 0.0, 0.0],
        velocity: [30.0, 0.0, 0.0],
        radius: 0.05,
    };
    let green = MotionBall {
        position: [0.0, 0.0, -0.1],
        velocity: [0.0, 0.0, 30.0],
        radius: 0.05,
    };
    const BG: [f32; 3] = [0.1, 0.12, 0.15];
    let balls = [(red, [1.0, 0.0, 0.0]), (green, [0.0, 1.0, 0.0])];
    let motion: Vec<_> = balls
        .iter()
        .map(|(b, _)| screen_motion(&cam, b, cfg.motion_blur.shutter_s, N, N).unwrap())
        .collect();
    let on = |k: usize, x: f32, y: f32| {
        let (dx, dy) = (x - motion[k].center_px[0], y - motion[k].center_px[1]);
        dx * dx + dy * dy < motion[k].radius_px * motion[k].radius_px
    };
    let source = |x: f32, y: f32| (0..2).find(|&k| on(k, x, y)).map_or(BG, |k| balls[k].1);
    let img = flat(N, N, |x, y| source(x as f32 + 0.5, y as f32 + 0.5));
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let mut c = chain(ctx, N, N, cfg);
    let mut run = |list: &[MotionBall]| {
        let out = c
            .render_to_hdr(
                ctx,
                &input.view,
                &PostFrame {
                    camera: &cam,
                    balls: list,
                },
            )
            .unwrap();
        assert_eq!(c.stats().blurred_balls, 2);
        out
    };
    let ab = run(&[red, green]);
    let ba = run(&[green, red]);
    assert_eq!(ab.pixels, ba.pixels, "the ball order changed the image");

    // Per-sample model, for pixels outside both still discs: the ball over
    // the pixel at that shutter time (if two are, the one the pixel is
    // deepest in, in disc radii), else the image.
    let n = cfg.motion_blur.samples;
    let (mut checked, mut off, mut both) = (0, 0, 0);
    for y in 0..N {
        for x in 0..N {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            if on(0, px, py) || on(1, px, py) {
                continue;
            }
            let mut want = [0.0f32; 3];
            for i in 0..n {
                let t = (i as f32 + 0.5) / n as f32 - 0.5;
                let (mut s, mut best) = (BG, f32::MAX);
                for k in 0..2 {
                    let m = &motion[k];
                    let d = m.displacement_px;
                    let (qx, qy) = ((px - d[0] * t).floor() + 0.5, (py - d[1] * t).floor() + 0.5);
                    let (dx, dy) = (qx - m.center_px[0], qy - m.center_px[1]);
                    let rank = (dx * dx + dy * dy) / (m.radius_px * m.radius_px);
                    if on(k, qx, qy) && rank < best {
                        best = rank;
                        s = balls[k].1;
                    }
                }
                for ch in 0..3 {
                    want[ch] += s[ch] / n as f32;
                }
            }
            let got = ab.at(x, y);
            checked += 1;
            if (0..3).any(|ch| (got[ch] - want[ch]).abs() > 2e-3) {
                off += 1;
            }
            // Where the streaks cross, both colours are in the pixel (the
            // first-ball-only shader left one of them out).
            if want[0] > BG[0] + 0.05 && want[1] > BG[1] + 0.05 {
                both += 1;
                assert!(
                    got[0] > BG[0] + 0.03 && got[1] > BG[1] + 0.03,
                    "crossing pixel {x},{y} = {got:?} (want {want:?})"
                );
            }
        }
    }
    println!("crossing streaks: {checked} px checked, {off} off the model, {both} crossing px");
    assert!(both >= 8, "the streaks cross in only {both} px");
    // Disc-edge pixels may round differently on the GPU.
    assert!(off * 200 <= checked, "{off} of {checked} px off the model");
}

fn lum4(p: [f32; 4]) -> f32 {
    luminance(rgb(p))
}

/// Anti-aliasing measurably reduces edge aliasing: against a 4×4
/// supersampled reference, the silhouette error drops by more than half.
#[test]
fn msaa_reduces_edge_aliasing() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let mut white = MaterialParams::lambert([0.0; 3]);
    white.emissive = [0.8, 0.8, 0.8];
    let scene = |pbr: &mut PbrRenderer| {
        let sphere = pbr
            .upload_mesh(&MeshGeometry::uv_sphere(0.5, 96, 64))
            .unwrap();
        vec![DrawItem {
            mesh: sphere,
            model: IDENTITY,
            material: white,
            transparent: false,
            emission: 0.0,
            double_sided: false,
        }]
    };
    // Reference: 4x resolution, box-filtered.
    let mut big = PbrRenderer::new(ctx, N * 4, N * 4).unwrap();
    let draws = scene(&mut big);
    let mut frame = FrameDesc::new(&cam, &[], &draws);
    frame.environment = Environment::BLACK;
    let hi = big.render_to_image(ctx, &frame).unwrap();
    let reference: Vec<f32> = (0..N * N)
        .map(|i| {
            let (x, y) = (i % N, i / N);
            let mut s = 0.0;
            for dy in 0..4 {
                for dx in 0..4 {
                    s += lum4(hi.at(x * 4 + dx, y * 4 + dy));
                }
            }
            s / 16.0
        })
        .collect();
    let mut errors = Vec::new();
    for aa in [AaMode::Off, AaMode::Msaa4] {
        let cfg = PostConfig {
            aa,
            ..PostConfig::neutral()
        };
        let mut fr = FrameRenderer::new(ctx, N, N, cfg).unwrap();
        assert_eq!(fr.pbr().msaa_samples(), aa.samples());
        let draws = scene(fr.pbr_mut());
        let mut frame = FrameDesc::new(&cam, &[], &draws);
        frame.environment = Environment::BLACK;
        let out = fr.render(ctx, &frame, &[]).unwrap();
        let (mut err, mut n) = (0.0f64, 0);
        for i in 0..(N * N) as usize {
            let r = reference[i];
            if r > 0.01 && r < 0.79 {
                err += f64::from((lum4(out.hdr.pixels[i]) - r).abs());
                n += 1;
            }
        }
        let e = err / f64::from(n.max(1));
        println!("{aa:?}: mean edge error {e:.4} over {n} edge px");
        errors.push(e);
        if aa == AaMode::Msaa4 {
            save_ldr("post_msaa_sphere", &out.ldr);
        }
    }
    assert!(
        errors[1] < 0.5 * errors[0],
        "MSAA error {} vs none {}",
        errors[1],
        errors[0]
    );
}

/// 5.1 review N4: with exposure and ACES before 8-bit encoding the lit
/// insert and the pearl sphere have no clipped flat regions.
#[test]
fn tone_mapping_leaves_no_clipped_regions_on_the_51_scenes() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    let lights = [PointLight::new([-1.5, -2.5, 2.0], [1.0; 3], 12.0, 50.0)];
    let mut fr = FrameRenderer::new(ctx, N, N, PostConfig::default()).unwrap();
    let sphere = fr
        .pbr_mut()
        .upload_mesh(&MeshGeometry::uv_sphere(0.5, 96, 64))
        .unwrap();
    for (name, kind, emission) in [
        ("light_insert_lit", MaterialKind::LightInsert, 1.0f32),
        ("ceramic_pearl", MaterialKind::CeramicPearl, 0.0),
        ("chrome_steel", MaterialKind::ChromeSteel, 0.0),
    ] {
        let mut d = DrawItem::new(sphere, IDENTITY, kind);
        d.emission = emission;
        let draws = [d];
        let mut frame = FrameDesc::new(&cam, &lights, &draws);
        frame.clear = [0.18, 0.18, 0.18, 1.0];
        let balls = [SceneBall {
            draw: 0,
            position: [0.0; 3],
            velocity: [0.0; 3],
            radius: 0.5,
        }];
        let out = fr.render(ctx, &frame, &balls).unwrap();
        let plain_clipped = out
            .hdr
            .pixels
            .iter()
            .filter(|p| p[0] >= 1.0 || p[1] >= 1.0 || p[2] >= 1.0)
            .count();
        let clipped = out
            .ldr
            .pixels
            .iter()
            .filter(|p| p[0] == 255 || p[1] == 255 || p[2] == 255)
            .count();
        let px = (N * N) as usize;
        println!(
            "{name}: {clipped} px saturated after ACES ({:.2} %), {plain_clipped} px ≥ 1 before",
            100.0 * clipped as f64 / px as f64
        );
        assert!(clipped * 200 <= px, "{name}: {clipped} saturated px");
        save_ldr(&format!("post_tonemapped_{name}"), &out.ldr);
    }
}

/// #14: a high-contrast foreground panel crossing the moving sphere must
/// stay sharp, both for a resolved pixel and after multisample resolve.
#[test]
fn motion_blur_uses_visible_ball_fragments() {
    let Some(ctx) = ctx() else { return };
    let cam = camera();
    for aa in [AaMode::Off, AaMode::Msaa4] {
        let mut cfg = PostConfig::neutral();
        cfg.aa = aa;
        cfg.motion_blur = MotionBlurConfig {
            enabled: true,
            shutter_s: 1.0 / 60.0,
            samples: 24,
            max_length_px: 64.0,
        };
        let mut fr = FrameRenderer::new(ctx, N, N, cfg).unwrap();
        let sphere = fr
            .pbr_mut()
            .upload_mesh(&MeshGeometry::uv_sphere(0.12, 48, 24))
            .unwrap();
        let panel = fr.pbr_mut().upload_mesh(&MeshGeometry::quad(0.36)).unwrap();
        let mut ball = DrawItem::new(sphere, IDENTITY, MaterialKind::Rubber);
        ball.material.emissive = [0.9, 0.0, 0.0];
        let still = SceneBall {
            draw: 0,
            position: [0.; 3],
            velocity: [0.; 3],
            radius: 0.12,
        };
        let moving = SceneBall {
            velocity: [18., 0., 0.],
            ..still
        };
        // 0 covers the whole ball. -0.18 puts the right edge on the
        // screen centre. -1 leaves all the swept capsule uncovered.
        for (name, x) in [("hidden", 0.), ("half", -0.18), ("visible", -1.)] {
            let panel_model = [
                [1., 0., 0., 0.],
                [0., 0., 1., 0.],
                [0., -1., 0., 0.],
                [x, -0.5, 0., 1.],
            ];
            let mut wall = DrawItem::new(panel, panel_model, MaterialKind::Rubber);
            wall.material.emissive = [0.0, 0.6, 0.0];
            let draws = [ball, wall];
            let mut frame = FrameDesc::new(&cam, &[], &draws);
            frame.environment = Environment::BLACK;
            frame.clear = [0., 0., 0., 1.];
            let sharp = fr.render(ctx, &frame, &[still]).unwrap();
            fr.post_mut().reset_camera_history();
            let blurred = fr.render(ctx, &frame, &[moving]).unwrap();
            let changed = sharp
                .ldr
                .pixels
                .iter()
                .zip(&blurred.ldr.pixels)
                .filter(|(a, b)| a != b)
                .count();
            let left = sharp.ldr.at(60, 64);
            let right = sharp.ldr.at(68, 64);
            assert_eq!(left[1] > 128, name != "visible");
            assert_eq!(right[0] > 128, name != "hidden");
            if name == "hidden" {
                assert_eq!(changed, 0, "hidden sphere left a streak, {aa:?}");
            } else {
                assert!(
                    changed > 70,
                    "missing visible motion, {aa:?} {name}: {changed}"
                );
                assert!(
                    blurred.ldr.at(78, 64)[0] > 20,
                    "expected a streak into clear space"
                );
            }
            if name == "half" {
                assert_eq!(
                    blurred.ldr.at(68, 64)[1],
                    right[1],
                    "panel leaked onto the ball"
                );
                for y in 48..80 {
                    for x in 48..64 {
                        assert_eq!(
                            sharp.ldr.at(x, y),
                            blurred.ldr.at(x, y),
                            "occluder changed at ({x},{y}), {aa:?}"
                        );
                    }
                }
            }
            let returned = fr.render(ctx, &frame, &[still]).unwrap();
            assert_eq!(
                sharp.ldr, returned.ldr,
                "motion survived a stationary frame"
            );
            save_ldr(&format!("motion_{aa:?}_{name}"), &blurred.ldr);
        }
    }
}
