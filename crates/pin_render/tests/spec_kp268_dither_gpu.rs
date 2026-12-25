//! KP-268 (#648): the 8-bit output of `PostChain` carries a fixed,
//! position-only dither of at most one step (gpu-tests, skips without an
//! adapter unless `PIN_REQUIRE_GPU=1`).
//!
//! Every expected value is analytic: the reference of a pixel is
//! `srgb_encode(input) * 255`, not rounded.
#![cfg(feature = "gpu-tests")]

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::{HdrImage, PbrCamera};
use pin_render::post::{
    AaMode, HdrInput, LdrImage, PostChain, PostConfig, PostFrame, UpscaleConfig, Upscaler,
};
use std::sync::OnceLock;

fn ctx() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp268_dither_gpu"))
        .as_ref()
}

const FORMATS: [wgpu::TextureFormat; 4] = [
    wgpu::TextureFormat::Rgba8Unorm,
    wgpu::TextureFormat::Rgba8UnormSrgb,
    wgpu::TextureFormat::Bgra8Unorm,
    wgpu::TextureFormat::Bgra8UnormSrgb,
];

/// Gradient size.
const W: u32 = 512;
const H: u32 = 64;
/// Code values crossed from the left to the right edge of a gradient.
const SPAN: f64 = 6.0;
/// First code of the gradients: black end, dark, mid, white end.
const STARTS: [f64; 4] = [0.0, 40.0, 128.0, 249.0];
/// Float rounding slack of the analytic comparisons, in code steps.
const EPS: f64 = 1e-6;

fn eotf(s: f64) -> f64 {
    if s <= 0.040_45 {
        s / 12.92
    } else {
        libm::pow((s + 0.055) / 1.055, 2.4)
    }
}

fn oetf(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * libm::pow(x, 1.0 / 2.4) - 0.055
    }
}

/// The linear input value whose encoding is `code` (0..=255, fractional).
fn linear(code: f64) -> f32 {
    eotf(code / 255.0) as f32
}

fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 3]) -> HdrImage {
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

/// Code value of the gradient at the normalised horizontal position `t`;
/// channel `k` is offset by `k * phase` codes (kept inside 0..=255).
fn ramp(start: f64, phase: f64, k: usize, t: f64) -> f64 {
    let lo = (start + phase * k as f64).min(255.0 - SPAN);
    lo + SPAN * t
}

fn gradient(w: u32, h: u32, start: f64, phase: f64) -> HdrImage {
    image(w, h, |x, _| {
        let t = (f64::from(x) + 0.5) / f64::from(w);
        std::array::from_fn(|k| linear(ramp(start, phase, k, t)))
    })
}

/// `srgb_encode(input) * 255` of the gradient at output size `w`.
fn reference(w: u32, h: u32, start: f64, phase: f64) -> Vec<[f64; 3]> {
    (0..w * h)
        .map(|i| {
            let t = (f64::from(i % w) + 0.5) / f64::from(w);
            std::array::from_fn(|k| oetf(f64::from(linear(ramp(start, phase, k, t)))) * 255.0)
        })
        .collect()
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

/// One way of producing the output: AA mode and, when `scene` differs from
/// the output size, the upscaler and its sharpness.
#[derive(Clone, Copy, Debug)]
struct Path {
    aa: AaMode,
    scale: Option<(f64, Upscaler, bool)>,
}

const PLAIN: Path = Path {
    aa: AaMode::Off,
    scale: None,
};

impl Path {
    /// Bound of the 8x8 box-mean error, in steps. EdgeAdaptive at scale 0.5
    /// rounds twice (at scene size, then after the upscale), so its noise is
    /// enlarged: it measures 0.203 to 0.217 with the dither and 0.492 to
    /// 0.527 without it (#648). 0.25 is about half the undithered error.
    fn box_bound(self) -> f64 {
        match self.scale {
            Some((0.5, Upscaler::EdgeAdaptive, _)) => 0.25,
            _ => 0.2,
        }
    }

    fn scene_size(self, out: (u32, u32)) -> (u32, u32) {
        match self.scale {
            None => out,
            Some((s, ..)) => (
                (f64::from(out.0) * s).round() as u32,
                (f64::from(out.1) * s).round() as u32,
            ),
        }
    }

    fn chain(self, ctx: &GpuContext, out: (u32, u32), format: wgpu::TextureFormat) -> PostChain {
        let (w, h) = self.scene_size(out);
        let mut c = PostChain::new(ctx, w, h, format).expect("chain");
        c.set_config(PostConfig {
            aa: self.aa,
            ..PostConfig::neutral()
        });
        if let Some((_, upscaler, sharpen)) = self.scale {
            let mut up = UpscaleConfig {
                upscaler,
                ..UpscaleConfig::default()
            };
            if sharpen {
                up.sharpness = 0.25;
            }
            c.set_upscale(up);
        }
        c
    }

    fn render(
        self,
        ctx: &GpuContext,
        c: &mut PostChain,
        input: &HdrImage,
        out: (u32, u32),
    ) -> LdrImage {
        let input = HdrInput::from_image(ctx, input).expect("input");
        let cam = camera();
        let frame = PostFrame {
            camera: &cam,
            balls: &[],
        };
        let img = if self.scale.is_none() {
            c.render_to_ldr(ctx, &input.view, &frame).expect("post")
        } else {
            c.render_upscaled_to_ldr(ctx, &input.view, &frame, out)
                .expect("upscaled")
        };
        assert_eq!((img.width, img.height), out, "{self:?}: output size");
        img
    }
}

/// The paths of requirement 5: render scale other than 1 and post AA.
fn scaled_and_aa_paths() -> Vec<Path> {
    let mut paths = vec![Path {
        aa: AaMode::PostAa,
        scale: None,
    }];
    for upscaler in Upscaler::ALL {
        for (s, sharpen) in [(0.5, false), (0.7, true)] {
            for aa in [AaMode::Off, AaMode::PostAa] {
                paths.push(Path {
                    aa,
                    scale: Some((s, upscaler, sharpen)),
                });
            }
        }
    }
    paths
}

/// Band coverage: the share of pixels lying in a horizontal run of identical
/// RGB at least 16 px long whose two bounding changes are both exactly one
/// level (largest channel difference). Runs touching an image edge do not
/// count.
fn band_coverage(w: u32, rgb: &[[u8; 3]]) -> f64 {
    let step = |a: [u8; 3], b: [u8; 3]| (0..3).map(|k| a[k].abs_diff(b[k])).max().unwrap_or(0);
    let mut counted = 0usize;
    for row in rgb.chunks(w as usize) {
        let mut start = 0;
        for x in 1..row.len() {
            if row[x] != row[start] {
                if start > 0
                    && x - start >= 16
                    && step(row[start - 1], row[start]) == 1
                    && step(row[x - 1], row[x]) == 1
                {
                    counted += x - start;
                }
                start = x;
            }
        }
    }
    counted as f64 / rgb.len() as f64
}

fn rgb_of(img: &LdrImage) -> Vec<[u8; 3]> {
    img.pixels.iter().map(|p| [p[0], p[1], p[2]]).collect()
}

fn rounded(reference: &[[f64; 3]]) -> Vec<[u8; 3]> {
    reference
        .iter()
        .map(|p| std::array::from_fn(|k| p[k].round() as u8))
        .collect()
}

/// Worst per-pixel error, worst 8x8 box-mean error (every window position)
/// and worst per-channel image-mean error against the reference, in steps.
fn errors(w: u32, h: u32, got: &[[u8; 3]], want: &[[f64; 3]]) -> (f64, f64, f64) {
    let (w, h) = (w as usize, h as usize);
    let (mut pixel, mut boxed, mut mean) = (0.0f64, 0.0f64, 0.0f64);
    for k in 0..3 {
        let d: Vec<f64> = got
            .iter()
            .zip(want)
            .map(|(g, r)| f64::from(g[k]) - r[k])
            .collect();
        pixel = d.iter().fold(pixel, |m, v| m.max(v.abs()));
        mean = mean.max((d.iter().sum::<f64>() / d.len() as f64).abs());
        for y in 0..=h - 8 {
            for x in 0..=w - 8 {
                let s: f64 = (0..8)
                    .map(|j| d[(y + j) * w + x..][..8].iter().sum::<f64>())
                    .sum();
                boxed = boxed.max((s / 64.0).abs());
            }
        }
    }
    (pixel, boxed, mean)
}

/// The band metric reports high coverage for a plainly rounded gradient and
/// none for a gradient broken every few pixels (the metric of requirement 4
/// can fail).
#[test]
fn req4_band_metric_reports_a_plainly_rounded_gradient() {
    for start in STARTS {
        let c = band_coverage(W, &rounded(&reference(W, H, start, 0.0)));
        assert!(c > 0.75, "start {start}: rounded coverage {c}");
    }
    let broken: Vec<[u8; 3]> = (0..W).map(|x| [(x / 4 % 2) as u8; 3]).collect();
    assert_eq!(band_coverage(W, &broken), 0.0);
    // Bounding changes of two levels do not count.
    let steps: Vec<[u8; 3]> = (0..W).map(|x| [(x / 64 * 2) as u8; 3]).collect();
    assert_eq!(band_coverage(W, &steps), 0.0);
}

/// Requirement 1: identical inputs give byte-identical images, from the same
/// chain (also after another frame) and from a second chain, on all four
/// formats and on the scaled and post-AA paths.
#[test]
fn req1_identical_inputs_give_identical_bytes() {
    let Some(ctx) = ctx() else { return };
    let mut paths = vec![PLAIN];
    paths.extend(scaled_and_aa_paths());
    for format in FORMATS {
        for &path in &paths {
            let (w, h) = path.scene_size((W, H));
            let input = gradient(w, h, 40.0, 0.3);
            let other = gradient(w, h, 128.0, 0.0);
            let mut a = path.chain(ctx, (W, H), format);
            let first = path.render(ctx, &mut a, &input, (W, H));
            let again = path.render(ctx, &mut a, &input, (W, H));
            path.render(ctx, &mut a, &other, (W, H));
            let later = path.render(ctx, &mut a, &input, (W, H));
            let mut b = path.chain(ctx, (W, H), format);
            let second = path.render(ctx, &mut b, &input, (W, H));
            assert!(first == again, "{format:?} {path:?}: repeat differs");
            assert!(first == later, "{format:?} {path:?}: later frame differs");
            assert!(first == second, "{format:?} {path:?}: second chain differs");
        }
    }
}

/// The dither is position-only: pixels whose input is unchanged keep their
/// bytes when the rest of the image changes.
#[test]
fn dither_does_not_depend_on_other_pixels() {
    let Some(ctx) = ctx() else { return };
    let a = gradient(W, H, 40.0, 0.3);
    let mut b = a.clone();
    for (i, p) in b.pixels.iter_mut().enumerate() {
        if i as u32 % W >= W / 2 {
            *p = [0.9, 0.1, 0.5, 1.0];
        }
    }
    for format in FORMATS {
        let mut c = PLAIN.chain(ctx, (W, H), format);
        let ia = PLAIN.render(ctx, &mut c, &a, (W, H));
        let ib = PLAIN.render(ctx, &mut c, &b, (W, H));
        for y in 0..H {
            for x in 0..W / 2 {
                assert_eq!(ia.at(x, y), ib.at(x, y), "{format:?} at ({x},{y})");
            }
        }
    }
}

/// Requirement 2 on one path: each flat input lying exactly on a code comes
/// out as exactly that code in every pixel.
fn check_flats(ctx: &GpuContext, path: Path, out: (u32, u32)) {
    let (w, h) = path.scene_size(out);
    for format in FORMATS {
        let mut c = path.chain(ctx, out, format);
        let mut failures = Vec::new();
        for k in 0..=255u8 {
            // Grey, and three different codes to check the channel order
            // (every code occurs in every channel).
            for want in [[k; 3], [k, 255 - k, k.wrapping_add(85)]] {
                let v: [f32; 3] = std::array::from_fn(|i| linear(f64::from(want[i])));
                let img = path.render(ctx, &mut c, &image(w, h, |_, _| v), out);
                let want = [want[0], want[1], want[2], 255];
                if let Some(p) = img.pixels.iter().find(|p| **p != want) {
                    let n = img.pixels.iter().filter(|p| **p != want).count();
                    failures.push(format!("want {want:?}: {n} px differ, e.g. {p:?}"));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{format:?} {path:?}: {} flats wrong, first: {:?}",
            failures.len(),
            &failures[..failures.len().min(8)]
        );
    }
}

/// Requirement 2: codes 0..=255, black and white included, on all four
/// formats.
#[test]
fn req2_flat_codes_are_exact() {
    let Some(ctx) = ctx() else { return };
    check_flats(ctx, PLAIN, (64, 64));
}

/// Requirements 2 and 5: flat codes stay exact with a render scale other
/// than 1 and with post AA.
#[test]
fn req5_flat_codes_are_exact_scaled_and_post_aa() {
    let Some(ctx) = ctx() else { return };
    check_flats(
        ctx,
        Path {
            aa: AaMode::PostAa,
            scale: None,
        },
        (64, 64),
    );
    for upscaler in Upscaler::ALL {
        check_flats(
            ctx,
            Path {
                aa: AaMode::PostAa,
                scale: Some((0.7, upscaler, true)),
            },
            (64, 64),
        );
    }
}

/// Requirements 3 and 4 on one path. `slack` is the uncertainty of the
/// reference itself (half a scene pixel of slope when upscaled).
fn check_gradients(ctx: &GpuContext, path: Path) -> Vec<String> {
    let (w, h) = path.scene_size((W, H));
    let slack = if path.scale.is_some() {
        0.5 * SPAN / f64::from(w) + EPS
    } else {
        // Precision of a half-float HDR input near white.
        0.03
    };
    let mut failures = Vec::new();
    for format in FORMATS {
        let mut c = path.chain(ctx, (W, H), format);
        for start in STARTS {
            // Grey, and channels a third of a step apart.
            for phase in [0.0, 0.33] {
                let out = path.render(ctx, &mut c, &gradient(w, h, start, phase), (W, H));
                let want = reference(W, H, start, phase);
                let got = rgb_of(&out);
                let (pixel, boxed, mean) = errors(W, H, &got, &want);
                let base = band_coverage(W, &rounded(&want));
                let cover = band_coverage(W, &got);
                let what = format!("{format:?} {path:?} start {start} phase {phase}");
                println!(
                    "{what}: pixel {pixel:.3}, box {boxed:.3}, mean {mean:.4}, bands {cover:.3} (rounded {base:.3})"
                );
                if pixel > 1.0 + slack {
                    failures.push(format!("{what}: req3 pixel error {pixel:.3} steps"));
                }
                if boxed > path.box_bound() {
                    failures.push(format!("{what}: req3 8x8 box mean error {boxed:.3}"));
                }
                if mean > 0.05 {
                    failures.push(format!("{what}: req3 image mean error {mean:.4}"));
                }
                assert!(base > 0.75, "{what}: rounded reference coverage {base}");
                if cover > 0.5 * base {
                    failures.push(format!("{what}: req4 coverage {cover:.3} vs {base:.3}"));
                }
            }
        }
    }
    failures
}

/// Requirements 3 and 4: error bounds and broken bands on slow gradients,
/// all four formats.
#[test]
fn req3_req4_slow_gradients() {
    let Some(ctx) = ctx() else { return };
    let failures = check_gradients(ctx, PLAIN);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Requirement 5: the same with post AA and with a render scale other than
/// 1, for every upscaler.
#[test]
fn req5_slow_gradients_scaled_and_post_aa() {
    let Some(ctx) = ctx() else { return };
    let failures: Vec<String> = scaled_and_aa_paths()
        .into_iter()
        .flat_map(|path| check_gradients(ctx, path))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}
