//! Post anti-aliasing (`AaMode::PostAa`) on a real adapter (gpu-tests; skips
//! without an adapter unless `PIN_REQUIRE_GPU=1`).
//!
//! Analytic pixel assertions first: CPU-made HDR images through the post
//! chain with a linear tone curve, so the display value of a pixel is its
//! input. A hard (point-sampled) diagonal edge is compared with its exact
//! area coverage; one-pixel strokes are compared with themselves. Images
//! for the visual checklist go to `<target dir>/tmp/post_fxaa/`.
#![cfg(feature = "gpu-tests")]

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::{HdrImage, PbrCamera};
use pin_render::post::{AaMode, HdrInput, LdrImage, PostChain, PostConfig, PostFrame};
use std::sync::OnceLock;

fn ctx() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("post_fxaa_gpu"))
        .as_ref()
}

const N: u32 = 128;

/// Stair-step error of FXAA over the hard edge, at most this fraction of
/// the unfiltered error (root mean square against the displayed exact
/// coverage).
const EDGE_ERROR_FACTOR: f64 = 0.6;
/// Thin strokes keep at least this fraction of their luma variance.
const STROKE_VARIANCE_KEPT: f64 = 0.85;

fn save(name: &str, img: &LdrImage) {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("post_fxaa");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.png"));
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

fn image(f: impl Fn(u32, u32) -> f32) -> HdrImage {
    let mut pixels = Vec::with_capacity((N * N) as usize);
    for y in 0..N {
        for x in 0..N {
            let v = f(x, y);
            pixels.push([v, v, v, 1.0]);
        }
    }
    HdrImage {
        width: N,
        height: N,
        pixels,
    }
}

/// The chain's display image of `img` with `aa` (linear tone curve, no
/// bloom, no blur: every other stage is the identity).
fn run(ctx: &GpuContext, img: &HdrImage, aa: AaMode) -> LdrImage {
    let mut chain =
        PostChain::new(ctx, N, N, pin_render::gpu::wgpu::TextureFormat::Rgba8Unorm).unwrap();
    chain.set_config(PostConfig {
        aa,
        ..PostConfig::neutral()
    });
    let input = HdrInput::from_image(ctx, img).unwrap();
    let cam = PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        0.5,
        1.0,
        0.1,
        10.0,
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

/// Display value (0..1) of pixel (x, y), green channel.
fn value(img: &LdrImage, x: u32, y: u32) -> f64 {
    f64::from(img.at(x, y)[1]) / 255.0
}

/// A half-plane `y < slope · x + c` (white) over black: exact area
/// coverage of each pixel (16×16 samples) and the point-sampled image.
fn edge(slope: f64, c: f64) -> (Vec<f64>, HdrImage) {
    let inside = |x: f64, y: f64| y < slope * x + c;
    let mut cover = Vec::with_capacity((N * N) as usize);
    for y in 0..N {
        for x in 0..N {
            let mut n = 0;
            for j in 0..16 {
                for i in 0..16 {
                    let sx = f64::from(x) + (f64::from(i) + 0.5) / 16.0;
                    let sy = f64::from(y) + (f64::from(j) + 0.5) / 16.0;
                    n += u32::from(inside(sx, sy));
                }
            }
            cover.push(f64::from(n) / 256.0);
        }
    }
    let img = image(|x, y| {
        if inside(f64::from(x) + 0.5, f64::from(y) + 0.5) {
            1.0
        } else {
            0.0
        }
    });
    (cover, img)
}

/// The sRGB display value (0..1) of linear value `c`.
fn srgb_encode(c: f64) -> f64 {
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Root mean square of (display value − display value of the exact
/// coverage) over the pixels within two pixels of the edge (away from the
/// image border), and the number of those pixels with an intermediate
/// value (neither black nor white). The reference is the area coverage in
/// linear light, displayed: what PostAa's linear-light blend and an MSAA
/// resolve aim at.
fn edge_error(img: &LdrImage, cover: &[f64], slope: f64, c: f64) -> (f64, usize) {
    let mut sum = 0.0;
    let mut n = 0.0;
    let mut levels = 0;
    let norm = (1.0 + slope * slope).sqrt();
    for y in 4..N - 4 {
        for x in 4..N - 4 {
            let d = ((f64::from(y) + 0.5) - slope * (f64::from(x) + 0.5) - c).abs() / norm;
            if d > 2.0 {
                continue;
            }
            let v = value(img, x, y);
            let e = v - srgb_encode(cover[(y * N + x) as usize]);
            sum += e * e;
            n += 1.0;
            let byte = img.at(x, y)[1];
            if byte > 0 && byte < 255 {
                levels += 1;
            }
        }
    }
    ((sum / n).sqrt(), levels)
}

/// Luma variance of the display image over the interior.
fn variance(img: &LdrImage) -> f64 {
    let (mut s, mut s2, mut n) = (0.0, 0.0, 0.0);
    for y in 2..N - 2 {
        for x in 2..N - 2 {
            let v = value(img, x, y);
            s += v;
            s2 += v * v;
            n += 1.0;
        }
    }
    s2 / n - (s / n) * (s / n)
}

/// Post anti-aliasing smooths stair-stepped geometric edges: over a sweep
/// of edge slopes, the error of a point-sampled edge against its exact
/// area coverage drops to at most `EDGE_ERROR_FACTOR` of the unfiltered
/// error and at least every other column along the edge gets an
/// intermediate value. An axis-aligned
/// edge (no stairs) and a flat image pass unchanged.
#[test]
fn post_aa_reduces_stair_steps_on_diagonal_edges() {
    let Some(ctx) = ctx() else {
        return;
    };
    for slope in [0.125, 0.2, 0.3333, 0.6] {
        let c = 30.37;
        let (cover, img) = edge(slope, c);
        let off = run(ctx, &img, AaMode::Off);
        let fxaa = run(ctx, &img, AaMode::PostAa);
        let (e_off, l_off) = edge_error(&off, &cover, slope, c);
        let (e_aa, l_aa) = edge_error(&fxaa, &cover, slope, c);
        println!(
            "slope {slope}: stair-step RMS error {e_off:.4} -> {e_aa:.4} (ratio {:.3}), \
             intermediate pixels {l_off} -> {l_aa}",
            e_aa / e_off
        );
        if slope == 0.2 {
            save("edge_off", &off);
            save("edge_fxaa", &fxaa);
        }
        assert_eq!(l_off, 0, "the unfiltered edge is hard");
        assert!(
            e_aa <= EDGE_ERROR_FACTOR * e_off,
            "slope {slope}: {e_aa} vs {e_off}"
        );
        assert!(
            l_aa >= (N as usize - 8) / 2,
            "slope {slope}: {l_aa} intermediate pixels"
        );
    }
    // No stairs: a vertical edge and a flat grey are unchanged.
    let vertical = image(|x, _| if x < 50 { 0.8 } else { 0.05 });
    let grey = image(|_, _| 0.18);
    for img in [vertical, grey] {
        assert_eq!(run(ctx, &img, AaMode::PostAa), run(ctx, &img, AaMode::Off));
    }
}

/// Fine detail stays sharp: one-pixel strokes in a text-like pattern
/// (horizontal, vertical and two-pixel strokes forming letter shapes)
/// keep at least `STROKE_VARIANCE_KEPT` of their luma variance, and the
/// centre of every long one-pixel stroke stays above 0.8.
#[test]
fn post_aa_keeps_thin_strokes_sharp() {
    let Some(ctx) = ctx() else {
        return;
    };
    // Glyph-like cells of 8×10 pixels: an "E", an "H" and an "L" shape of
    // one-pixel strokes, and a two-pixel "I".
    let stroke = |x: u32, y: u32| -> bool {
        let (cx, cy) = (x % 12, y % 14);
        let glyph = (x / 12 + y / 14) % 4;
        if !(1..9).contains(&cx) || !(1..11).contains(&cy) {
            return false;
        }
        match glyph {
            0 => cx == 1 || cy == 1 || cy == 5 || cy == 10,
            1 => cx == 1 || cx == 8 || cy == 5,
            2 => cx == 1 || cy == 10,
            _ => cx == 4 || cx == 5,
        }
    };
    let img = image(|x, y| if stroke(x, y) { 0.9 } else { 0.02 });
    let off = run(ctx, &img, AaMode::Off);
    let fxaa = run(ctx, &img, AaMode::PostAa);
    save("strokes_off", &off);
    save("strokes_fxaa", &fxaa);
    let (v_off, v_aa) = (variance(&off), variance(&fxaa));
    println!(
        "thin strokes: luma variance {v_off:.5} -> {v_aa:.5} (kept {:.1} %)",
        100.0 * v_aa / v_off
    );
    assert!(v_aa >= STROKE_VARIANCE_KEPT * v_off, "{v_aa} vs {v_off}");
    // The middle of each long stroke (x % 12 == 1, rows 3..9 of a cell).
    let mut worst = 1.0f64;
    for y in 2..N - 2 {
        for x in 2..N - 2 {
            let (cx, cy) = (x % 12, y % 14);
            if cx == 1 && (3..9).contains(&cy) && stroke(x, y) {
                worst = worst.min(value(&fxaa, x, y) / value(&off, x, y));
            }
        }
    }
    println!(
        "thin strokes: darkest long-stroke centre keeps {:.1} %",
        100.0 * worst
    );
    assert!(worst >= 0.8, "{worst}");
}

/// The mode only adds the filter pass: one PBR sample, and switching it
/// on and off again at runtime restores the unfiltered image exactly.
#[test]
fn post_aa_mode_switches_cleanly() {
    let Some(ctx) = ctx() else {
        return;
    };
    assert_eq!(AaMode::PostAa.samples(), 1);
    let (_, img) = edge(0.2, 30.37);
    let mut chain = PostChain::new(
        ctx,
        N,
        N,
        pin_render::gpu::wgpu::TextureFormat::Rgba8UnormSrgb,
    )
    .unwrap();
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let cam = PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        0.5,
        1.0,
        0.1,
        10.0,
    );
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let mut render = |aa| {
        chain.set_config(PostConfig {
            aa,
            ..PostConfig::neutral()
        });
        chain.render_to_ldr(ctx, &input.view, &frame).unwrap()
    };
    let a = render(AaMode::Off);
    let b = render(AaMode::PostAa);
    let c = render(AaMode::Off);
    assert_eq!(a, c);
    assert_ne!(a, b);
    // On an sRGB target the filter decodes before the hardware encodes:
    // pixels away from the edge keep their exact bytes.
    assert_eq!(a.at(5, 120), b.at(5, 120));
    assert_eq!(a.at(120, 5), b.at(120, 5));
}
