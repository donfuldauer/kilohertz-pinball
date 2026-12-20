//! GPU tests of the post-process AA pass on the shared lib-test context
//! (KP-234; lavapipe in CI). The chain runs with `PostConfig::neutral()`
//! (linear clamp tone map, no bloom or blur) on CPU-made HDR images, so
//! every expected value is analytic: an image's display value at a pixel is
//! the sRGB encoding of its linear value.

use super::super::super::{
    AaMode, HdrInput, LdrImage, PostChain, PostConfig, PostFrame, UpscaleConfig, Upscaler,
};
use crate::gpu::{GpuContext, shared_context_for_tests};
use crate::pbr::{HdrImage, PbrCamera};

const N: u32 = 64;
/// Linear radiance of the bright side (display ≈ 231).
const BRIGHT: f32 = 0.8;

const FORMATS: [wgpu::TextureFormat; 4] = [
    wgpu::TextureFormat::Rgba8Unorm,
    wgpu::TextureFormat::Rgba8UnormSrgb,
    wgpu::TextureFormat::Bgra8Unorm,
    wgpu::TextureFormat::Bgra8UnormSrgb,
];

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

fn srgb_encode(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn image(w: u32, h: u32, f: impl Fn(f32, f32) -> f32) -> HdrImage {
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let v = f(x as f32 + 0.5, y as f32 + 0.5);
            pixels.push([v, v, v, 1.0]);
        }
    }
    HdrImage {
        width: w,
        height: h,
        pixels,
    }
}

/// Whether the point is inside the test shape: right of a line 20° from
/// vertical through (24, 0), or inside a disc of radius 12 at (44, 40).
fn inside(x: f32, y: f32) -> bool {
    let slope = 20f32.to_radians().tan();
    let edge = x < 24.0 + slope * y;
    let disc = (x - 44.0).powi(2) + (y - 40.0).powi(2) < 144.0;
    edge || disc
}

/// The aliased scene: each pixel's centre decides (what rendering without
/// anti-aliasing produces).
fn aliased() -> HdrImage {
    image(N, N, |x, y| if inside(x, y) { BRIGHT } else { 0.0 })
}

/// Coverage of each pixel by the shape (16×16 samples).
fn coverage() -> Vec<f32> {
    let mut out = Vec::with_capacity((N * N) as usize);
    for y in 0..N {
        for x in 0..N {
            let mut n = 0;
            for sy in 0..16 {
                for sx in 0..16 {
                    let px = x as f32 + (sx as f32 + 0.5) / 16.0;
                    let py = y as f32 + (sy as f32 + 0.5) / 16.0;
                    n += u32::from(inside(px, py));
                }
            }
            out.push(n as f32 / 256.0);
        }
    }
    out
}

fn frame_render(
    ctx: &GpuContext,
    img: &HdrImage,
    aa: AaMode,
    format: wgpu::TextureFormat,
) -> (LdrImage, PostChain) {
    let mut chain = PostChain::new(ctx, img.width, img.height, format).unwrap();
    chain.set_config(PostConfig {
        aa,
        ..PostConfig::neutral()
    });
    let input = HdrInput::from_image(ctx, img).unwrap();
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let out = chain.render_to_ldr(ctx, &input.view, &frame).unwrap();
    (out, chain)
}

fn max_diff(a: &LdrImage, b: &LdrImage) -> u8 {
    a.pixels
        .iter()
        .zip(&b.pixels)
        .flat_map(|(p, q)| (0..3).map(move |c| p[c].abs_diff(q[c])))
        .max()
        .unwrap_or(0)
}

/// Requirement 2: an image without luma edges (flat areas and a gentle
/// ramp) passes through the PostAa pass byte-identically to Off on Unorm
/// outputs and within 1 LSB on sRGB outputs; `aa_passes` is 1 only for
/// PostAa.
#[test]
fn post_aa_passes_a_no_edge_image_through() {
    let Some(ctx) = shared_context_for_tests("post_aa_passes_a_no_edge_image_through") else {
        return;
    };
    // A diagonal ramp of 1/200 display value per pixel step (below the
    // edge threshold everywhere), flat at both ends.
    let img = image(N, N, |x, y| {
        let d = (0.1 + (x + y) / 200.0).min(0.6);
        let lin = if d <= 0.04045 {
            d / 12.92
        } else {
            ((d + 0.055) / 1.055).powf(2.4)
        };
        lin * 0.9
    });
    for format in FORMATS {
        let (off, chain) = frame_render(ctx, &img, AaMode::Off, format);
        assert_eq!(chain.stats().aa_passes, 0);
        let (aa, chain) = frame_render(ctx, &img, AaMode::PostAa, format);
        assert_eq!(chain.stats().aa_passes, 1, "{format:?}");
        let tol = u8::from(format.remove_srgb_suffix() != format);
        let d = max_diff(&off, &aa);
        assert!(d <= tol, "{format:?}: PostAa differs from Off by {d}");
        for mode in [AaMode::Msaa2, AaMode::Msaa4, AaMode::Msaa8] {
            let (m, chain) = frame_render(ctx, &img, mode, format);
            assert_eq!(chain.stats().aa_passes, 0, "{mode:?}");
            // MSAA works in the PBR pass: the post chain output is the
            // Off output.
            assert_eq!(m, off, "{mode:?} {format:?}");
        }
    }
}

