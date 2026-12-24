//! GPU tests of the output dither (#648): slow gradients lose their one-level
//! bands, and nothing else moves. The chain runs with `PostConfig::neutral()`
//! on CPU-made images, so every expected value is analytic.

use super::super::{
    AaMode, HdrInput, LdrImage, PostChain, PostConfig, PostFrame, UpscaleConfig, Upscaler,
};
use crate::gpu::{GpuContext, shared_context_for_tests};
use crate::pbr::{HdrImage, PbrCamera};
use wgpu::TextureFormat as F;

const FORMATS: [F; 4] = [
    F::Rgba8Unorm,
    F::Rgba8UnormSrgb,
    F::Bgra8Unorm,
    F::Bgra8UnormSrgb,
];
/// The gradient: codes 40 to 56 over 1024 output pixels, 64 rows.
const W: usize = 1024;
const H: usize = 64;

/// Linear value of 8-bit code `code` (fractional codes allowed).
fn decode(code: f64) -> f64 {
    let d = code / 255.0;
    if d <= 0.04045 {
        d / 12.92
    } else {
        ((d + 0.055) / 1.055).powf(2.4)
    }
}

/// Display value of linear `x`, in 8-bit steps.
fn encode(x: f64) -> f64 {
    255.0
        * if x <= 0.003_130_8 {
            x * 12.92
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
}

/// `x` as the half float the input texture stores (normal range).
fn half(x: f64) -> f64 {
    let ulp = 2f64.powf(x.log2().floor() - 10.0);
    (x / ulp).round_ties_even() * ulp
}

/// The code the gradient aims at in column `x` of `width`.
fn gradient_code(x: usize, width: usize) -> f64 {
    40.0 + 16.0 * (x as f64 + 0.5) / width as f64
}

fn grey(w: usize, h: usize, f: impl Fn(usize, usize) -> f64) -> HdrImage {
    let pixels = (0..w * h)
        .map(|i| {
            let v = f(i % w, i / w) as f32;
            [v, v, v, 1.0]
        })
        .collect();
    HdrImage {
        width: w as u32,
        height: h as u32,
        pixels,
    }
}

fn gradient(w: usize, h: usize) -> HdrImage {
    grey(w, h, |x, _| decode(gradient_code(x, w)))
}

struct Setup {
    aa: AaMode,
    upscaler: Upscaler,
    sharpness: f32,
    format: F,
}

impl Setup {
    fn plain(format: F) -> Setup {
        Setup {
            aa: AaMode::Off,
            upscaler: Upscaler::Bilinear,
            sharpness: 0.0,
            format,
        }
    }

    fn chain(&self, ctx: &GpuContext, image: &HdrImage) -> PostChain {
        let mut chain = PostChain::new(ctx, image.width, image.height, self.format).unwrap();
        chain.set_config(PostConfig {
            aa: self.aa,
            ..PostConfig::neutral()
        });
        chain.set_upscale(UpscaleConfig {
            upscaler: self.upscaler,
            sharpness: self.sharpness,
        });
        chain
    }
}

fn render(ctx: &GpuContext, chain: &mut PostChain, image: &HdrImage, out: (u32, u32)) -> LdrImage {
    let input = HdrInput::from_image(ctx, image).unwrap();
    let camera = PbrCamera::look_at(
        [0., -3., 0.],
        [0.; 3],
        [0., 0., 1.],
        30f32.to_radians(),
        1.,
        0.1,
        20.,
    );
    let frame = PostFrame {
        camera: &camera,
        balls: &[],
    };
    chain
        .render_upscaled_to_ldr(ctx, &input.view, &frame, out)
        .unwrap()
}

/// Red channel as f64, after checking that the pixel is grey: the offset is
/// the same on every channel.
fn grey_values(img: &LdrImage) -> Vec<f64> {
    img.pixels
        .iter()
        .map(|p| {
            assert!(p[0] == p[1] && p[1] == p[2], "colour noise: {p:?}");
            f64::from(p[0])
        })
        .collect()
}

/// Share of the pixels in a band: a run of one value at least 16 px long
/// between two changes of exactly one level (runs at the image edge do not
/// count).
fn band_coverage(values: &[f64], width: usize) -> f64 {
    let mut banded = 0;
    for row in values.chunks(width) {
        let changes: Vec<usize> = (1..width).filter(|&x| row[x] != row[x - 1]).collect();
        for pair in changes.windows(2) {
            let one_level = |x: usize| (row[x] - row[x - 1]).abs() == 1.0;
            if pair[1] - pair[0] >= 16 && one_level(pair[0]) && one_level(pair[1]) {
                banded += pair[1] - pair[0];
            }
        }
    }
    banded as f64 / values.len() as f64
}

/// Mean of `values - reference` in every 8x8 box of the image.
fn box_errors(values: &[f64], reference: &[f64], width: usize) -> Vec<f64> {
    let height = values.len() / width;
    let mut out = Vec::new();
    for y in 0..=height - 8 {
        for x in 0..=width - 8 {
            let mut sum = 0.0;
            for row in y..y + 8 {
                for i in row * width + x..row * width + x + 8 {
                    sum += values[i] - reference[i];
                }
            }
            out.push(sum / 64.0);
        }
    }
    out
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

fn mean_square(v: &[f64]) -> f64 {
    v.iter().map(|e| e * e).sum::<f64>() / v.len() as f64
}

/// Requirements 1 to 3 against a high-precision reference: every pixel is
/// within one step, local and global means stay, and the bands of plain
/// rounding at least halve.
#[test]
fn slow_gradient_loses_its_bands_and_keeps_its_mean() {
    let Some(ctx) = shared_context_for_tests("dither gradient") else {
        return;
    };
    let image = gradient(W, H);
    let reference: Vec<f64> = (0..W * H)
        .map(|i| encode(half(decode(gradient_code(i % W, W)))))
        .collect();
    let rounded: Vec<f64> = reference.iter().map(|v| v.round()).collect();
    let before = band_coverage(&rounded, W);
    assert!(before > 0.8, "the reference must band: {before}");
    let rounded_boxes = box_errors(&rounded, &reference, W);
    for format in FORMATS {
        let setup = Setup::plain(format);
        let img = render(
            ctx,
            &mut setup.chain(ctx, &image),
            &image,
            (W as u32, H as u32),
        );
        let got = grey_values(&img);
        for (i, (g, r)) in got.iter().zip(&reference).enumerate() {
            assert!((g - r).abs() <= 1.0, "{format:?} pixel {i}: {g} vs {r}");
        }
        let boxes = box_errors(&got, &reference, W);
        let worst = boxes.iter().fold(0.0f64, |m, e| m.max(e.abs()));
        let shift = mean(&got) - mean(&reference);
        let after = band_coverage(&got, W);
        println!(
            "{format:?}: bands {before:.3} -> {after:.3}, worst box {worst:.3}, mean {shift:+.4}, \
             box mean square {:.5} -> {:.5}",
            mean_square(&rounded_boxes),
            mean_square(&boxes)
        );
        assert!(worst <= 0.2, "{format:?}: 8x8 mean off by {worst}");
        assert!(shift.abs() <= 0.05, "{format:?}: mean moved by {shift}");
        assert!(mean_square(&boxes) < mean_square(&rounded_boxes));
        assert!(after <= 0.5 * before, "{format:?}: {before} -> {after}");
    }
}

/// Requirement 3: every 8-bit code, exact black and white included, comes
/// out unchanged and uniform on all four output formats.
#[test]
fn every_8_bit_code_is_unchanged() {
    let Some(ctx) = shared_context_for_tests("dither codes") else {
        return;
    };
    // 16 x 16 patches of 32 x 32 px.
    let code = |x: usize, y: usize| (y / 32) * 16 + x / 32;
    let image = grey(512, 512, |x, y| decode(code(x, y) as f64));
    for format in FORMATS {
        let setup = Setup::plain(format);
        let img = render(ctx, &mut setup.chain(ctx, &image), &image, (512, 512));
        for y in 0..512 {
            for x in 0..512 {
                let k = code(x, y) as u8;
                assert_eq!(
                    img.at(x as u32, y as u32),
                    [k, k, k, 255],
                    "{format:?} at {x},{y}"
                );
            }
        }
    }
}

/// Requirement 1: the dither depends on the position only, so a second frame
/// of the same chain and the first frame of another chain are byte-identical.
#[test]
fn dither_is_identical_between_frames_and_chains() {
    let Some(ctx) = shared_context_for_tests("dither repeat") else {
        return;
    };
    let image = gradient(W, H);
    let setup = Setup::plain(F::Bgra8Unorm);
    let out = (W as u32, H as u32);
    let mut chain = setup.chain(ctx, &image);
    let first = render(ctx, &mut chain, &image, out);
    assert_eq!(first, render(ctx, &mut chain, &image, out));
    assert_eq!(
        first,
        render(ctx, &mut setup.chain(ctx, &image), &image, out)
    );
}

/// Requirements 1 to 3 on every other pass that rounds to 8 bits: the bands
/// at least halve and the mean stays through supersampling, the in-composite
/// bilinear upscale, the edge-adaptive upscaler (with and without
/// sharpening) and the bilinear upscale after post-process AA.
#[test]
fn every_resampling_path_loses_its_bands() {
    let Some(ctx) = shared_context_for_tests("dither resampling") else {
        return;
    };
    let ideal: Vec<f64> = (0..W * H).map(|i| gradient_code(i % W, W)).collect();
    let rounded: Vec<f64> = ideal.iter().map(|v| v.round()).collect();
    let before = band_coverage(&rounded, W);
    let (big, small) = ((2 * W, 2 * H), (W / 2, H / 2));
    use AaMode::{Off, PostAa};
    use Upscaler::{Bilinear, EdgeAdaptive};
    // (what runs, scene size, AA, upscaler, sharpness, (AA, upscale) passes)
    let paths = [
        ("composite downscale", big, Off, Bilinear, 0.0, (0, 0)),
        ("composite bilinear", small, Off, Bilinear, 0.0, (0, 0)),
        ("area", big, Off, EdgeAdaptive, 0.0, (0, 1)),
        ("area + sharpen", big, Off, EdgeAdaptive, 0.25, (0, 2)),
        ("edge-adaptive", small, Off, EdgeAdaptive, 0.0, (0, 1)),
        ("edge + sharpen", small, Off, EdgeAdaptive, 0.25, (0, 2)),
        ("post AA + bilinear", small, PostAa, Bilinear, 0.0, (1, 0)),
    ];
    for (name, (w, h), aa, upscaler, sharpness, passes) in paths {
        let image = gradient(w, h);
        for format in [F::Rgba8Unorm, F::Bgra8UnormSrgb] {
            let setup = Setup {
                aa,
                upscaler,
                sharpness,
                format,
            };
            let mut chain = setup.chain(ctx, &image);
            let img = render(ctx, &mut chain, &image, (W as u32, H as u32));
            let stats = chain.stats();
            assert_eq!((stats.aa_passes, stats.upscale_passes), passes, "{name}");
            let got = grey_values(&img);
            let after = band_coverage(&got, W);
            let shift = mean(&got) - mean(&ideal);
            println!("{name} {format:?}: bands {before:.3} -> {after:.3}, mean {shift:+.4}");
            assert!(
                after <= 0.5 * before,
                "{name} {format:?}: {before} -> {after}"
            );
            assert!(shift.abs() <= 0.05, "{name} {format:?}: mean {shift}");
        }
    }
}
