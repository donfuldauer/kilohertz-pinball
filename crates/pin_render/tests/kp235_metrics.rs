//! #532 KP-235 image-quality metrics, GPU-free (item 9, R12 (a)): the
//! analytic tests showing that SSIM and the stair-step width can fail, and
//! property tests of the numeric helpers.

mod kp235_quality;

use kp235_quality::*;
use proptest::prelude::*;

/// A textured test image (gradients and a disc), 64×48.
fn textured() -> Luma {
    Luma::from_fn(64, 48, |x, y| {
        let (fx, fy) = (x as f64, y as f64);
        let disc = if (fx - 30.0).hypot(fy - 20.0) < 12.0 {
            120.0
        } else {
            0.0
        };
        (40.0 + 2.0 * fx + 1.5 * fy + disc + 20.0 * (fx * 0.7).sin()).clamp(0.0, 255.0)
    })
}

/// Item 9: identical images score exactly 1.0 (and the index is symmetric).
#[test]
fn ssim_of_identical_images_is_one() {
    let a = textured();
    assert!((ssim(&a, &a) - 1.0).abs() < 1e-12, "{}", ssim(&a, &a));
    let flat = Luma::from_fn(20, 20, |_, _| 77.0);
    assert!((ssim(&flat, &flat) - 1.0).abs() < 1e-12);
}

/// Item 9: an image against a flat grey one of the same mean scores
/// clearly below 0.9 (the SSIM floor can fail).
#[test]
fn ssim_against_flat_grey_is_clearly_below_the_floor() {
    let a = textured();
    let mean = a.px.iter().sum::<f64>() / a.px.len() as f64;
    let grey = Luma::from_fn(a.width, a.height, |_, _| mean);
    let s = ssim(&a, &grey);
    assert!(s < 0.5, "SSIM {s}");
    assert!((s - ssim(&grey, &a)).abs() < 1e-12, "symmetric");
}

