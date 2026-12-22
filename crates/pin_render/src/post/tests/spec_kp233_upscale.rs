//! KP-233 spec tests (Independent Tester): render scale 50-200 % in 5 %
//! steps, supersampling above 100 %, and the edge-adaptive spatial upscaler
//! with contrast-adaptive sharpening next to the bilinear one (#530).
//!
//! Written black-box from the brief's contract (`crate::post::` public API
//! only). CPU tests need no GPU; GPU tests run behind `gpu-tests` on a real
//! adapter (lavapipe on CI) and skip without one unless `PIN_REQUIRE_GPU=1`.
//! Every test name starts with the requirement (`req_…`) or acceptance
//! criterion (`ac1_…`) it checks.
#![allow(clippy::needless_range_loop)]

use crate::post::{
    MAX_RENDER_SCALE, MIN_RENDER_SCALE, RENDER_SCALE_STEP_PERCENT, UpscaleConfig, Upscaler,
    render_scale_percent, scene_size, snap_render_scale,
};
use proptest::prelude::*;

// ---------------------------------------------------------------------------
// Group 1: snap_render_scale (render scale 50-200 % in 5 % steps).
// ---------------------------------------------------------------------------

/// Requirement "render scale 50-200 % in 5 % steps": the bounds and step
/// constants match the contract.
#[test]
fn req_render_scale_constants() {
    assert_eq!(MIN_RENDER_SCALE, 0.5);
    assert_eq!(MAX_RENDER_SCALE, 2.0);
    assert_eq!(RENDER_SCALE_STEP_PERCENT, 5);
}

/// Requirement "render scale 50-200 % in 5 % steps": non-finite input gives
/// 1.0, out-of-range input clamps, and rounding goes to the nearest 5 %
/// step with ties rounding up.
#[test]
fn req_render_scale_snap_special_values() {
    assert_eq!(snap_render_scale(f32::NAN), 1.0);
    assert_eq!(snap_render_scale(-f32::NAN), 1.0);
    assert_eq!(snap_render_scale(f32::INFINITY), 1.0);
    assert_eq!(snap_render_scale(f32::NEG_INFINITY), 1.0);
    for below in [0.0f32, -0.0, -1.0, 0.1, 0.4, 0.47, 0.49, -1e30, f32::MIN] {
        assert_eq!(snap_render_scale(below), 0.5, "{below}");
    }
    for above in [2.03f32, 2.1, 3.0, 100.0, 1e30, f32::MAX] {
        assert_eq!(snap_render_scale(above), 2.0, "{above}");
    }
    assert_eq!(snap_render_scale(0.675), 0.70);
    assert_eq!(snap_render_scale(0.674), 0.65);
    assert_eq!(snap_render_scale(1.0), 1.0);
    assert_eq!(snap_render_scale(1.024), 1.0);
    assert_eq!(snap_render_scale(1.026), 1.05);
}

/// Requirement "render scale 50-200 % in 5 % steps": every exact step
/// 0.50, 0.55, … 2.00 is a fixed point and maps to its percent.
#[test]
fn req_render_scale_exact_steps_are_fixed_points() {
    for p in (50u32..=200).step_by(5) {
        let s = p as f32 / 100.0;
        assert_eq!(snap_render_scale(s), s, "{p} %");
        assert_eq!(render_scale_percent(s), p, "{p} %");
    }
}

/// Requirement "render scale 50-200 % in 5 % steps": the percent helper.
#[test]
fn req_render_scale_percent_reference_points() {
    assert_eq!(render_scale_percent(0.5), 50);
    assert_eq!(render_scale_percent(1.0), 100);
    assert_eq!(render_scale_percent(2.0), 200);
    assert_eq!(render_scale_percent(0.67), 65);
    assert_eq!(render_scale_percent(0.68), 70);
    assert_eq!(render_scale_percent(f32::NAN), 100);
    assert_eq!(render_scale_percent(0.0), 50);
    assert_eq!(render_scale_percent(9.0), 200);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// Requirement "render scale 50-200 % in 5 % steps": any f32 bit pattern
    /// snaps to a multiple of 0.05 in 0.50..=2.00 that equals
    /// `render_scale_percent(x) / 100`, the snap is idempotent and it is the
    /// nearest step for in-range input.
    #[test]
    fn req_render_scale_snap_any_bits(bits in any::<u32>()) {
        let x = f32::from_bits(bits);
        let s = snap_render_scale(x);
        let p = render_scale_percent(x);
        prop_assert!(s.is_finite());
        prop_assert!((0.5..=2.0).contains(&s), "{x} -> {s}");
        prop_assert!((50..=200).contains(&p), "{x} -> {p}");
        prop_assert_eq!(p % 5, 0, "{} -> {}", x, p);
        prop_assert_eq!(s, p as f32 / 100.0, "{} -> {} / {}", x, s, p);
        prop_assert_eq!(snap_render_scale(s), s);
        prop_assert_eq!(render_scale_percent(s), p);
        if x.is_finite() && (0.5..=2.0).contains(&x) {
            // Nearest multiple of 0.05 (a hair of slack for f32 ties).
            prop_assert!((f64::from(s) - f64::from(x)).abs() <= 0.025 + 1e-6, "{x} -> {s}");
        }
    }

    /// Requirement "render scale 50-200 % in 5 % steps": snapping is
    /// monotone non-decreasing.
    #[test]
    fn req_render_scale_snap_monotone(a in -1.0f32..4.0, b in -1.0f32..4.0) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        prop_assert!(snap_render_scale(lo) <= snap_render_scale(hi), "{lo} {hi}");
        prop_assert!(render_scale_percent(lo) <= render_scale_percent(hi), "{lo} {hi}");
    }

    /// Requirement "render scale 50-200 % in 5 % steps": the percent is
    /// always a multiple of 5 in 50..=200.
    #[test]
    fn req_render_scale_percent_any_bits(bits in any::<u32>()) {
        let p = render_scale_percent(f32::from_bits(bits));
        prop_assert!((50..=200).contains(&p));
        prop_assert_eq!(p % RENDER_SCALE_STEP_PERCENT, 0);
    }
}