/// Mean |display − reference| over the edge pixels (reference strictly
/// between the extremes) and the number of distinct intermediate values.
fn edge_metrics(out: &LdrImage, cov: &[f32]) -> (f64, usize) {
    let hi = 255.0 * srgb_encode(BRIGHT);
    let (mut err, mut n) = (0.0f64, 0u32);
    let mut values = std::collections::BTreeSet::new();
    for (p, &c) in out.pixels.iter().zip(cov) {
        if c > 0.0 && c < 1.0 {
            let want = 255.0 * srgb_encode(c * BRIGHT);
            err += f64::from((f32::from(p[1]) - want).abs());
            n += 1;
        }
        let v = f32::from(p[1]);
        if v > 2.0 && v < hi - 2.0 {
            values.insert(p[1]);
        }
    }
    (err / f64::from(n.max(1)), values.len())
}

/// Requirement 2 and acceptance criterion (a): on a hard slanted edge and a
/// disc, PostAa adds intermediate edge values, lowers the mean edge error
/// against the area-coverage reference below Off's, leaves pixels away from
/// edges (including the image border) equal within 1 LSB, adds no colour
/// fringes (grey stays grey), and all four output formats agree within
/// 1 LSB.
#[test]
fn post_aa_smooths_edges_and_keeps_flat_regions() {
    let Some(ctx) = shared_context_for_tests("post_aa_smooths_edges_and_keeps_flat_regions") else {
        return;
    };
    let img = aliased();
    let cov = coverage();
    let (off, _) = frame_render(ctx, &img, AaMode::Off, wgpu::TextureFormat::Rgba8Unorm);
    let (aa, chain) = frame_render(ctx, &img, AaMode::PostAa, wgpu::TextureFormat::Rgba8Unorm);
    assert_eq!(chain.stats().aa_passes, 1);
    let (e_off, v_off) = edge_metrics(&off, &cov);
    let (e_aa, v_aa) = edge_metrics(&aa, &cov);
    println!("Off: edge error {e_off:.2}, {v_off} values; PostAa: {e_aa:.2}, {v_aa} values");
    assert!(
        v_aa > v_off + 8,
        "PostAa intermediate values {v_aa} vs Off {v_off}"
    );
    assert!(
        e_aa < 0.8 * e_off,
        "PostAa edge error {e_aa} vs Off {e_off}"
    );
    // Flat: no shape boundary within 2 px.
    let flat = |x: u32, y: u32| {
        let mut any_in = false;
        let mut any_out = false;
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                let (px, py) = (x as i32 + dx, y as i32 + dy);
                let c = if px < 0 || py < 0 || px >= N as i32 || py >= N as i32 {
                    cov[(y * N + x) as usize]
                } else {
                    cov[(py as u32 * N + px as u32) as usize]
                };
                any_in |= c > 0.0;
                any_out |= c < 1.0;
            }
        }
        !(any_in && any_out)
    };
    let mut flat_px = 0;
    for y in 0..N {
        for x in 0..N {
            let p = aa.at(x, y);
            assert!(
                p[0] == p[1] && p[1] == p[2],
                "colour fringe at {x},{y}: {p:?}"
            );
            if flat(x, y) {
                flat_px += 1;
                let q = off.at(x, y);
                assert!(
                    (0..3).all(|c| p[c].abs_diff(q[c]) <= 1),
                    "flat pixel {x},{y}: {p:?} vs {q:?}"
                );
            }
        }
    }
    assert!(flat_px > (N * N / 2) as usize, "{flat_px} flat px");
    for format in &FORMATS[1..] {
        let (other, _) = frame_render(ctx, &img, AaMode::PostAa, *format);
        let d = max_diff(&aa, &other);
        assert!(d <= 1, "{format:?} differs from Rgba8Unorm by {d}");
    }
}

