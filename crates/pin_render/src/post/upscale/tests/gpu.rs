//! GPU tests of the upscaler (lavapipe in CI). Display values: the chain runs
//! with `PostConfig::neutral()` (linear clamp tone map), and inputs are made
//! from display values with the inverse sRGB curve, so the 8-bit output of a
//! pass-through frame is the intended display value.
use super::super::super::{HdrInput, PostConfig, PostFrame};
use super::*;
use crate::gpu::shared_context_for_tests;
use crate::pbr::{HdrImage, PbrCamera};

fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0., -3., 0.],
        [0.; 3],
        [0., 0., 1.],
        30f32.to_radians(),
        1.,
        0.1,
        20.,
    )
}

fn srgb_decode(d: f32) -> f32 {
    if d <= 0.04045 {
        d / 12.92
    } else {
        ((d + 0.055) / 1.055).powf(2.4)
    }
}

/// An HDR image whose display value at pixel (x, y) is `f(x, y)` (grey).
fn display_image(w: u32, h: u32, f: impl Fn(u32, u32) -> f32) -> HdrImage {
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let v = srgb_decode(f(x, y));
            pixels.push([v, v, v, 1.0]);
        }
    }
    HdrImage {
        width: w,
        height: h,
        pixels,
    }
}

/// A slanted edge at `deg` degrees from vertical through the image centre,
/// from display value `lo` (left) to `hi` (right), area-antialiased with
/// 16x16 samples per pixel.
fn slanted_edge(w: u32, h: u32, deg: f32, lo: f32, hi: f32) -> HdrImage {
    let slope = deg.to_radians().tan();
    let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.5);
    display_image(w, h, |x, y| {
        let mut n = 0;
        for sy in 0..16 {
            for sx in 0..16 {
                let px = x as f32 + (sx as f32 + 0.5) / 16.0;
                let py = y as f32 + (sy as f32 + 0.5) / 16.0;
                if px > cx + slope * (py - cy) {
                    n += 1;
                }
            }
        }
        lo + (hi - lo) * n as f32 / 256.0
    })
}

struct Rig {
    chain: PostChain,
    input: HdrInput,
}

fn rig(ctx: &GpuContext, image: &HdrImage, format: wgpu::TextureFormat) -> Rig {
    let mut chain = PostChain::new(ctx, image.width, image.height, format).unwrap();
    chain.set_config(PostConfig::neutral());
    Rig {
        chain,
        input: HdrInput::from_image(ctx, image).unwrap(),
    }
}

impl Rig {
    fn render(&mut self, ctx: &GpuContext, cfg: UpscaleConfig, out: (u32, u32)) -> LdrImage {
        self.chain.set_upscale(cfg);
        let cam = camera();
        let frame = PostFrame {
            camera: &cam,
            balls: &[],
        };
        self.chain
            .render_upscaled_to_ldr(ctx, &self.input.view, &frame, out)
            .unwrap()
    }
}

fn cfg(upscaler: Upscaler, sharpness: f32) -> UpscaleConfig {
    UpscaleConfig {
        upscaler,
        sharpness,
    }
}

/// 10-90 % edge width (output pixels) of a left-to-right edge from `lo` to
/// `hi` (8-bit display values), averaged over rows `rows`, measured on the
/// red channel with linear interpolation between pixel centres.
fn edge_spread(img: &LdrImage, lo: f32, hi: f32, rows: core::ops::Range<u32>) -> f32 {
    let crossing = |y: u32, level: f32| -> f32 {
        let v = |x: u32| f32::from(img.at(x, y)[0]);
        for x in 1..img.width {
            let (a, b) = (v(x - 1), v(x));
            if a < level && b >= level {
                return (x - 1) as f32 + (level - a) / (b - a);
            }
        }
        panic!("row {y} never reaches {level}");
    };
    let (l10, l90) = (lo + 0.1 * (hi - lo), lo + 0.9 * (hi - lo));
    let n = rows.len() as f32;
    rows.map(|y| crossing(y, l90) - crossing(y, l10))
        .sum::<f32>()
        / n
}