/// Item 9: the window is a normalised 11-tap Gaussian (σ 1.5), and SSIM
/// uses only windows fully inside (an image of exactly 11×11 has one).
#[test]
fn ssim_window_is_the_standard_gaussian() {
    let g = gaussian_taps();
    assert_eq!(g.len(), 11);
    assert!((g.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    assert!((g[4] / g[5] - (-1.0f64 / 4.5).exp()).abs() < 1e-12);
    assert_eq!(g[0], g[10]);
    // One window: SSIM of a single 11x11 window from the definition.
    let a = Luma::from_fn(11, 11, |x, y| (x * 7 + y * 3) as f64);
    let b = Luma::from_fn(11, 11, |x, y| (x * 5 + y * 4 + 9) as f64);
    let w = |i: usize, j: usize| g[i] * g[j];
    let (mut ma, mut mb) = (0.0, 0.0);
    for y in 0..11 {
        for x in 0..11 {
            ma += w(x, y) * a.at(x, y);
            mb += w(x, y) * b.at(x, y);
        }
    }
    let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
    for y in 0..11 {
        for x in 0..11 {
            va += w(x, y) * (a.at(x, y) - ma).powi(2);
            vb += w(x, y) * (b.at(x, y) - mb).powi(2);
            cov += w(x, y) * (a.at(x, y) - ma) * (b.at(x, y) - mb);
        }
    }
    let want = ((2.0 * ma * mb + SSIM_C1) * (2.0 * cov + SSIM_C2))
        / ((ma * ma + mb * mb + SSIM_C1) * (va + vb + SSIM_C2));
    assert!(
        (ssim(&a, &b) - want).abs() < 1e-9,
        "{} {want}",
        ssim(&a, &b)
    );
}

/// Item 9: Rec. 601 luma of the sRGB bytes.
#[test]
fn luma_is_rec601() {
    assert_eq!(luma601([255, 0, 0, 9]), 0.299 * 255.0);
    assert_eq!(luma601([0, 255, 0, 0]), 0.587 * 255.0);
    assert_eq!(luma601([0, 0, 255, 0]), 0.114 * 255.0);
    assert!((luma601([255, 255, 255, 0]) - 255.0).abs() < 1e-9);
}

/// Item 9: a synthetic diagonal edge rendered aliased at a third of the
/// size and nearest-neighbour upscaled by 3 shows stair-steps at least 3
/// output pixels wide against the exact (supersampled) edge; the exact edge
/// against itself shows none.
#[test]
fn nearest_neighbour_upscale_by_three_has_wide_stair_steps() {
    let size = 96;
    for slope in [0.15, 0.25, 0.3, 0.45] {
        let high = edge_image(size, 1.0, 30.0, slope, (20.0, 220.0), (16, 16));
        let low = edge_image(size, 1.0 / 3.0, 30.0, slope, (20.0, 220.0), (1, 1));
        let min = nearest_upscale(&low, 3);
        assert_eq!((min.width, min.height), (size, size));
        let r = Region {
            x0: 0,
            y0: 0,
            x1: size,
            y1: size,
        };
        let st = stair_step(&min, &high, r, Scan::Rows);
        assert!(st.lines > size / 2, "{slope}: {st:?}");
        assert!(st.width >= 3, "{slope}: {st:?}");
        let same = stair_step(&high, &high, r, Scan::Rows);
        assert_eq!(same.width, 0, "{slope}: {same:?}");
    }
}

/// Item 9: the plateau levels are the medians of the 10 % darkest and
/// brightest values of the region.
#[test]
fn plateaus_are_medians_of_the_extreme_tenths() {
    // 100 values 0..100: darkest tenth 0..10 (median 4.5), brightest
    // 90..100 (median 94.5).
    let img = Luma::from_fn(10, 10, |x, y| (y * 10 + x) as f64);
    let r = Region {
        x0: 0,
        y0: 0,
        x1: 10,
        y1: 10,
    };
    assert_eq!(plateaus(&img, r), (4.5, 94.5));
}

/// Item 9: crossings interpolate between pixel centres; none or several
/// skip the line.
#[test]
fn single_crossing_interpolates_and_skips() {
    assert_eq!(single_crossing(&[0.0, 0.0, 100.0, 100.0], 50.0), Some(1.5));
    assert_eq!(single_crossing(&[0.0, 0.0, 100.0, 100.0], 25.0), Some(1.25));
    assert_eq!(single_crossing(&[100.0, 40.0, 0.0], 50.0), Some(5.0 / 6.0));
    assert_eq!(single_crossing(&[0.0, 10.0], 50.0), None);
    assert_eq!(single_crossing(&[0.0, 100.0, 0.0], 50.0), None);
    assert_eq!(single_crossing(&[], 50.0), None);
}

/// Item 9: a stair-step is a flat Minimum run while High moves at least
/// 0.5 px; skipped lines break runs.
#[test]
fn widest_stair_step_counts_flat_runs_against_a_moving_reference() {
    let high: Vec<Option<f64>> = (0..10).map(|i| Some(i as f64 * 0.2)).collect();
    // Minimum steps by 1 px every 5 lines: flat runs of 5, High moves 0.8.
    let min: Vec<Option<f64>> = (0..10).map(|i| Some((i / 5) as f64)).collect();
    assert_eq!(widest_stair_step(&min, &high), 5);
    // Tracking High exactly: no stair-step.
    assert_eq!(widest_stair_step(&high, &high), 0);
    // A gap breaks the run: runs of 2 and 2 with High moving 0.2: none.
    let mut gappy = min.clone();
    gappy[2] = None;
    gappy[7] = None;
    assert_eq!(widest_stair_step(&gappy, &high), 0);
    // High flat too: not a stair-step.
    let still = vec![Some(3.0); 10];
    assert_eq!(widest_stair_step(&still, &still), 0);
}

/// Item 9: the ball regions are four arcs, each crossed once per scan line
/// by a disc.
#[test]
fn ball_regions_cross_a_disc_once_per_line() {
    let disc = Luma::from_fn(120, 120, |x, y| {
        if (x as f64 + 0.5 - 60.0).hypot(y as f64 + 0.5 - 58.0) < 30.0 {
            200.0
        } else {
            30.0
        }
    });
    let regions = ball_regions((60.0, 58.0), 30.0, 120, 120);
    assert_eq!(regions.len(), 4);
    for (name, r, scan) in regions {
        let st = stair_step(&disc, &disc, r, scan);
        let lines = match scan {
            Scan::Rows => r.y1 - r.y0,
            Scan::Columns => r.x1 - r.x0,
        };
        assert_eq!(st.lines, lines, "{name}: {r:?}");
        assert_eq!(st.width, 0);
    }
    assert_eq!(Scan::across(0.1, 1.0), Scan::Rows);
    assert_eq!(Scan::across(1.0, 0.1), Scan::Columns);
    assert_eq!(
        Region::around((10.0, 10.0, 20.0, 20.0), 100, 100),
        Some(Region {
            x0: 2,
            y0: 2,
            x1: 28,
            y1: 28
        })
    );
    assert_eq!(Region::around((-50.0, 0.0, -20.0, 5.0), 100, 100), None);
}

fn arb_image() -> impl Strategy<Value = Luma> {
    (11usize..24, 11usize..24).prop_flat_map(|(w, h)| {
        prop::collection::vec(0.0f64..=255.0, w * h).prop_map(move |px| Luma {
            width: w,
            height: h,
            px,
        })
    })
}

proptest! {
    /// SSIM is symmetric, at most 1, at least -1, and 1 for a pair of
    /// identical images.
    #[test]
    fn ssim_is_bounded_and_symmetric((a, b) in arb_image().prop_flat_map(|a| {
        let (w, h) = (a.width, a.height);
        (Just(a), prop::collection::vec(0.0f64..=255.0, w * h).prop_map(move |px| Luma { width: w, height: h, px }))
    })) {
        let s = ssim(&a, &b);
        prop_assert!((-1.0 - 1e-9..=1.0 + 1e-9).contains(&s), "{}", s);
        prop_assert!((s - ssim(&b, &a)).abs() < 1e-9);
        prop_assert!((ssim(&a, &a) - 1.0).abs() < 1e-9);
    }

    /// A single crossing lies between the two centres it interpolates, and
    /// the values there straddle the level.
    #[test]
    fn crossing_lies_in_its_interval(line in prop::collection::vec(0.0f64..=255.0, 2..40), level in 1.0f64..254.0) {
        if let Some(p) = single_crossing(&line, level) {
            let k = p.floor() as usize;
            let k = k.min(line.len() - 2);
            prop_assert!(p >= k as f64 && p <= k as f64 + 1.0);
            prop_assert!((line[k] < level) != (line[k + 1] < level));
        }
    }

    /// The widest stair-step never exceeds the track length, and a track
    /// against itself has none.
    #[test]
    fn stair_step_bounds(t in prop::collection::vec(prop::option::of(-50.0f64..50.0), 0..60),
                         u in prop::collection::vec(prop::option::of(-50.0f64..50.0), 0..60)) {
        let n = t.len().min(u.len());
        let (t, u) = (&t[..n], &u[..n]);
        prop_assert!(widest_stair_step(t, u) <= n);
        prop_assert_eq!(widest_stair_step(t, t), 0);
    }

    /// Plateaus are ordered and inside the region's range.
    #[test]
    fn plateaus_are_ordered(img in arb_image()) {
        let r = Region { x0: 0, y0: 0, x1: img.width, y1: img.height };
        let (d, b) = plateaus(&img, r);
        let lo = img.px.iter().copied().fold(f64::MAX, f64::min);
        let hi = img.px.iter().copied().fold(f64::MIN, f64::max);
        prop_assert!(lo <= d && d <= b && b <= hi);
    }
}