// ---------------------------------------------------------------------------
// Group 3: scene_size (render-scale plumbing, supersampling above 100 %).
// ---------------------------------------------------------------------------

/// Independent reference: `ceil(side · percent / 100)` in u64, at least 1,
/// never above `u32::MAX`.
fn reference_side(side: u32, percent: u32) -> u32 {
    let v = (u64::from(side) * u64::from(percent)).div_ceil(100);
    v.clamp(1, u64::from(u32::MAX)) as u32
}

/// Requirement "render scale plumbing": fixed reference points.
#[test]
fn req_scene_size_reference_points() {
    assert_eq!(scene_size((1920, 1080), 1.0), (1920, 1080));
    assert_eq!(scene_size((1920, 1080), 0.5), (960, 540));
    assert_eq!(scene_size((1921, 1081), 0.5), (961, 541));
    assert_eq!(scene_size((1920, 1080), 2.0), (3840, 2160));
    assert_eq!(scene_size((1920, 1080), 0.75), (1440, 810));
    assert_eq!(scene_size((1, 1), 0.5), (1, 1));
    assert_eq!(scene_size((u32::MAX, u32::MAX), 2.0), (u32::MAX, u32::MAX));
    assert_eq!(scene_size((100, 100), f32::NAN), (100, 100));
    // A 67 % request snaps to 65 %: ceil(96 · 65 / 100) = 63.
    assert_eq!(scene_size((96, 96), 0.67), (63, 63));
}

/// Requirement "render scale plumbing": a zero output side does not panic.
/// Assumption (stated by the brief): every scene side is at least 1, so a
/// zero side gives 1.
#[test]
fn req_scene_size_zero_side_is_at_least_one() {
    for scale in [0.5f32, 1.0, 1.5, 2.0] {
        assert_eq!(scene_size((0, 0), scale), (1, 1), "{scale}");
        let (w, h) = scene_size((0, 10), scale);
        assert_eq!(w, 1);
        assert_eq!(h, reference_side(10, render_scale_percent(scale)));
    }
}

