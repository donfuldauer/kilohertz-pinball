//! #532 KP-235 independent spec tests, item 3 (a): the image-quality
//! metrics themselves (GPU-free), analytic first (R12 order) before they
//! judge any rendered frame in `spec_kp235_gpu.rs`.
//!
//! Requirement covered: "Measured: >=67 %, SSIM >= 0.90, stair-step <= 2"
//! (the measuring instruments). The metric code is the tester's own
//! (`spec_kp235_metrics/`), written to the brief's definitions.

#[path = "spec_kp235_metrics/mod.rs"]
mod metrics;

use metrics::{
    Luma, Region, Scan, ideal_edge, luma601, max_stair_step, nearest_upscale, ssim,
    stair_step_width, transpose,
};
use proptest::prelude::*;

/// Deterministic textured test image (smooth gradients plus fine detail).
fn texture(w: usize, h: usize) -> Luma {
    Luma::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f64, y as f64);
        128.0 + 60.0 * (fx * 0.31).sin() * (fy * 0.17).cos() + 30.0 * ((fx + 2.0 * fy) * 0.9).sin()
    })
}

/// Deterministic zero-mean pseudo-noise in `-1..1` (64-bit LCG; no
/// randomness source outside the test).
fn noise(n: usize, seed: u64) -> Vec<f64> {
    let mut s = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..n)
        .map(|_| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
        })
        .collect()
}

/// Measured (instrument): Rec. 601 luma of the 8-bit bytes.
#[test]
fn kp235_metric_luma_is_rec601_of_bytes() {
    assert_eq!(luma601([0, 0, 0, 255]), 0.0);
    assert!((luma601([255, 255, 255, 0]) - 255.0).abs() < 1e-9);
    assert!((luma601([100, 0, 0, 255]) - 29.9).abs() < 1e-9);
    assert!((luma601([0, 100, 0, 255]) - 58.7).abs() < 1e-9);
    assert!((luma601([0, 0, 100, 255]) - 11.4).abs() < 1e-9);
}

/// Measured (instrument): SSIM of identical images is 1.0, symmetric, of
/// an image against flat gray clearly below 0.9, and decreasing as noise
/// grows.
#[test]
fn kp235_metric_ssim_analytic() {
    let (w, h) = (96, 64);
    let a = texture(w, h);
    let same = ssim(&a, &a);
    assert!((same - 1.0).abs() < 1e-12, "identical: {same}");
    let gray = Luma::from_fn(w, h, |_, _| 128.0);
    let g = ssim(&a, &gray);
    assert!(g < 0.9, "against flat gray: {g}");
    assert_eq!(ssim(&a, &gray), ssim(&gray, &a), "symmetric");
    let nz = noise(w * h, 7);
    let mut last = same;
    for amp in [2.0, 8.0, 24.0, 64.0] {
        let b = Luma {
            width: w,
            height: h,
            values: a.values.iter().zip(&nz).map(|(v, n)| v + amp * n).collect(),
        };
        let s = ssim(&a, &b);
        assert_eq!(s, ssim(&b, &a), "symmetric at noise {amp}");
        assert!(s < last, "noise {amp}: {s} not below {last}");
        last = s;
    }
    assert!(last < 0.9, "strong noise still scores {last}");
}

/// Measured (instrument): only windows fully inside the image count (an
/// 11x11 image has exactly one window, the Gaussian-weighted whole image).
#[test]
fn kp235_metric_ssim_single_window() {
    let a = texture(11, 11);
    let b = Luma::from_fn(11, 11, |x, y| a.at(x, y) * 0.5 + 20.0);
    let s = ssim(&a, &b);
    assert!(s.is_finite() && s < 1.0 && s > -1.0, "{s}");
    // A constant offset outside the window cannot exist: changing a pixel
    // changes the score.
    let mut c = a.clone();
    c.values[0] += 50.0;
    assert!(ssim(&a, &c) < 1.0);
}