/// Largest excursion beyond `lo..=hi` (8-bit display values) as a fraction
/// of the step.
fn overshoot(img: &LdrImage, lo: f32, hi: f32) -> f32 {
    let mut worst = 0.0f32;
    for p in &img.pixels {
        let v = f32::from(p[0]);
        worst = worst.max(v - hi).max(lo - v);
    }
    worst / (hi - lo)
}

/// Writes `img` as a PNG into `$PIN_UPSCALE_EVIDENCE_DIR` when it is set (R12
/// evidence images for the visual checklist; no effect otherwise).
fn dump(img: &LdrImage, name: &str) {
    if let Some(dir) = std::env::var_os("PIN_UPSCALE_EVIDENCE_DIR") {
        let path = std::path::Path::new(&dir).join(name);
        image::save_buffer(
            &path,
            &img.to_rgba8(),
            img.width,
            img.height,
            image::ColorType::Rgba8,
        )
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    }
}

const STEP_LO: f32 = 0.2;
const STEP_HI: f32 = 0.8;

fn levels() -> (f32, f32) {
    ((STEP_LO * 255.0f32).round(), (STEP_HI * 255.0f32).round())
}

/// Acceptance criterion 1 (decision 6): a 5-degree slanted edge upscaled from
/// 67 % (64 -> 96) by the edge-adaptive upscaler at the default sharpness has
/// a 10-90 % edge spread at most 0.85 x bilinear's, with overshoot at most
/// 12 % of the step; and sharpening never widens the edge.
#[test]
fn slanted_edge_is_narrower_than_bilinear() {
    let Some(ctx) = shared_context_for_tests("upscale slanted edge") else {
        return;
    };
    let src = slanted_edge(64, 64, 5.0, STEP_LO, STEP_HI);
    let mut r = rig(ctx, &src, wgpu::TextureFormat::Rgba8Unorm);
    let (lo, hi) = levels();
    let rows = 24..72;
    let bilinear = r.render(ctx, cfg(Upscaler::Bilinear, 0.25), (96, 96));
    assert_eq!(r.chain.stats().upscale_passes, 0);
    let edge = r.render(ctx, UpscaleConfig::default(), (96, 96));
    assert_eq!(r.chain.stats().upscale_passes, 2);
    dump(&bilinear, "edge67_bilinear.png");
    dump(&edge, "edge67_edge_adaptive.png");
    let wb = edge_spread(&bilinear, lo, hi, rows.clone());
    let we = edge_spread(&edge, lo, hi, rows.clone());
    let os = overshoot(&edge, lo, hi);
    println!(
        "67 %: bilinear spread {wb:.3} px, edge-adaptive {we:.3} px (ratio {:.3}), overshoot {:.3}",
        we / wb,
        os
    );
    assert!(we <= 0.85 * wb, "edge {we} vs bilinear {wb}");
    assert!(os <= 0.12, "overshoot {os}");
    // Contrast-adaptive sharpening is monotone: more sharpness, no wider.
    let mut last = f32::INFINITY;
    let mut last_contrast = 0.0f32;
    for s in [0.0, 0.25, 0.5, 1.0] {
        let img = r.render(ctx, cfg(Upscaler::EdgeAdaptive, s), (96, 96));
        let w = edge_spread(&img, lo, hi, rows.clone());
        // Edge contrast: the largest local (3-pixel) max minus min across
        // the edge, summed over the rows.
        let mut contrast = 0.0f32;
        for y in rows.clone() {
            let v = |x: u32| f32::from(img.at(x, y)[0]);
            contrast += (1..95)
                .map(|x| {
                    let (a, b, c) = (v(x - 1), v(x), v(x + 1));
                    a.max(b).max(c) - a.min(b).min(c)
                })
                .fold(0.0, f32::max);
        }
        dump(&img, &format!("edge67_sharpness_{s}.png"));
        println!("sharpness {s}: spread {w:.3}, contrast {contrast}");
        assert!(w <= last + 1e-3, "sharpness {s}: {w} > {last}");
        assert!(contrast >= last_contrast, "sharpness {s}: contrast fell");
        assert!(overshoot(&img, lo, hi) <= 0.12);
        last = w;
        last_contrast = contrast;
    }
}