/// Requirement "render scale plumbing": scene size is monotone
/// non-decreasing in the scale for a fixed output.
#[test]
fn req_scene_size_monotone_in_scale() {
    for out in [(1u32, 1u32), (7, 3), (33, 17), (1280, 720), (u32::MAX, 5)] {
        let mut prev = (0u32, 0u32);
        for p in (50u32..=200).step_by(5) {
            let s = scene_size(out, p as f32 / 100.0);
            assert!(
                s.0 >= prev.0 && s.1 >= prev.1,
                "{out:?} {p}: {s:?} < {prev:?}"
            );
            prev = s;
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// Requirement "render scale plumbing": 100 % is the output, 50 % is
    /// `div_ceil(2)`, 200 % is twice the side capped at `u32::MAX`.
    #[test]
    fn req_scene_size_fixed_scales(w in 1u32..=u32::MAX, h in 1u32..=u32::MAX) {
        prop_assert_eq!(scene_size((w, h), 1.0), (w, h));
        prop_assert_eq!(scene_size((w, h), 0.5), (w.div_ceil(2), h.div_ceil(2)));
        let twice = |v: u32| (u64::from(v) * 2).min(u64::from(u32::MAX)) as u32;
        prop_assert_eq!(scene_size((w, h), 2.0), (twice(w), twice(h)));
    }

    /// Requirement "render scale plumbing": any scale and output equals the
    /// independent u64 reference of the snapped percent.
    #[test]
    fn req_scene_size_matches_reference(
        w in 0u32..=u32::MAX,
        h in 0u32..=u32::MAX,
        bits in any::<u32>(),
    ) {
        let scale = f32::from_bits(bits);
        let p = render_scale_percent(scale);
        let (sw, sh) = scene_size((w, h), scale);
        prop_assert!(sw >= 1 && sh >= 1);
        prop_assert_eq!((sw, sh), (reference_side(w, p), reference_side(h, p)));
    }

    /// Requirement "render scale plumbing": the same for small sizes and
    /// in-range scales (dense coverage of the interesting region).
    #[test]
    fn req_scene_size_small_matches_reference(
        w in 1u32..4096,
        h in 1u32..4096,
        scale in 0.3f32..2.5,
    ) {
        let p = render_scale_percent(scale);
        prop_assert_eq!(
            scene_size((w, h), scale),
            (reference_side(w, p), reference_side(h, p))
        );
    }
}

// ---------------------------------------------------------------------------
// Group 4: Upscaler and UpscaleConfig defaults and clamping.
// ---------------------------------------------------------------------------

/// Requirement "upscaler choice and sharpening strength": the defaults.
#[test]
fn req_upscaler_defaults() {
    assert_eq!(Upscaler::default(), Upscaler::EdgeAdaptive);
    assert_eq!(Upscaler::ALL.len(), 2);
    for u in [Upscaler::Bilinear, Upscaler::EdgeAdaptive] {
        assert_eq!(
            Upscaler::ALL.iter().filter(|&&a| a == u).count(),
            1,
            "{u:?}"
        );
    }
    let d = UpscaleConfig::default();
    assert_eq!(
        d,
        UpscaleConfig {
            upscaler: Upscaler::EdgeAdaptive,
            sharpness: 0.25,
        }
    );
    assert_eq!(d.clamped(), d);
}

/// Requirement "sharpening strength parameter": clamp reference points.
#[test]
fn req_upscale_config_clamped_reference_points() {
    let c = |s: f32| {
        UpscaleConfig {
            upscaler: Upscaler::Bilinear,
            sharpness: s,
        }
        .clamped()
    };
    assert_eq!(c(f32::NAN).sharpness, 0.0);
    assert_eq!(c(-0.5).sharpness, 0.0);
    assert_eq!(c(f32::NEG_INFINITY).sharpness, 0.0);
    assert_eq!(c(1.5).sharpness, 1.0);
    assert_eq!(c(f32::INFINITY).sharpness, 1.0);
    assert_eq!(c(0.0).sharpness, 0.0);
    assert_eq!(c(1.0).sharpness, 1.0);
    assert_eq!(c(0.4).sharpness, 0.4);
    assert_eq!(c(0.4).upscaler, Upscaler::Bilinear);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// Requirement "sharpening strength parameter": `clamped` maps NaN to 0,
    /// clamps to 0..=1, keeps in-range values and the upscaler.
    #[test]
    fn req_upscale_config_clamped_any(bits in any::<u32>(), idx in 0usize..2) {
        let upscaler = Upscaler::ALL[idx];
        let sharpness = f32::from_bits(bits);
        let got = UpscaleConfig { upscaler, sharpness }.clamped();
        prop_assert_eq!(got.upscaler, upscaler);
        prop_assert!((0.0..=1.0).contains(&got.sharpness));
        if sharpness.is_nan() {
            prop_assert_eq!(got.sharpness, 0.0);
        } else if (0.0..=1.0).contains(&sharpness) {
            prop_assert_eq!(got.sharpness, sharpness);
        } else if sharpness < 0.0 {
            prop_assert_eq!(got.sharpness, 0.0);
        } else {
            prop_assert_eq!(got.sharpness, 1.0);
        }
        prop_assert_eq!(got.clamped(), got);
    }
}

// ---------------------------------------------------------------------------
// GPU tests (groups 5-14).
// ---------------------------------------------------------------------------

#[cfg(all(feature = "gpu-tests", not(target_arch = "wasm32")))]
mod gpu {
    use crate::gpu::{GpuContext, shared_context_for_tests};
    use crate::pbr::{HdrImage, PbrCamera};
    use crate::post::{
        HdrInput, LdrImage, PostChain, PostConfig, PostFrame, UpscaleConfig, Upscaler,
    };

    const FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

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

    /// Standard sRGB OETF, rounded to 8 bits (f64 reference).
    fn srgb8(v: f32) -> u8 {
        let v = f64::from(v).clamp(0.0, 1.0);
        let e = if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (e * 255.0).round() as u8
    }

    fn cfg(upscaler: Upscaler, sharpness: f32) -> UpscaleConfig {
        UpscaleConfig {
            upscaler,
            sharpness,
        }
    }

    fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 3]) -> HdrImage {
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = f(x, y);
                pixels.push([r, g, b, 1.0]);
            }
        }
        HdrImage {
            width: w,
            height: h,
            pixels,
        }
    }

    fn flat(w: u32, h: u32, v: f32) -> HdrImage {
        image(w, h, |_, _| [v; 3])
    }

    /// A deterministic gradient plus hard edges, a different pattern per
    /// channel, all values in 0..=1.
    fn textured(w: u32, h: u32) -> HdrImage {
        image(w, h, |x, y| {
            let fx = (x as f32 + 0.5) / w as f32;
            let fy = (y as f32 + 0.5) / h as f32;
            let rect = (w / 4..w / 2).contains(&x) && (h / 3..2 * h / 3).contains(&y);
            let stripe = (x + 2 * y) % 11 < 3;
            let r = if rect { 0.9 } else { 0.05 + 0.6 * fx };
            let g = if stripe { 0.02 } else { 0.1 + 0.8 * fy };
            let b = if (x / 5 + y / 7) % 2 == 0 { 0.7 } else { 0.15 };
            [r, g, b]
        })
    }

    /// Chain at the scene size with the neutral post config and `up`.
    fn chain(ctx: &GpuContext, scene: &HdrImage, up: UpscaleConfig) -> PostChain {
        chain_fmt(ctx, scene, up, FMT).expect("Rgba8Unorm chain")
    }

    fn chain_fmt(
        ctx: &GpuContext,
        scene: &HdrImage,
        up: UpscaleConfig,
        fmt: wgpu::TextureFormat,
    ) -> Option<PostChain> {
        let mut c = PostChain::new(ctx, scene.width, scene.height, fmt).ok()?;
        c.set_config(PostConfig::neutral());
        c.set_upscale(up);
        Some(c)
    }

    /// Renders `scene` to an output of `out` through
    /// `render_upscaled_to_ldr`; returns the image and `upscale_passes`.
    fn render(
        ctx: &GpuContext,
        scene: &HdrImage,
        out: (u32, u32),
        up: UpscaleConfig,
    ) -> (LdrImage, u32) {
        let mut c = chain(ctx, scene, up);
        run(ctx, &mut c, scene, out)
    }

    fn run(
        ctx: &GpuContext,
        c: &mut PostChain,
        scene: &HdrImage,
        out: (u32, u32),
    ) -> (LdrImage, u32) {
        let input = HdrInput::from_image(ctx, scene).unwrap();
        let cam = camera();
        let frame = PostFrame {
            camera: &cam,
            balls: &[],
        };
        let img = c
            .render_upscaled_to_ldr(ctx, &input.view, &frame, out)
            .unwrap();
        assert_eq!((img.width, img.height), out);
        assert_eq!(img.pixels.len(), (out.0 * out.1) as usize);
        (img, c.stats().upscale_passes)
    }

    /// Native (no upscale) render of `scene` through `render_to_ldr`.
    fn native(ctx: &GpuContext, scene: &HdrImage) -> LdrImage {
        let mut c = chain(ctx, scene, UpscaleConfig::default());
        let input = HdrInput::from_image(ctx, scene).unwrap();
        let cam = camera();
        let frame = PostFrame {
            camera: &cam,
            balls: &[],
        };
        c.render_to_ldr(ctx, &input.view, &frame).unwrap()
    }

    fn luma(p: [u8; 4]) -> f64 {
        (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
    }

    /// Per-channel max minus min over the pixels in `x0..x1, y0..y1`.
    fn spread(img: &LdrImage, x0: u32, y0: u32, x1: u32, y1: u32) -> [u8; 4] {
        let mut lo = [255u8; 4];
        let mut hi = [0u8; 4];
        for y in y0..y1 {
            for x in x0..x1 {
                let p = img.at(x, y);
                for k in 0..4 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        [0, 1, 2, 3].map(|k| hi[k].saturating_sub(lo[k]))
    }

    fn max_abs_diff(a: &LdrImage, b: &LdrImage) -> u8 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        a.pixels
            .iter()
            .zip(&b.pixels)
            .flat_map(|(p, q)| (0..4).map(move |k| p[k].abs_diff(q[k])))
            .max()
            .unwrap_or(0)
    }

    /// Writes `img` as PNG into `$KP233_DUMP_DIR` (only when it is set).
    fn dump(name: &str, img: &LdrImage) {
        let Some(dir) = std::env::var_os("KP233_DUMP_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        image::save_buffer(
            &path,
            &img.to_rgba8(),
            img.width,
            img.height,
            image::ColorType::Rgba8,
        )
        .unwrap();
        println!("[kp233] wrote {}", path.display());
    }

    // -- Slanted edge ------------------------------------------------------

    const EDGE_SCENE: u32 = 64;
    const EDGE_OUT: u32 = 96;
    const BORDER: u32 = 8;

    /// Unit normal of the edge for a normal angle in degrees (0 = a
    /// vertical edge, dark on the left).
    fn normal(deg: f64) -> (f64, f64) {
        let r = deg.to_radians();
        (r.cos(), r.sin())
    }

    /// A step edge (linear 0 to 1) through the scene centre with normal
    /// `deg`, anti-aliased by 8×8 supersampling of the analytic edge.
    fn slanted_edge(deg: f64) -> HdrImage {
        let (nx, ny) = normal(deg);
        let c = f64::from(EDGE_SCENE) / 2.0;
        image(EDGE_SCENE, EDGE_SCENE, |x, y| {
            let mut hits = 0u32;
            for j in 0..8 {
                for i in 0..8 {
                    let px = f64::from(x) + (f64::from(i) + 0.5) / 8.0;
                    let py = f64::from(y) + (f64::from(j) + 0.5) / 8.0;
                    if nx * (px - c) + ny * (py - c) > 0.0 {
                        hits += 1;
                    }
                }
            }
            [hits as f32 / 64.0; 3]
        })
    }

    /// Signed distance, in output pixels, of output pixel `(x, y)`'s centre
    /// to the edge line of `slanted_edge(deg)` upscaled to `EDGE_OUT`.
    fn out_distance(deg: f64, x: u32, y: u32) -> f64 {
        let (nx, ny) = normal(deg);
        let s = f64::from(EDGE_OUT) / f64::from(EDGE_SCENE);
        let c = f64::from(EDGE_SCENE) / 2.0 * s;
        nx * (f64::from(x) + 0.5 - c) + ny * (f64::from(y) + 0.5 - c)
    }

    struct Esf {
        width: f64,
        overshoot: f64,
        lo: f64,
        hi: f64,
    }

    /// Edge-spread function at 4× oversampling, normalised between the
    /// plateau levels (mean luma beyond 5 output pixels on either side);
    /// 10-90 % width in output pixels and the overshoot of the binned ESF
    /// beyond the plateaus as a fraction of the step. Pixels within
    /// `BORDER` of the image border are ignored.
    fn esf(img: &LdrImage, deg: f64) -> Esf {
        const RANGE: f64 = 5.0;
        const PLATEAU: f64 = 5.0;
        const BINS: usize = (2.0 * RANGE * 4.0) as usize;
        let mut sum = [0f64; BINS];
        let mut n = [0u32; BINS];
        let (mut lo_s, mut lo_n, mut hi_s, mut hi_n) = (0f64, 0u32, 0f64, 0u32);
        for y in BORDER..img.height - BORDER {
            for x in BORDER..img.width - BORDER {
                let d = out_distance(deg, x, y);
                let v = luma(img.at(x, y));
                if d < -PLATEAU {
                    lo_s += v;
                    lo_n += 1;
                } else if d > PLATEAU {
                    hi_s += v;
                    hi_n += 1;
                }
                if d.abs() < RANGE {
                    let b = (((d + RANGE) * 4.0).floor() as usize).min(BINS - 1);
                    sum[b] += v;
                    n[b] += 1;
                }
            }
        }
        let lo = lo_s / f64::from(lo_n);
        let hi = hi_s / f64::from(hi_n);
        assert!(hi - lo > 200.0, "edge contrast too low: {lo} .. {hi}");
        let e: Vec<f64> = (0..BINS)
            .map(|b| {
                assert!(n[b] > 0, "empty ESF bin {b}");
                (sum[b] / f64::from(n[b]) - lo) / (hi - lo)
            })
            .collect();
        let pos = |b: usize| (b as f64 + 0.5) / 4.0 - RANGE;
        // The 50 % crossing, then outwards to the 10 % and 90 % crossings.
        let mid = (1..BINS)
            .find(|&b| e[b - 1] < 0.5 && e[b] >= 0.5)
            .expect("no 50 % crossing");
        let mut b = mid - 1;
        while b > 0 && e[b] > 0.1 {
            b -= 1;
        }
        let x10 = pos(b) + (0.1 - e[b]) / (e[b + 1] - e[b]) * 0.25;
        let mut b = mid;
        while b + 1 < BINS && e[b] < 0.9 {
            b += 1;
        }
        let x90 = pos(b - 1) + (0.9 - e[b - 1]) / (e[b] - e[b - 1]) * 0.25;
        let overshoot = e
            .iter()
            .map(|&v| (v - 1.0).max(-v).max(0.0))
            .fold(0.0, f64::max);
        Esf {
            width: x90 - x10,
            overshoot,
            lo,
            hi,
        }
    }

    /// AC1 "a slanted-edge target upscaled from 67 % has edge-spread
    /// narrower than bilinear by a stated margin": scene 64×64, output
    /// 96×96, default sharpness 0.25. Margin: EdgeAdaptive 10-90 % width
    /// ≤ 0.85 × Bilinear width; Bilinear width in 1.2..=2.5 output pixels;
    /// EdgeAdaptive overshoot ≤ 12 % of the step. Edges at +5°, -5° and a
    /// near-horizontal variant (95°).
    #[test]
    fn ac1_slanted_edge_spread_narrower_than_bilinear() {
        let Some(ctx) = shared_context_for_tests("kp233 ac1 edge spread") else {
            return;
        };
        for deg in [5.0f64, -5.0, 95.0] {
            let scene = slanted_edge(deg);
            let out = (EDGE_OUT, EDGE_OUT);
            let (bil, _) = render(ctx, &scene, out, cfg(Upscaler::Bilinear, 0.25));
            let (ea, _) = render(ctx, &scene, out, UpscaleConfig::default());
            if deg == 5.0 {
                dump("bilinear_67.png", &bil);
                dump("edge_adaptive_67.png", &ea);
            }
            let b = esf(&bil, deg);
            let a = esf(&ea, deg);
            let ratio = a.width / b.width;
            println!(
                "[kp233 ac1] edge {deg:+}°: bilinear 10-90 width {:.3} px (plateaus {:.1}/{:.1}, \
                 overshoot {:.3}); edge-adaptive width {:.3} px (plateaus {:.1}/{:.1}, \
                 overshoot {:.3}); ratio {ratio:.3}",
                b.width, b.lo, b.hi, b.overshoot, a.width, a.lo, a.hi, a.overshoot
            );
            assert!(
                (1.2..=2.5).contains(&b.width),
                "{deg}°: bilinear width {} out of the sane range",
                b.width
            );
            assert!(
                a.width <= 0.85 * b.width,
                "{deg}°: edge-adaptive width {} > 0.85 × bilinear {}",
                a.width,
                b.width
            );
            assert!(
                a.overshoot <= 0.12,
                "{deg}°: edge-adaptive overshoot {} > 12 %",
                a.overshoot
            );
        }
    }

    // -- Group 6: sharpness 0 is no sharpening --------------------------------

    /// Mean over edge pixels (|d| ≤ 1 output px, away from the border) of
    /// the 3×3 max-minus-min luma.
    fn edge_contrast(img: &LdrImage, deg: f64) -> f64 {
        let (mut s, mut n) = (0f64, 0u32);
        for y in BORDER..img.height - BORDER {
            for x in BORDER..img.width - BORDER {
                if out_distance(deg, x, y).abs() > 1.0 {
                    continue;
                }
                let (mut lo, mut hi) = (f64::MAX, f64::MIN);
                for dy in 0..3 {
                    for dx in 0..3 {
                        let v = luma(img.at(x + dx - 1, y + dy - 1));
                        lo = lo.min(v);
                        hi = hi.max(v);
                    }
                }
                s += hi - lo;
                n += 1;
            }
        }
        s / f64::from(n)
    }

    /// AC1 "sharpening at 0 equals no sharpening": pass counts per
    /// sharpness, flat stays flat at every sharpness, local contrast is
    /// monotone in sharpness with 0 strictly below 1, and NaN acts as 0.
    #[test]
    fn ac1_sharpness_zero_is_no_sharpening() {
        let Some(ctx) = shared_context_for_tests("kp233 ac1 sharpness 0") else {
            return;
        };
        let out = (EDGE_OUT, EDGE_OUT);
        let edge = slanted_edge(5.0);
        let (_, p) = render(ctx, &edge, out, cfg(Upscaler::EdgeAdaptive, 0.0));
        assert_eq!(p, 1, "EdgeAdaptive at sharpness 0");
        for s in [0.25, 1.0] {
            let (_, p) = render(ctx, &edge, out, cfg(Upscaler::EdgeAdaptive, s));
            assert_eq!(p, 2, "EdgeAdaptive at sharpness {s}");
        }
        for s in [0.0, 1.0] {
            let (_, p) = render(ctx, &edge, out, cfg(Upscaler::Bilinear, s));
            assert_eq!(p, 0, "Bilinear at sharpness {s}");
        }

        let grey = flat(EDGE_SCENE, EDGE_SCENE, 0.3);
        for s in [0.0, 0.25, 0.5, 1.0] {
            let (img, _) = render(ctx, &grey, out, cfg(Upscaler::EdgeAdaptive, s));
            let sp = spread(&img, 0, 0, img.width, img.height);
            assert!(sp.iter().all(|&d| d <= 1), "flat at sharpness {s}: {sp:?}");
        }

        let mut contrast = Vec::new();
        for s in [0.0f32, 0.25, 0.5, 1.0] {
            let (img, _) = render(ctx, &edge, out, cfg(Upscaler::EdgeAdaptive, s));
            let c = edge_contrast(&img, 5.0);
            println!("[kp233 ac1] local contrast at sharpness {s}: {c:.3}");
            contrast.push(c);
        }
        for w in contrast.windows(2) {
            assert!(w[0] <= w[1], "contrast not monotone: {contrast:?}");
        }
        assert!(
            contrast[0] < contrast[3],
            "sharpening does nothing: {contrast:?}"
        );

        let (zero, _) = render(ctx, &edge, out, cfg(Upscaler::EdgeAdaptive, 0.0));
        let mut c = chain(ctx, &edge, cfg(Upscaler::EdgeAdaptive, f32::NAN));
        assert_eq!(c.upscale().sharpness, 0.0);
        let (nan, p) = run(ctx, &mut c, &edge, out);
        assert_eq!(nan, zero, "NaN sharpness differs from 0");
        assert_eq!(p, 1);
    }

    // -- Group 7: 100 % is a pass-through -----------------------------------

    /// AC1 "100 % scale is a pass-through": scene size equal to output size
    /// is byte-identical to `render_to_ldr` with no upscale pass, for every
    /// upscaler and sharpness.
    #[test]
    fn ac1_full_scale_is_pass_through() {
        let Some(ctx) = shared_context_for_tests("kp233 ac1 pass-through") else {
            return;
        };
        for (w, h) in [(64u32, 48u32), (33, 17)] {
            let scene = textured(w, h);
            let base = native(ctx, &scene);
            for up in [
                cfg(Upscaler::Bilinear, 0.25),
                cfg(Upscaler::EdgeAdaptive, 0.0),
                cfg(Upscaler::EdgeAdaptive, 0.25),
                cfg(Upscaler::EdgeAdaptive, 1.0),
            ] {
                let mut c = chain(ctx, &scene, up);
                assert_eq!(c.size(), (w, h));
                let (img, p) = run(ctx, &mut c, &scene, (w, h));
                assert_eq!(img, base, "{up:?} at 100 % is not a pass-through");
                assert_eq!(p, 0, "{up:?} at 100 %");
            }
        }
    }

    // -- Group 8: Bilinear never sharpens ------------------------------------

    /// Requirement "Bilinear is the existing scaled composite and never
    /// sharpens": identical output for sharpness 0 and 1, no upscale pass at
    /// 67 %, 50 % and 200 %, flat stays flat at 50 % and no overshoot.
    #[test]
    fn req_bilinear_never_sharpens() {
        let Some(ctx) = shared_context_for_tests("kp233 bilinear") else {
            return;
        };
        for (scene_side, out_side) in [(64u32, 96u32), (32, 64), (128, 64)] {
            let scene = textured(scene_side, scene_side);
            let out = (out_side, out_side);
            let (a, pa) = render(ctx, &scene, out, cfg(Upscaler::Bilinear, 0.0));
            let (b, pb) = render(ctx, &scene, out, cfg(Upscaler::Bilinear, 1.0));
            assert_eq!(
                a, b,
                "Bilinear {scene_side} -> {out_side} depends on sharpness"
            );
            assert_eq!((pa, pb), (0, 0), "Bilinear {scene_side} -> {out_side}");
        }
        let (img, _) = render(
            ctx,
            &flat(32, 32, 0.4),
            (64, 64),
            cfg(Upscaler::Bilinear, 1.0),
        );
        let sp = spread(&img, 0, 0, 64, 64);
        assert!(sp.iter().all(|&d| d <= 1), "flat at 50 %: {sp:?}");

        let scene = textured(32, 32);
        let reference = native(ctx, &scene);
        let (img, _) = render(ctx, &scene, (64, 64), cfg(Upscaler::Bilinear, 1.0));
        for k in 0..3 {
            let lo = reference.pixels.iter().map(|p| p[k]).min().unwrap();
            let hi = reference.pixels.iter().map(|p| p[k]).max().unwrap();
            for (i, p) in img.pixels.iter().enumerate() {
                assert!(
                    (lo..=hi).contains(&p[k]),
                    "overshoot at pixel {i} channel {k}: {} outside {lo}..={hi}",
                    p[k]
                );
            }
        }
    }

    // -- Group 9: supersampling ----------------------------------------------

    /// Requirement "supersampling above 100 %": a one-pixel checker at
    /// 200 % averages to display ≈127.5 for both upscalers; flat stays flat
    /// at 150 %; constants are preserved at 200 %, 150 % and 125 %; at
    /// 200 % the output is the 2×2 box mean of the display values.
    #[test]
    fn req_supersampling_averages_covering_pixels() {
        let Some(ctx) = shared_context_for_tests("kp233 supersampling") else {
            return;
        };
        let checker = image(128, 128, |x, y| [((x + y) % 2) as f32; 3]);
        for u in [Upscaler::EdgeAdaptive, Upscaler::Bilinear] {
            let (img, _) = render(ctx, &checker, (64, 64), cfg(u, 0.25));
            let sp = spread(&img, 2, 2, 62, 62);
            for y in 2..62 {
                for x in 2..62 {
                    for k in 0..3 {
                        let v = img.at(x, y)[k];
                        assert!(v.abs_diff(128) <= 2, "{u:?} checker ({x},{y}) {v}");
                    }
                }
            }
            assert!(
                sp[..3].iter().all(|&d| d <= 2),
                "{u:?} checker variation {sp:?}"
            );

            let (img, _) = render(ctx, &flat(96, 96, 0.3), (64, 64), cfg(u, 0.25));
            let sp = spread(&img, 0, 0, 64, 64);
            assert!(sp.iter().all(|&d| d <= 1), "{u:?} flat at 150 %: {sp:?}");

            for v in [0.0f32, 0.05, 0.18, 0.5, 0.9, 1.0] {
                for side in [128u32, 96, 80] {
                    let (img, _) = render(ctx, &flat(side, side, v), (64, 64), cfg(u, 0.25));
                    let want = srgb8(v);
                    for p in &img.pixels {
                        for k in 0..3 {
                            assert!(
                                p[k].abs_diff(want) <= 1,
                                "{u:?} constant {v} from {side}: {p:?} vs {want}"
                            );
                        }
                    }
                }
            }

            // The area filter alone (sharpness 0: the contrast-adaptive
            // sharpen pass is a separate pass and may legitimately move
            // edge pixels of a textured image).
            let scene = textured(128, 128);
            let full = native(ctx, &scene);
            let (img, _) = render(ctx, &scene, (64, 64), cfg(u, 0.0));
            let (mut worst, mut at, mut over) = (0f64, (0, 0, 0), 0u32);
            for y in 1..63 {
                for x in 1..63 {
                    for k in 0..3 {
                        let s: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)]
                            .iter()
                            .map(|&(dx, dy)| u32::from(full.at(2 * x + dx, 2 * y + dy)[k]))
                            .sum();
                        let mean = f64::from(s) / 4.0;
                        let err = (f64::from(img.at(x, y)[k]) - mean).abs();
                        if err > 1.0 {
                            over += 1;
                        }
                        if err > worst {
                            (worst, at) = (err, (x, y, k));
                        }
                    }
                }
            }
            println!("[kp233] {u:?} 200 % box-mean error: worst {worst} at {at:?}, {over} > 1 LSB");
            assert!(
                worst <= 1.0,
                "{u:?} 200 % box mean: worst error {worst} at {at:?}; {over} samples > 1 LSB"
            );
        }
    }

    // -- Group 10: flat colour below 100 % -----------------------------------

    /// Requirement "upscaler" (no border artefacts): a flat linear value at
    /// 67 % and 50 % stays within 1 LSB of its sRGB encoding everywhere,
    /// including the border, for both upscalers at sharpness 0.25.
    #[test]
    fn req_flat_colour_preserved_below_full_scale() {
        let Some(ctx) = shared_context_for_tests("kp233 flat colour") else {
            return;
        };
        for v in [0.0f32, 0.05, 0.18, 0.5, 1.0] {
            let want = srgb8(v);
            for (scene, out) in [(64u32, 96u32), (32, 64)] {
                for u in [Upscaler::Bilinear, Upscaler::EdgeAdaptive] {
                    let (img, _) = render(ctx, &flat(scene, scene, v), (out, out), cfg(u, 0.25));
                    for (i, p) in img.pixels.iter().enumerate() {
                        for k in 0..3 {
                            assert!(
                                p[k].abs_diff(want) <= 1,
                                "{u:?} {v} {scene}->{out} px {i}: {p:?} vs {want}"
                            );
                        }
                    }
                }
            }
        }
    }

    // -- Group 11: four output formats agree ---------------------------------

    /// Requirement "runs on every backend" (format coverage): the RGBA
    /// readback of `Rgba8Unorm`, `Rgba8UnormSrgb`, `Bgra8Unorm` and
    /// `Bgra8UnormSrgb` chains agrees within 1 LSB at 67 %.
    #[test]
    fn req_four_output_formats_agree() {
        let Some(ctx) = shared_context_for_tests("kp233 formats") else {
            return;
        };
        let scene = textured(64, 64);
        for up in [UpscaleConfig::default(), cfg(Upscaler::Bilinear, 0.25)] {
            let (base, _) = render(ctx, &scene, (96, 96), up);
            for fmt in [
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            ] {
                let Some(mut c) = chain_fmt(ctx, &scene, up, fmt) else {
                    println!("[kp233] {fmt:?} rejected by the adapter; skipped");
                    continue;
                };
                let (img, _) = run(ctx, &mut c, &scene, (96, 96));
                let d = max_abs_diff(&img, &base);
                assert!(d <= 1, "{up:?} {fmt:?}: max diff {d}");
            }
        }
    }

    // -- Group 12: output size and aliasing ----------------------------------

    /// Position of the display-127.5 crossing along a line of values
    /// (linear interpolation between pixel indices); `None` when there is
    /// none.
    fn crossing(values: &[u8]) -> Option<f64> {
        (1..values.len()).find_map(|i| {
            let (a, b) = (f64::from(values[i - 1]), f64::from(values[i]));
            ((a < 127.5) != (b < 127.5)).then(|| (i - 1) as f64 + (127.5 - a) / (b - a))
        })
    }

    /// Requirement "render-scale plumbing" (output size): the result has
    /// exactly the requested size for integer and non-integer ratios, up
    /// and down; a 64×32 → 96×48 upscale keeps vertical edges vertical and
    /// horizontal edges horizontal.
    #[test]
    fn req_output_size_and_edge_alignment() {
        let Some(ctx) = shared_context_for_tests("kp233 sizes") else {
            return;
        };
        let cases = [
            ((64u32, 64u32), (96u32, 96u32)),
            ((63, 63), (96, 96)),
            ((48, 40), (100, 60)),
            ((100, 60), (100, 60)),
            ((150, 90), (100, 60)),
            ((100, 100), (64, 64)),
            ((32, 32), (64, 64)),
            ((50, 30), (33, 17)),
            ((20, 10), (33, 17)),
            ((17, 9), (33, 17)),
        ];
        for (scene, out) in cases {
            let img_in = textured(scene.0, scene.1);
            for up in [
                cfg(Upscaler::Bilinear, 0.25),
                cfg(Upscaler::EdgeAdaptive, 0.0),
                UpscaleConfig::default(),
            ] {
                let (img, _) = render(ctx, &img_in, out, up);
                assert_eq!((img.width, img.height), out, "{scene:?} -> {out:?}");
            }
        }

        let vertical = image(64, 32, |x, _| [if x >= 32 { 1.0 } else { 0.0 }; 3]);
        let horizontal = image(64, 32, |_, y| [if y >= 16 { 1.0 } else { 0.0 }; 3]);
        for up in [cfg(Upscaler::Bilinear, 0.25), UpscaleConfig::default()] {
            let (img, _) = render(ctx, &vertical, (96, 48), up);
            let cols: Vec<f64> = (0..48)
                .map(|y| {
                    let row: Vec<u8> = (0..96).map(|x| img.at(x, y)[0]).collect();
                    crossing(&row).expect("no crossing in row")
                })
                .collect();
            let (lo, hi) = cols
                .iter()
                .fold((f64::MAX, f64::MIN), |(l, h), &c| (l.min(c), h.max(c)));
            assert!(hi - lo <= 0.5, "{up:?} vertical edge tilts: {lo}..{hi}");

            let (img, _) = render(ctx, &horizontal, (96, 48), up);
            let rows: Vec<f64> = (0..96)
                .map(|x| {
                    let col: Vec<u8> = (0..48).map(|y| img.at(x, y)[0]).collect();
                    crossing(&col).expect("no crossing in column")
                })
                .collect();
            let (lo, hi) = rows
                .iter()
                .fold((f64::MAX, f64::MIN), |(l, h), &c| (l.min(c), h.max(c)));
            assert!(hi - lo <= 0.5, "{up:?} horizontal edge tilts: {lo}..{hi}");
        }
    }

    // -- Group 13: determinism ------------------------------------------------

    /// Requirement "determinism" (R3): the same call twice, and two chains
    /// configured the same, give byte-identical output.
    #[test]
    fn req_upscale_is_deterministic() {
        let Some(ctx) = shared_context_for_tests("kp233 determinism") else {
            return;
        };
        let scene = textured(64, 64);
        for up in [
            UpscaleConfig::default(),
            cfg(Upscaler::EdgeAdaptive, 1.0),
            cfg(Upscaler::Bilinear, 0.25),
        ] {
            for out in [(96u32, 96u32), (32, 32)] {
                let mut c = chain(ctx, &scene, up);
                let (a, _) = run(ctx, &mut c, &scene, out);
                let (b, _) = run(ctx, &mut c, &scene, out);
                let (other, _) = render(ctx, &scene, out, up);
                assert_eq!(a, b, "{up:?} {out:?}: repeat call differs");
                assert_eq!(a, other, "{up:?} {out:?}: second chain differs");
            }
        }
    }

    // -- Group 14: existing behaviour guard -----------------------------------

    /// Requirement "defaults reproduce today's behaviour" and "sharpening
    /// strength parameter": a fresh chain has the default upscale config and
    /// `set_upscale` stores the clamped value.
    #[test]
    fn req_post_chain_upscale_defaults_and_clamp() {
        let Some(ctx) = shared_context_for_tests("kp233 chain defaults") else {
            return;
        };
        let mut c = PostChain::new(ctx, 16, 16, FMT).unwrap();
        assert_eq!(*c.upscale(), UpscaleConfig::default());
        for (s, want) in [
            (f32::NAN, 0.0f32),
            (-1.0, 0.0),
            (3.0, 1.0),
            (f32::INFINITY, 1.0),
            (0.6, 0.6),
        ] {
            for u in [Upscaler::Bilinear, Upscaler::EdgeAdaptive] {
                c.set_upscale(cfg(u, s));
                assert_eq!(*c.upscale(), cfg(u, want), "{s}");
            }
        }
    }
}