/// Measured (instrument): a 30 degree edge (closer to horizontal, scanned
/// by columns) nearest-neighbour upscaled by 3 shows stair-steps of at
/// least 3 output pixels; upscaled by 1.5 at most 2; the ideal
/// anti-aliased edge itself reports 0.
#[test]
fn kp235_metric_stair_step_synthetic_edges() {
    let slope = 30f64.to_radians().tan();
    let (ow, oh) = (192usize, 144usize);
    let (dark, bright) = (20.0, 220.0);
    let y0_out = 20.0;
    let reference = ideal_edge(ow, oh, y0_out, slope, dark, bright);
    let region = Region {
        x0: 8,
        y0: 0,
        x1: ow - 8,
        y1: oh,
    };
    // Ideal edge against itself: no stair-step.
    let (w_ideal, valid) = stair_step_width(&reference, &reference, region, Scan::Columns);
    assert!(valid > 100, "only {valid} usable scan lines");
    assert_eq!(w_ideal, 0, "ideal edge");
    for (factor, src_w, src_h, check) in [
        (3.0, ow / 3, oh / 3, 3usize),
        (1.5, ow * 2 / 3, oh * 2 / 3, 2usize),
    ] {
        let src = ideal_edge(src_w, src_h, y0_out / factor, slope, dark, bright);
        let up = nearest_upscale(&src, ow, oh);
        let (w, valid) = stair_step_width(&up, &reference, region, Scan::Columns);
        println!("[kp235 metric] nearest x{factor}: stair-step {w} ({valid} lines)");
        assert!(valid > 100, "x{factor}: only {valid} usable scan lines");
        if factor == 3.0 {
            assert!(w >= check, "x3 nearest must show >= 3 px steps, got {w}");
        } else {
            assert!(w <= check, "x1.5 nearest must stay <= 2 px, got {w}");
        }
    }
}

/// Measured (instrument): the same checks on a near-vertical edge scanned
/// by rows (the transposed images).
#[test]
fn kp235_metric_stair_step_rows() {
    let slope = 25f64.to_radians().tan();
    let (ow, oh) = (192usize, 144usize);
    let reference = transpose(&ideal_edge(ow, oh, 15.0, slope, 30.0, 200.0));
    let src = transpose(&ideal_edge(ow / 3, oh / 3, 5.0, slope, 30.0, 200.0));
    let up = nearest_upscale(&src, oh, ow);
    let region = Region {
        x0: 0,
        y0: 8,
        x1: oh,
        y1: ow - 8,
    };
    let (w0, valid) = stair_step_width(&reference, &reference, region, Scan::Rows);
    assert!(valid > 100, "{valid}");
    assert_eq!(w0, 0);
    let (w, _) = stair_step_width(&up, &reference, region, Scan::Rows);
    assert!(w >= 3, "rows: x3 nearest gives {w}");
}

/// Measured (instrument): the run rules on hand-made tracks: a skipped
/// line breaks a run; the reference must move at least 0.5 px.
#[test]
fn kp235_metric_stair_step_track_rules() {
    let s = |v: &[f64]| v.iter().map(|x| Some(*x)).collect::<Vec<_>>();
    // Flat test track over 4 lines while the reference moves 0.6: width 4.
    assert_eq!(
        max_stair_step(
            &s(&[1.0, 1.1, 1.0, 1.15, 3.0]),
            &s(&[0.0, 0.2, 0.4, 0.6, 0.8])
        ),
        4
    );
    // The reference moves only 0.45: no stair-step.
    assert_eq!(
        max_stair_step(&s(&[1.0, 1.0, 1.0, 1.0]), &s(&[0.0, 0.15, 0.3, 0.45])),
        0
    );
    // A skipped line splits the run (2 + 1).
    let t = vec![Some(1.0), Some(1.0), None, Some(1.0), Some(1.0)];
    let r = s(&[0.0, 0.6, 1.2, 1.8, 2.4]);
    assert_eq!(max_stair_step(&t, &r), 2);
    // Tracking test track: 0.
    assert_eq!(
        max_stair_step(&s(&[0.0, 0.3, 0.6, 0.9]), &s(&[0.0, 0.3, 0.6, 0.9])),
        0
    );
}

