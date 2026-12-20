//! Output dithering of the post chain on a real adapter: triangular noise
//! of ±1 code before the 8-bit rounding keeps every mean level exactly
//! (a flat field at a fractional code and a dim ramp come out right on
//! average instead of in steps), is the same in every frame, leaves codes
//! 0 and 255 exact, and is off by default. SKIP without an adapter unless
//! PIN_REQUIRE_GPU=1.
#![cfg(feature = "gpu-tests")]

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::{HdrImage, PbrCamera};
use pin_render::post::{HdrInput, LdrImage, PostChain, PostConfig, PostFrame};
use std::sync::OnceLock;

fn ctx() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("post_dither_gpu"))
        .as_ref()
}

const W: u32 = 256;
const H: u32 = 256;

/// Linear radiance whose sRGB encoding is `code` / 255.
fn linear_of_code(code: f64) -> f32 {
    let c = code / 255.0;
    (if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }) as f32
}

fn render(ctx: &GpuContext, dither: bool, f: impl Fn(u32, u32) -> f64) -> LdrImage {
    render_with(ctx, dither, PostConfig::neutral(), f)
}

fn render_with(
    ctx: &GpuContext,
    dither: bool,
    config: PostConfig,
    f: impl Fn(u32, u32) -> f64,
) -> LdrImage {
    let mut pixels = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            let v = linear_of_code(f(x, y));
            pixels.push([v, v, v, 1.0]);
        }
    }
    render_image(
        ctx,
        dither,
        config,
        &HdrImage {
            width: W,
            height: H,
            pixels,
        },
    )
}

fn render_image(ctx: &GpuContext, dither: bool, config: PostConfig, img: &HdrImage) -> LdrImage {
    let input = HdrInput::from_image(ctx, img).unwrap();
    let mut chain = PostChain::new(ctx, W, H, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    chain.set_config(config);
    assert!(!chain.dither(), "off by default");
    chain.set_dither(dither);
    let cam = PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.1,
        20.0,
    );
    chain
        .render_to_ldr(
            ctx,
            &input.view,
            &PostFrame {
                camera: &cam,
                balls: &[],
            },
        )
        .unwrap()
}

/// A flat field at code 20.3: undithered every pixel rounds to 20;
/// dithered the mean of each channel is 20.3 within 0.03 code, every pixel
/// lies within one code of it (19..=21), and a second frame is identical.
#[test]
fn dither_keeps_the_mean_of_a_fractional_level() {
    let Some(ctx) = ctx() else { return };
    let plain = render(ctx, false, |_, _| 20.3);
    for y in 0..H {
        for x in 0..W {
            assert_eq!(&plain.at(x, y)[..3], &[20, 20, 20], "({x}, {y})");
        }
    }
    let a = render(ctx, true, |_, _| 20.3);
    let b = render(ctx, true, |_, _| 20.3);
    assert_eq!(a.pixels, b.pixels, "the noise is the same in every frame");
    for k in 0..3 {
        let mut sum = 0.0f64;
        for y in 0..H {
            for x in 0..W {
                let v = a.at(x, y)[k];
                assert!((19..=21).contains(&v), "({x}, {y}) channel {k}: {v}");
                sum += f64::from(v);
            }
        }
        let mean = sum / f64::from(W * H);
        println!("channel {k}: mean {mean:.4} (exact 20.3)");
        assert!((mean - 20.3).abs() < 0.03, "channel {k} mean {mean}");
    }
}

/// A dim ramp from code 20 to 24 across the image: undithered, the column
/// means step (errors up to half a code); dithered, every column's mean
/// follows the ramp within 0.15 code.
#[test]
fn dither_removes_the_steps_of_a_dim_ramp() {
    let Some(ctx) = ctx() else { return };
    let ramp = |x: u32, _| 20.0 + 4.0 * (f64::from(x) + 0.5) / f64::from(W);
    let column_error = |img: &LdrImage| {
        (0..W)
            .map(|x| {
                let mean = (0..H).map(|y| f64::from(img.at(x, y)[1])).sum::<f64>() / f64::from(H);
                (mean - ramp(x, 0)).abs()
            })
            .fold(0.0f64, f64::max)
    };
    let plain = column_error(&render(ctx, false, ramp));
    let dithered = column_error(&render(ctx, true, ramp));
    println!("largest column error: plain {plain:.3}, dithered {dithered:.3} code");
    assert!(plain > 0.45, "the plain ramp steps: {plain}");
    assert!(dithered < 0.15, "the dithered ramp: {dithered}");
}

/// The dither is kept through post-process anti-aliasing, which reads the
/// composite's 8-bit display image: a dithered flat field and a dithered
/// dim ramp (no edge anywhere) come out of the AA pass byte-identical to
/// the dithered image without AA, so the means hold as above.
#[test]
fn dither_survives_post_aa() {
    let Some(ctx) = ctx() else { return };
    let aa = PostConfig {
        aa: pin_render::post::AaMode::PostAa,
        ..PostConfig::neutral()
    };
    let ramp = |x: u32, _| 20.0 + 4.0 * (f64::from(x) + 0.5) / f64::from(W);
    let flat = |_, _| 20.3;
    for (name, f) in [("flat", &flat as &dyn Fn(u32, u32) -> f64), ("ramp", &ramp)] {
        let plain = render(ctx, true, f);
        let filtered = render_with(ctx, true, aa, f);
        assert!(
            plain.pixels == filtered.pixels,
            "{name}: AA changed the dithered image"
        );
        assert!(
            plain.pixels != render(ctx, false, f).pixels,
            "{name}: the dither is on"
        );
    }
}