/// Acceptance criterion "100 % scale is a pass-through": with the output at
/// the chain's size no pass is added and the bytes equal `render_to_ldr`,
/// for both upscalers and any sharpness, also when encoding into a separate
/// view.
#[test]
fn full_scale_is_a_pass_through() {
    let Some(ctx) = shared_context_for_tests("upscale pass-through") else {
        return;
    };
    let src = slanted_edge(48, 40, 5.0, 0.1, 0.9);
    let mut r = rig(ctx, &src, wgpu::TextureFormat::Rgba8Unorm);
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let reference = r.chain.render_to_ldr(ctx, &r.input.view, &frame).unwrap();
    let separate = PostChain::new(ctx, 48, 40, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    for upscaler in Upscaler::ALL {
        for s in [0.0, 0.25, 1.0] {
            let img = r.render(ctx, cfg(upscaler, s), (48, 40));
            assert_eq!(img, reference, "{upscaler:?} {s}");
            assert_eq!(r.chain.stats().upscale_passes, 0);
            let mut encoder = ctx
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            r.chain
                .encode(&mut encoder, &r.input.view, &frame, separate.output_view());
            ctx.queue().submit([encoder.finish()]);
            assert_eq!(r.chain.stats().upscale_passes, 0);
            assert_eq!(separate.read_ldr(ctx).unwrap(), reference);
        }
    }
}

/// Requirement "Bilinear: exactly the existing path": at 67 % and 50 % the
/// bilinear upscaler adds no pass, ignores the sharpness, matches the scaled
/// composite into another chain's output view (the path #497 pins) byte for
/// byte, and equals a CPU bilinear reference within 1 LSB.
#[test]
fn bilinear_is_the_scaled_composite() {
    let Some(ctx) = shared_context_for_tests("upscale bilinear") else {
        return;
    };
    for (scene, out) in [(64u32, 96u32), (48, 96)] {
        let src = slanted_edge(scene, scene, 5.0, STEP_LO, STEP_HI);
        let mut r = rig(ctx, &src, wgpu::TextureFormat::Rgba8Unorm);
        let a = r.render(ctx, cfg(Upscaler::Bilinear, 0.0), (out, out));
        let b = r.render(ctx, cfg(Upscaler::Bilinear, 1.0), (out, out));
        assert_eq!(a, b);
        assert_eq!(r.chain.stats().upscale_passes, 0);
        let target = PostChain::new(ctx, out, out, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let cam = camera();
        let frame = PostFrame {
            camera: &cam,
            balls: &[],
        };
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        r.chain
            .encode(&mut encoder, &r.input.view, &frame, target.output_view());
        ctx.queue().submit([encoder.finish()]);
        assert_eq!(target.read_ldr(ctx).unwrap(), a);
        // CPU bilinear reference: the scaled composite filters the linear
        // values, then applies the sRGB curve.
        let ratio = scene as f32 / out as f32;
        for (x, y) in [(10u32, 10u32), (out / 2, out / 2), (out - 1, out - 1)] {
            let qx = (x as f32 + 0.5) * ratio - 0.5;
            let qy = (y as f32 + 0.5) * ratio - 0.5;
            let (bx, by) = (qx.floor() as i32, qy.floor() as i32);
            let (fx, fy) = (qx - qx.floor(), qy - qy.floor());
            // The scaled composite filters linear values, then encodes.
            let lin = |x: i32, y: i32| {
                let x = x.clamp(0, scene as i32 - 1) as u32;
                let y = y.clamp(0, scene as i32 - 1) as u32;
                src.pixels[(y * scene + x) as usize][0]
            };
            let l = (lin(bx, by) * (1.0 - fx) + lin(bx + 1, by) * fx) * (1.0 - fy)
                + (lin(bx, by + 1) * (1.0 - fx) + lin(bx + 1, by + 1) * fx) * fy;
            let d = if l <= 0.003_130_8 {
                l * 12.92
            } else {
                1.055 * l.powf(1.0 / 2.4) - 0.055
            };
            let got = f32::from(a.at(x, y)[0]);
            assert!(
                (got - d * 255.0).abs() <= 1.5,
                "({x},{y}): {got} vs {}",
                d * 255.0
            );
        }
    }
}

/// Requirements "flat areas reproduce the input within 1 LSB" (upscaler,
/// sharpening) and "a constant image stays constant" (area filter): flat
/// colour at 50 %, 67 % and 150 % for every sharpness.
#[test]
fn flat_colour_is_preserved() {
    let Some(ctx) = shared_context_for_tests("upscale flat") else {
        return;
    };
    for (scene, out) in [(32u32, 64u32), (42, 63), (96, 64)] {
        let mut src = display_image(scene, scene, |_, _| 0.0);
        let c = [0.2f32, 0.55, 0.9].map(srgb_decode);
        for p in &mut src.pixels {
            *p = [c[0], c[1], c[2], 1.0];
        }
        let mut r = rig(ctx, &src, wgpu::TextureFormat::Rgba8Unorm);
        let want = r
            .render(ctx, cfg(Upscaler::Bilinear, 0.0), (scene, scene))
            .pixels[0];
        for s in [0.0, 0.25, 1.0] {
            let img = r.render(ctx, cfg(Upscaler::EdgeAdaptive, s), (out, out));
            assert_eq!((img.width, img.height), (out, out));
            for p in &img.pixels {
                for k in 0..3 {
                    assert!(
                        p[k].abs_diff(want[k]) <= 1,
                        "{scene}->{out} s={s}: {p:?} vs {want:?}"
                    );
                }
                assert_eq!(p[3], 255);
            }
        }
    }
}

/// Acceptance criterion "sharpening at 0 equals no sharpening": sharpness 0
/// encodes one pass, and its bytes equal a sharpen pass with a vanishing
/// weight (two passes).
#[test]
fn zero_sharpness_is_no_sharpening() {
    let Some(ctx) = shared_context_for_tests("upscale sharpness 0") else {
        return;
    };
    let src = slanted_edge(64, 64, 5.0, STEP_LO, STEP_HI);
    let mut r = rig(ctx, &src, wgpu::TextureFormat::Rgba8Unorm);
    let zero = r.render(ctx, cfg(Upscaler::EdgeAdaptive, 0.0), (96, 96));
    assert_eq!(r.chain.stats().upscale_passes, 1);
    let tiny = r.render(ctx, cfg(Upscaler::EdgeAdaptive, 1e-7), (96, 96));
    assert_eq!(r.chain.stats().upscale_passes, 2);
    assert_eq!(zero, tiny);
    let some = r.render(ctx, cfg(Upscaler::EdgeAdaptive, 0.5), (96, 96));
    assert_ne!(zero, some, "sharpening must change an edge");
}

/// Requirement "supersample downscale": a one-pixel checker at 200 % is mid
/// grey (the 2x2 box mean of display values, 127.5 within 2 LSB) at every
/// sharpness, and a 200 % slanted edge has no moiré: each row is monotone.
#[test]
fn supersample_averages_display_values() {
    let Some(ctx) = shared_context_for_tests("upscale supersample") else {
        return;
    };
    let src = display_image(128, 96, |x, y| if (x + y) % 2 == 0 { 1.0 } else { 0.0 });
    let mut r = rig(ctx, &src, wgpu::TextureFormat::Rgba8Unorm);
    // Bilinear: the same display-value box mean, inside the composite pass
    // (no extra pass), for every output format.
    for format in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
    ] {
        let mut b = rig(ctx, &src, format);
        let img = b.render(ctx, cfg(Upscaler::Bilinear, 1.0), (64, 48));
        assert_eq!(b.chain.stats().upscale_passes, 0);
        for p in &img.pixels {
            for v in &p[..3] {
                assert!((f32::from(*v) - 127.5).abs() <= 2.0, "{format:?} {p:?}");
            }
        }
    }
    for s in [0.0, 0.25, 1.0] {
        let img = r.render(ctx, cfg(Upscaler::EdgeAdaptive, s), (64, 48));
        assert_eq!(r.chain.stats().upscale_passes, if s > 0.0 { 2 } else { 1 });
        for p in &img.pixels {
            for v in &p[..3] {
                assert!((f32::from(*v) - 127.5).abs() <= 2.0, "{p:?}");
            }
        }
    }
    let edge = slanted_edge(128, 128, 5.0, STEP_LO, STEP_HI);
    let mut r = rig(ctx, &edge, wgpu::TextureFormat::Rgba8Unorm);
    let img = r.render(ctx, UpscaleConfig::default(), (64, 64));
    for y in 0..64 {
        for x in 1..64 {
            assert!(img.at(x, y)[0] >= img.at(x - 1, y)[0], "row {y} at {x}");
        }
    }
}

/// Requirement "all four 8-bit formats give the same displayed pixels within
/// 1 LSB", with and without the sharpen pass, upscaling and supersampling.
#[test]
fn output_formats_agree() {
    let Some(ctx) = shared_context_for_tests("upscale formats") else {
        return;
    };
    use wgpu::TextureFormat as F;
    let src = slanted_edge(64, 64, 5.0, 0.1, 0.9);
    for out in [(96u32, 96u32), (40, 40)] {
        for s in [0.0, 0.25] {
            let mut reference: Option<LdrImage> = None;
            for format in [
                F::Rgba8Unorm,
                F::Rgba8UnormSrgb,
                F::Bgra8Unorm,
                F::Bgra8UnormSrgb,
            ] {
                let mut r = rig(ctx, &src, format);
                let img = r.render(ctx, cfg(Upscaler::EdgeAdaptive, s), out);
                match &reference {
                    None => reference = Some(img),
                    Some(want) => {
                        for (a, b) in img.pixels.iter().zip(&want.pixels) {
                            for k in 0..4 {
                                assert!(a[k].abs_diff(b[k]) <= 1, "{format:?} {out:?} {s}");
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Requirement "intermediates are created lazily and re-created only when a
/// size changes", and the clear error for an oversized output.
#[test]
fn intermediates_are_reused_and_sizes_are_checked() {
    let Some(ctx) = shared_context_for_tests("upscale targets") else {
        return;
    };
    let src = slanted_edge(32, 32, 5.0, 0.2, 0.8);
    let mut r = rig(ctx, &src, wgpu::TextureFormat::Rgba8Unorm);
    assert!(r.chain.upscale.display.is_none() && r.chain.upscale.mid.is_none());
    r.render(ctx, UpscaleConfig::default(), (32, 32));
    assert!(
        r.chain.upscale.display.is_none(),
        "pass-through allocates nothing"
    );
    let first = r.render(ctx, UpscaleConfig::default(), (64, 64));
    let display = r.chain.upscale.display.as_ref().unwrap().view.clone();
    let mid = r.chain.upscale.mid.as_ref().unwrap().view.clone();
    let again = r.render(ctx, UpscaleConfig::default(), (64, 64));
    assert_eq!(first, again, "deterministic for the same input");
    assert!(r.chain.upscale.display.as_ref().unwrap().view == display);
    assert!(r.chain.upscale.mid.as_ref().unwrap().view == mid);
    r.render(ctx, UpscaleConfig::default(), (48, 48));
    assert!(r.chain.upscale.display.as_ref().unwrap().view == display);
    assert!(r.chain.upscale.mid.as_ref().unwrap().view != mid);
    assert_eq!(r.chain.upscale.mid.as_ref().unwrap().size, (48, 48));
    let max = ctx.device().limits().max_texture_dimension_2d;
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    for bad in [(0, 8), (8, 0), (max + 1, 8)] {
        let e = r
            .chain
            .render_upscaled_to_ldr(ctx, &r.input.view, &frame, bad)
            .unwrap_err();
        assert!(matches!(e, GpuError::InvalidArgument(_)), "{bad:?}: {e}");
    }
    assert_eq!(r.chain.upscale().upscaler, Upscaler::EdgeAdaptive);
    r.chain.set_upscale(cfg(Upscaler::Bilinear, f32::NAN));
    assert_eq!(*r.chain.upscale(), cfg(Upscaler::Bilinear, 0.0));
}

/// Requirement "supersampling above 100 % works end to end": a chain larger
/// than the output (150 %) with bloom and ACES on renders a full frame with
/// the bright patch where it belongs, for both upscalers.
#[test]
fn supersampled_chain_with_bloom_renders() {
    let Some(ctx) = shared_context_for_tests("upscale supersampled bloom") else {
        return;
    };
    let mut src = display_image(96, 96, |_, _| 0.0);
    for y in 30..42 {
        for x in 30..42 {
            src.pixels[(y * 96 + x) as usize] = [4.0, 4.0, 4.0, 1.0];
        }
    }
    let mut chain = PostChain::new(ctx, 96, 96, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
    let input = HdrInput::from_image(ctx, &src).unwrap();
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    for upscaler in Upscaler::ALL {
        chain.set_upscale(cfg(upscaler, 0.25));
        let img = chain
            .render_upscaled_to_ldr(ctx, &input.view, &frame, (64, 64))
            .unwrap();
        assert_eq!((img.width, img.height), (64, 64));
        // Patch 30..42 at 150 % covers output 20..28.
        assert!(img.at(24, 24)[0] > 200, "{upscaler:?} {:?}", img.at(24, 24));
        assert!(img.at(30, 24)[0] > 0, "{upscaler:?}: bloom halo");
        assert!(img.at(60, 60)[0] < 8, "{upscaler:?} {:?}", img.at(60, 60));
    }
}

/// A disc of radius `r` (in units of the image width) and two thin
/// diagonal lines, area-antialiased (8x8 samples), display values 0.15 / 0.85,
/// sampled for a `n`x`n` image.
fn disc_and_lines(n: u32) -> HdrImage {
    let s = n as f32;
    display_image(n, n, |x, y| {
        let mut hits = 0;
        for sy in 0..8 {
            for sx in 0..8 {
                let u = (x as f32 + (sx as f32 + 0.5) / 8.0) / s;
                let v = (y as f32 + (sy as f32 + 0.5) / 8.0) / s;
                let disc = (u - 0.5).powi(2) + (v - 0.5).powi(2) < 0.3f32.powi(2);
                let line =
                    ((u - v * 0.4) - 0.1).abs() < 0.012 || ((v - u * 0.3) - 0.05).abs() < 0.008;
                if disc ^ line {
                    hits += 1;
                }
            }
        }
        0.15 + 0.7 * hits as f32 / 64.0
    })
}

/// Visual checklist item "no stair-stepping, no halo, flat regions flat",
/// made analytic: a disc with thin lines rendered at 50 % and upscaled stays
/// inside the value range, and the edge-adaptive result is at least as close
/// to the same scene rendered at full resolution as bilinear is (mean
/// absolute error).
#[test]
fn half_scale_disc_is_closer_to_full_resolution() {
    let Some(ctx) = shared_context_for_tests("upscale disc") else {
        return;
    };
    let truth = {
        let mut r = rig(ctx, &disc_and_lines(128), wgpu::TextureFormat::Rgba8Unorm);
        r.render(ctx, UpscaleConfig::default(), (128, 128))
    };
    let mut r = rig(ctx, &disc_and_lines(64), wgpu::TextureFormat::Rgba8Unorm);
    let error = |img: &LdrImage| {
        img.pixels
            .iter()
            .zip(&truth.pixels)
            .map(|(a, b)| f64::from(a[0].abs_diff(b[0])))
            .sum::<f64>()
            / img.pixels.len() as f64
    };
    let bilinear = r.render(ctx, cfg(Upscaler::Bilinear, 0.0), (128, 128));
    let edge = r.render(ctx, UpscaleConfig::default(), (128, 128));
    dump(&truth, "disc_full_resolution.png");
    dump(&bilinear, "disc50_bilinear.png");
    dump(&edge, "disc50_edge_adaptive.png");
    let (eb, ee) = (error(&bilinear), error(&edge));
    println!("50 % disc: mean abs error bilinear {eb:.3}, edge-adaptive {ee:.3}");
    assert!(ee <= eb, "edge-adaptive {ee} vs bilinear {eb}");
    let (lo, hi) = ((0.15f32 * 255.0).floor(), (0.85f32 * 255.0).ceil());
    assert!(overshoot(&edge, lo, hi) <= 0.0, "values left {lo}..={hi}");
    // Supersampled (200 %) disc against the full-resolution render.
    let mut r = rig(ctx, &disc_and_lines(256), wgpu::TextureFormat::Rgba8Unorm);
    let ss = r.render(ctx, UpscaleConfig::default(), (128, 128));
    dump(&ss, "disc200_supersampled.png");
    let es = error(&ss);
    println!("200 % disc: mean abs error {es:.3}");
    assert!(es < eb, "supersampled {es} vs 50 % bilinear {eb}");
}