fn luma_pair() -> impl Strategy<Value = (Luma, Luma)> {
    (11usize..20, 11usize..20).prop_flat_map(|(w, h)| {
        (
            proptest::collection::vec(0.0f64..=255.0, w * h),
            proptest::collection::vec(0.0f64..=255.0, w * h),
        )
            .prop_map(move |(a, b)| {
                (
                    Luma {
                        width: w,
                        height: h,
                        values: a,
                    },
                    Luma {
                        width: w,
                        height: h,
                        values: b,
                    },
                )
            })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Measured (instrument), property: SSIM is symmetric, at most 1,
    /// at least -1, and exactly 1 for identical images.
    #[test]
    fn kp235_metric_ssim_properties((a, b) in luma_pair()) {
        let ab = ssim(&a, &b);
        let ba = ssim(&b, &a);
        prop_assert_eq!(ab, ba);
        prop_assert!(ab <= 1.0 + 1e-9, "{}", ab);
        prop_assert!(ab >= -1.0 - 1e-9, "{}", ab);
        let aa = ssim(&a, &a);
        prop_assert!((aa - 1.0).abs() < 1e-9, "{}", aa);
    }

    /// Measured (instrument), property: an image compared with itself
    /// never shows a stair-step, for any straight edge.
    #[test]
    fn kp235_metric_identical_edge_has_no_steps(
        deg in -40.0f64..40.0,
        y0 in 20.0f64..40.0,
    ) {
        let img = ideal_edge(96, 96, y0, deg.to_radians().tan(), 10.0, 240.0);
        let region = Region { x0: 0, y0: 0, x1: 96, y1: 96 };
        let (w, _) = stair_step_width(&img, &img, region, Scan::Columns);
        prop_assert_eq!(w, 0);
    }
}

/// A shallow straight edge (bright below `y0 + slope · x`) rendered with
/// the standard 4-sample rotated-grid MSAA pattern (coverage in quarters),
/// or with exact coverage when `msaa4` is false, through a compressive
/// display curve `c ↦ c / (c + 0.25) · 1.25` (a stand-in for tone mapping
/// plus sRGB encoding), on a 0..=255 scale.
fn shaded_edge(width: usize, height: usize, y0: f64, slope: f64, msaa4: bool) -> Luma {
    const SAMPLES: [(f64, f64); 4] = [
        (0.375, 0.125),
        (0.875, 0.375),
        (0.125, 0.625),
        (0.625, 0.875),
    ];
    let exact = ideal_edge(width, height, y0, slope, 0.0, 1.0);
    Luma::from_fn(width, height, |x, y| {
        let c = if msaa4 {
            SAMPLES
                .iter()
                .filter(|(sx, sy)| y as f64 + sy > y0 + slope * (x as f64 + sx))
                .count() as f64
                / 4.0
        } else {
            exact.at(x, y)
        };
        20.0 + 200.0 * (c / (c + 0.25) * 1.25)
    })
}

/// Measured (instrument): the brief's stair-step definition does not
/// punish a smooth edge for the reference's own sampling. An edge with
/// exact coverage scores at most 2 px against an MSAA 4x reference of the
/// same edge (coverage in quarters, uneven crossing jumps), both through a
/// compressive display curve, while the reference against itself scores 0.
/// So a well anti-aliased Minimum frame can pass against a High frame.
#[test]
fn kp235_metric_smooth_edge_passes_against_msaa_reference() {
    let slope = 5f64.to_radians().tan();
    let (w, h) = (256usize, 64usize);
    let reference = shaded_edge(w, h, 20.0, slope, true);
    let smooth = shaded_edge(w, h, 20.0, slope, false);
    let region = Region {
        x0: 0,
        y0: 0,
        x1: w,
        y1: h,
    };
    let (width, valid) = stair_step_width(&smooth, &reference, region, Scan::Columns);
    let (self_width, _) = stair_step_width(&reference, &reference, region, Scan::Columns);
    println!("[kp235 metric] exact-coverage edge vs MSAA 4x reference: {width} px ({valid} lines)");
    assert!(valid > 200, "{valid}");
    assert_eq!(self_width, 0);
    assert!(width <= 2, "a smooth edge must pass, got {width}");
}
