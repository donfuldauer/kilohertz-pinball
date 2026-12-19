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
    let mut pixels = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            let v = linear_of_code(f(x, y));
            pixels.push([v, v, v, 1.0]);
        }
    }
    let img = HdrImage {
        width: W,
        height: H,
        pixels,
    };
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let mut chain = PostChain::new(ctx, W, H, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    chain.set_config(PostConfig::neutral());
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