/// Requirement 2: PostAa runs before the render-scale resample (scene size
/// ≠ output size): one AA pass, then the upscaler. With the bilinear
/// upscaler and a larger output the result is the linear-light bilinear
/// upscale (clamp to edge) of the scene-size PostAa image within 1 LSB
/// (no upscaler pass is reported, as for Bilinear without AA); a smaller
/// output uses the area filter, as without AA. Flat
/// regions match Off at the same render scale within 1 LSB and the edge
/// gets more intermediate values. The HDR readback runs no AA pass.
#[test]
fn post_aa_runs_before_the_upscale() {
    let Some(ctx) = shared_context_for_tests("post_aa_runs_before_the_upscale") else {
        return;
    };
    let img = aliased();
    let cam = camera();
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let input = HdrInput::from_image(ctx, &img).unwrap();
    for (upscaler, sharpness, passes) in [
        (Upscaler::EdgeAdaptive, 0.25, 2),
        (Upscaler::EdgeAdaptive, 0.0, 1),
        (Upscaler::Bilinear, 0.0, 0),
    ] {
        let mut outs = Vec::new();
        for aa in [AaMode::Off, AaMode::PostAa] {
            let mut chain = PostChain::new(ctx, N, N, wgpu::TextureFormat::Rgba8Unorm).unwrap();
            chain.set_config(PostConfig {
                aa,
                ..PostConfig::neutral()
            });
            chain.set_upscale(UpscaleConfig {
                upscaler,
                sharpness,
            });
            let out = chain
                .render_upscaled_to_ldr(ctx, &input.view, &frame, (96, 96))
                .unwrap();
            let s = chain.stats();
            assert_eq!(s.aa_passes, u32::from(aa == AaMode::PostAa));
            if aa == AaMode::PostAa {
                assert_eq!(s.upscale_passes, passes, "{upscaler:?} {sharpness}");
            }
            outs.push(out);
        }
        let (off, aa) = (&outs[0], &outs[1]);
        // Top-right corner region is far from both shapes; bottom-left
        // corner is inside the half plane.
        for (x0, y0) in [(80u32, 0u32), (0, 80)] {
            let a = aa.region_mean(x0, y0, x0 + 16, y0 + 16);
            let o = off.region_mean(x0, y0, x0 + 16, y0 + 16);
            assert!((a[1] - o[1]).abs() <= 1.0, "{upscaler:?}: {a:?} vs {o:?}");
        }
        let distinct = |img: &LdrImage| {
            img.pixels
                .iter()
                .map(|p| p[1])
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        };
        assert!(
            distinct(aa) >= distinct(off),
            "{upscaler:?}: {} vs {}",
            distinct(aa),
            distinct(off)
        );
    }
    // Bilinear: exactly the bilinear upscale of the scene-size AA image.
    let (scene_aa, _) = frame_render(ctx, &img, AaMode::PostAa, wgpu::TextureFormat::Rgba8Unorm);
    let lin = |v: u8| {
        let d = f32::from(v) / 255.0;
        if d <= 0.04045 {
            d / 12.92
        } else {
            ((d + 0.055) / 1.055).powf(2.4)
        }
    };
    let px = |x: i32, y: i32| {
        lin(scene_aa.at(
            x.clamp(0, N as i32 - 1) as u32,
            y.clamp(0, N as i32 - 1) as u32,
        )[1])
    };
    let out_size = 128u32;
    let mut chain = PostChain::new(ctx, N, N, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    chain.set_config(PostConfig {
        aa: AaMode::PostAa,
        ..PostConfig::neutral()
    });
    chain.set_upscale(UpscaleConfig {
        upscaler: Upscaler::Bilinear,
        sharpness: 0.0,
    });
    let up = chain
        .render_upscaled_to_ldr(ctx, &input.view, &frame, (out_size, out_size))
        .unwrap();
    assert_eq!(
        (chain.stats().aa_passes, chain.stats().upscale_passes),
        (1, 0)
    );
    let scale = N as f32 / out_size as f32;
    for y in 0..out_size {
        for x in 0..out_size {
            let sx = (x as f32 + 0.5) * scale - 0.5;
            let sy = (y as f32 + 0.5) * scale - 0.5;
            let (bx, by) = (sx.floor(), sy.floor());
            let (fx, fy) = (sx - bx, sy - by);
            let (bx, by) = (bx as i32, by as i32);
            let top = px(bx, by) * (1.0 - fx) + px(bx + 1, by) * fx;
            let bottom = px(bx, by + 1) * (1.0 - fx) + px(bx + 1, by + 1) * fx;
            let want = srgb_encode(top * (1.0 - fy) + bottom * fy) * 255.0;
            let got = f32::from(up.at(x, y)[1]);
            assert!(
                (got - want).abs() <= 1.0,
                "bilinear {x},{y}: {got} vs {want}"
            );
        }
    }
    // A smaller output (supersampling): the area filter, one pass.
    chain
        .render_upscaled_to_ldr(ctx, &input.view, &frame, (40, 40))
        .unwrap();
    assert_eq!(
        (chain.stats().aa_passes, chain.stats().upscale_passes),
        (1, 1)
    );
    // The HDR readback stops before tone mapping: no AA pass.
    let mut chain = PostChain::new(ctx, N, N, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    chain.set_config(PostConfig {
        aa: AaMode::PostAa,
        ..PostConfig::neutral()
    });
    chain.render_to_hdr(ctx, &input.view, &frame).unwrap();
    assert_eq!(chain.stats().aa_passes, 0);
}
