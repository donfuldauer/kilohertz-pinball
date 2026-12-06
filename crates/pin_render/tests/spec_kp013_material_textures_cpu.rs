//! #93 KP-013 independent spec tests (CPU, GPU-free): the linear-light mip
//! chain generator `pin_render::pbr::generate_mips` (REQ-VIS-003, docs/SPEC.md
//! §7.4; REQ-CAB-002, §7.3, art surfaces are minified on screen). Black-box
//! and analytic only: the references (sRGB EOTF/OETF from the standard) are
//! written here, never taken from the implementation.

#![allow(clippy::needless_range_loop)]
use pin_render::pbr::{MipLevel, generate_mips};
use proptest::prelude::*;

/// sRGB EOTF of a byte (standard piecewise curve).
fn eotf(b: f64) -> f64 {
    let c = b / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB OETF to a byte value (unrounded, 0..=255).
fn oetf(l: f64) -> f64 {
    let l = l.clamp(0.0, 1.0);
    let c = if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    c * 255.0
}

fn expected_chain(w: u32, h: u32) -> Vec<(u32, u32)> {
    let mut v = vec![(w, h)];
    let (mut cw, mut ch) = (w, h);
    while cw > 1 || ch > 1 {
        cw = (cw / 2).max(1);
        ch = (ch / 2).max(1);
        v.push((cw, ch));
    }
    v
}

fn assert_shape(levels: &[MipLevel], w: u32, h: u32) {
    let want = expected_chain(w, h);
    let max_side = w.max(h);
    assert_eq!(
        want.len() as u32,
        max_side.ilog2() + 1,
        "reference chain length is floor(log2(max))+1"
    );
    assert_eq!(levels.len(), want.len(), "{w}x{h}: level count");
    for (i, (l, (ew, eh))) in levels.iter().zip(&want).enumerate() {
        assert_eq!((l.width, l.height), (*ew, *eh), "{w}x{h}: level {i} size");
        assert_eq!(
            l.rgba8.len(),
            (*ew as usize) * (*eh as usize) * 4,
            "{w}x{h}: level {i} byte length"
        );
    }
}

fn pattern(w: u32, h: u32) -> Vec<u8> {
    (0..w * h * 4).map(|i| (i * 37 + 11) as u8).collect()
}

/// REQ-VIS-003: chain shape (level count floor(log2(max))+1, each side
/// max(1, parent/2), byte lengths, level 0 is the input) for both modes.
#[test]
fn req_vis_003_mip_chain_shape() {
    for (w, h) in [
        (1, 1),
        (2, 2),
        (4, 4),
        (5, 3),
        (8, 1),
        (1, 8),
        (256, 256),
        (7, 13),
        (3, 1),
    ] {
        let img = pattern(w, h);
        for srgb in [false, true] {
            let levels = generate_mips(&img, w, h, srgb).expect("valid image");
            assert_shape(&levels, w, h);
            assert_eq!(levels[0].rgba8, img, "{w}x{h}: level 0 equals the input");
        }
    }
}

/// REQ-VIS-003: a 2x2 image reduces to a 1x1 level whose value is the mean
/// (srgb = false: rounded per-channel mean; srgb = true: RGB mean in linear
/// light re-encoded, +-1 byte; alpha averaged as a value in both modes).
#[test]
fn req_vis_003_two_by_two_exact_values() {
    let cases: [[u8; 16]; 4] = [
        [
            255, 64, 32, 255, 32, 200, 64, 128, 64, 64, 255, 0, 240, 240, 240, 100,
        ],
        [
            0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255,
        ],
        [
            10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160,
        ],
        [1, 2, 3, 4, 1, 2, 3, 4, 1, 2, 3, 4, 1, 2, 3, 4],
    ];
    for img in cases {
        for srgb in [false, true] {
            let levels = generate_mips(&img, 2, 2, srgb).expect("valid");
            assert_eq!(levels.len(), 2);
            assert_eq!((levels[1].width, levels[1].height), (1, 1));
            let got = &levels[1].rgba8;
            assert_eq!(got.len(), 4);
            for c in 0..4 {
                let vals: Vec<f64> = (0..4).map(|t| f64::from(img[t * 4 + c])).collect();
                let (want, tol) = if c < 3 && srgb {
                    let m = vals.iter().map(|v| eotf(*v)).sum::<f64>() / 4.0;
                    (oetf(m), 1.0 + 1e-9)
                } else {
                    // Ties may round either way.
                    (vals.iter().sum::<f64>() / 4.0, 0.5 + 1e-9)
                };
                assert!(
                    (f64::from(got[c]) - want).abs() <= tol,
                    "srgb={srgb} channel {c}: got {} want {want}",
                    got[c]
                );
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// REQ-VIS-003: random 2x2 images reduce to the analytic mean in both
    /// modes (same references as the fixed cases).
    #[test]
    fn req_vis_003_two_by_two_random(img in proptest::collection::vec(any::<u8>(), 16), srgb in any::<bool>()) {
        let levels = generate_mips(&img, 2, 2, srgb).expect("valid");
        let got = &levels[1].rgba8;
        for c in 0..4 {
            let vals: Vec<f64> = (0..4).map(|t| f64::from(img[t * 4 + c])).collect();
            let (want, tol) = if c < 3 && srgb {
                (oetf(vals.iter().map(|v| eotf(*v)).sum::<f64>() / 4.0), 1.0 + 1e-9)
            } else {
                (vals.iter().sum::<f64>() / 4.0, 0.5 + 1e-9)
            };
            prop_assert!((f64::from(got[c]) - want).abs() <= tol, "c={} got {} want {}", c, got[c], want);
        }
    }

    /// REQ-VIS-003: a constant image stays constant (within 1 byte) at every
    /// level, any size, any colour, both modes.
    #[test]
    fn req_vis_003_constant_stays_constant(
        w in 1u32..=64, h in 1u32..=64, col in any::<[u8; 4]>(), srgb in any::<bool>()
    ) {
        let img: Vec<u8> = (0..w * h).flat_map(|_| col).collect();
        let levels = generate_mips(&img, w, h, srgb).expect("valid");
        assert_shape(&levels, w, h);
        for (i, l) in levels.iter().enumerate() {
            for px in l.rgba8.chunks_exact(4) {
                for c in 0..4 {
                    prop_assert!(
                        (i32::from(px[c]) - i32::from(col[c])).abs() <= 1,
                        "level {} channel {}: {} vs {}", i, c, px[c], col[c]
                    );
                }
            }
        }
    }

    /// REQ-VIS-003 / R11: bounded random sizes, lengths and bytes never
    /// panic; Ok only for valid input and then with a consistent chain.
    #[test]
    fn r11_random_input_never_panics(
        w in 0u32..=64, h in 0u32..=64, extra in -20i64..=20,
        bytes in proptest::collection::vec(any::<u8>(), 0..=64 * 64 * 4 + 32),
        srgb in any::<bool>()
    ) {
        let exact = (w as usize) * (h as usize) * 4;
        let want_len = (exact as i64 + extra).clamp(0, bytes.len() as i64) as usize;
        let slice = &bytes[..want_len.min(bytes.len())];
        match generate_mips(slice, w, h, srgb) {
            Ok(levels) => {
                prop_assert!(w > 0 && h > 0 && slice.len() == exact);
                assert_shape(&levels, w, h);
            }
            Err(_) => {
                prop_assert!(w == 0 || h == 0 || slice.len() != exact);
            }
        }
    }
}

/// REQ-VIS-003 acceptance 3 (linear-light mips): a 1-pixel RGB checker of 0
/// and 255 reduces to decoded 0.5 +- 0.005 (byte about 188, not 127) with
/// srgb = true and to byte 127 or 128 with srgb = false. Every even size
/// 2..=64 (square and rectangular) plus 100, 128 and 256.
#[test]
fn req_vis_003_checker_averages_in_linear_light() {
    let mut sizes: Vec<(u32, u32)> = Vec::new();
    for s in (2..=64).step_by(2) {
        sizes.push((s, s));
    }
    sizes.extend([
        (100, 100),
        (128, 128),
        (256, 256),
        (2, 64),
        (64, 2),
        (6, 10),
    ]);
    for (w, h) in sizes {
        let mut img = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                img.extend_from_slice(&[v, v, v, 255]);
            }
        }
        for srgb in [true, false] {
            let levels = generate_mips(&img, w, h, srgb).expect("valid");
            assert_shape(&levels, w, h);
            for level in [&levels[1], levels.last().unwrap()] {
                for px in level.rgba8.chunks_exact(4) {
                    for c in 0..3 {
                        if srgb {
                            let d = eotf(f64::from(px[c]));
                            assert!(
                                (d - 0.5).abs() <= 0.005,
                                "{w}x{h}: decoded {d} (byte {}) not 0.5",
                                px[c]
                            );
                            assert_ne!(px[c], 127, "{w}x{h}: gamma-space average (127)");
                        } else {
                            assert!(px[c] == 127 || px[c] == 128, "{w}x{h}: byte {}", px[c]);
                        }
                    }
                    assert_eq!(px[3], 255, "opaque alpha stays opaque");
                }
            }
        }
    }
}

/// R11: invalid images return Err and never panic: zero sides, wrong
/// lengths (short and long), sides above 16384, and overflow-sized claims.
#[test]
fn r11_invalid_images_are_errors() {
    let ok4 = vec![0u8; 16];
    assert!(generate_mips(&[], 0, 0, true).is_err());
    assert!(generate_mips(&[], 0, 4, true).is_err());
    assert!(generate_mips(&[], 4, 0, false).is_err());
    assert!(generate_mips(&ok4, 0, 2, true).is_err());
    assert!(generate_mips(&ok4, 2, 0, true).is_err());
    // Too short / too long.
    for srgb in [false, true] {
        assert!(generate_mips(&ok4[..15], 2, 2, srgb).is_err(), "short");
        assert!(generate_mips(&ok4[..0], 2, 2, srgb).is_err(), "empty");
        let long = vec![0u8; 17];
        assert!(generate_mips(&long, 2, 2, srgb).is_err(), "long");
        let long = vec![0u8; 20];
        assert!(generate_mips(&long, 2, 2, srgb).is_err(), "long by a texel");
    }
    // Sides above 16384, with a correct byte length.
    let wide = vec![0u8; 16385 * 4];
    assert!(generate_mips(&wide, 16385, 1, true).is_err());
    assert!(generate_mips(&wide, 1, 16385, false).is_err());
    // Above-limit claims with no data must not allocate or panic.
    assert!(generate_mips(&[], 16385, 16385, true).is_err());
    assert!(generate_mips(&[], u32::MAX, u32::MAX, true).is_err());
    assert!(generate_mips(&ok4, u32::MAX, 1, false).is_err());
    assert!(generate_mips(&ok4, 1, u32::MAX, false).is_err());
    assert!(generate_mips(&ok4, 16384, 16384, true).is_err());
}

/// REQ-VIS-003 / R11: the largest permitted side (16384) is accepted and
/// yields a 15-level chain.
#[test]
fn req_vis_003_max_side_is_accepted() {
    let img = vec![200u8; 16384 * 4];
    let levels = generate_mips(&img, 16384, 1, true).expect("16384x1 is valid");
    assert_shape(&levels, 16384, 1);
    assert_eq!(levels.len(), 15);
}