/// Codes 0 and 255 stay exact with the dither on.
#[test]
fn dither_keeps_black_and_white_exact() {
    let Some(ctx) = ctx() else { return };
    for code in [0.0, 255.0] {
        let img = render(ctx, true, |_, _| code);
        for y in 0..H {
            for x in 0..W {
                let want = code as u8;
                assert_eq!(&img.at(x, y)[..3], &[want, want, want], "({x}, {y})");
            }
        }
    }
}

/// Positive finite IEEE half `h` (bits below 0x7c00) as `f64`.
fn half_value(h: u16) -> f64 {
    let e = i32::from((h >> 10) & 0x1f);
    let m = f64::from(h & 0x3ff);
    if e == 0 {
        m * 2f64.powi(-24)
    } else {
        (1024.0 + m) * 2f64.powi(e - 25)
    }
}

/// The half nearest to `x` among 0.0..=1.0 (bits 0..=0x3c00).
fn nearest_half(x: f64) -> u16 {
    (0u16..=0x3c00)
        .min_by(|&a, &b| {
            (half_value(a) - x)
                .abs()
                .total_cmp(&(half_value(b) - x).abs())
        })
        .unwrap()
}

/// The shader's per-pixel integer hash (PCG output permutation).
fn pixel_hash(v: u32) -> u32 {
    let s = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let w = ((s >> ((s >> 28) + 4)) ^ s).wrapping_mul(277_803_737);
    (w >> 22) ^ w
}

/// Linear 0..1 → sRGB-encoded 0..1, the shader's formula in `f64`.
fn srgb_encode(x: f64) -> f64 {
    let c = x.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Distance in code from a rounding boundary below which the model accepts
/// either neighbouring code: covers the GPU's `pow` and `f32` error (well
/// under 0.001 code), far below the 0.063 code by which a late 8-bit
/// conversion misses the boundary.
const MODEL_TIE: f64 = 0.004;

/// Channel `k` of pixel (`x`, `y`) for the linear input `linear` (exactly
/// representable as a half): the encoded code plus the triangular noise of
/// the shader's hash, plus 0.5, so that its `floor` is the expected code.
fn model_code(x: u32, y: u32, k: usize, linear: f64) -> f64 {
    let a = pixel_hash(x.wrapping_add(pixel_hash(y)));
    let b = pixel_hash(a ^ 0x9e37_79b9);
    let shift = [0u32, 10, 20][k];
    let u = (f64::from((a >> shift) & 1023) + 0.5) / 1024.0;
    let v = (f64::from((b >> shift) & 1023) + 0.5) / 1024.0;
    let c = srgb_encode(linear);
    let room = (c.min(1.0 - c) * 255.0).clamp(0.0, 1.0);
    c * 255.0 + (u - v) * room + 0.5
}

/// Renders `bits` (half bits per pixel and channel) dithered and compares
/// every channel with [`model_code`]. Returns the number of channels that
/// differ and the number within [`MODEL_TIE`] of a rounding boundary.
fn compare_with_model(ctx: &GpuContext, bits: impl Fn(u32, u32, usize) -> u16) -> (usize, usize) {
    let mut pixels = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            let c = |k| half_value(bits(x, y, k)) as f32;
            pixels.push([c(0), c(1), c(2), 1.0]);
        }
    }
    let img = HdrImage {
        width: W,
        height: H,
        pixels,
    };
    let out = render_image(ctx, true, PostConfig::neutral(), &img);
    let (mut mismatches, mut ties) = (0usize, 0usize);
    let mut by_delta = [0usize; 5];
    let mut first = None;
    for y in 0..H {
        for x in 0..W {
            let got = out.at(x, y);
            for (k, &code) in got.iter().take(3).enumerate() {
                let t = model_code(x, y, k, half_value(bits(x, y, k)));
                let want = t.floor();
                let frac = t - want;
                let g = f64::from(code);
                let tie = !(MODEL_TIE..=1.0 - MODEL_TIE).contains(&frac);
                ties += usize::from(tie);
                let ok = g == want
                    || (frac < MODEL_TIE && g == want - 1.0)
                    || (frac > 1.0 - MODEL_TIE && g == want + 1.0);
                if !ok {
                    mismatches += 1;
                    let d = (g - want).clamp(-2.0, 2.0) as i32;
                    by_delta[(d + 2) as usize] += 1;
                    first.get_or_insert((x, y, k, code, t));
                }
            }
        }
    }
    println!(
        "model: {mismatches} of {} channels differ (by -2..=+2: {by_delta:?}), \
         {ties} within {MODEL_TIE} code of a rounding boundary, first {first:?}",
        W * H * 3
    );
    (mismatches, ties)
}

/// Every dithered channel equals the CPU model of the dither (same hash,
/// same half input, rounding to the nearest code), so the rounding is the
/// shader's and the 8-bit conversion of the target only stores whole codes:
/// a flat field at code 20.3 and a ramp over every half in 0..=1 (codes 0
/// to 255, including the faded noise next to 0 and 255).
#[test]
fn dither_matches_the_cpu_model_exactly() {
    let Some(ctx) = ctx() else { return };
    let flat = nearest_half(f64::from(linear_of_code(20.3)));
    let (m, _) = compare_with_model(ctx, |_, _, _| flat);
    assert_eq!(
        m, 0,
        "flat field at code 20.3: channels differ from the model"
    );
    let n = u64::from(W * H) * 3;
    let ramp = |x: u32, y: u32, k: usize| {
        let i = (u64::from(y * W + x)) * 3 + k as u64;
        (i * 0x3c00 / (n - 1)) as u16
    };
    let (m, ties) = compare_with_model(ctx, ramp);
    assert_eq!(m, 0, "ramp over 0..=1: channels differ from the model");
    assert!(ties < (n / 100) as usize, "{ties} ties");
}
