//! Independent spec tests for issue #132 (KP-051): font sheets read from bytes
//! (SPEC Subphase 4.6 "Bitmap DMD fonts ... real assets replace placeholders", D32) and the six
//! hand-tuned 8x16 glyphs.
//!
//! Written from the brief alone (black box). Sheet format: `cw = w + 1`, `ch = h + 1`; cell `i`
//! (0..=95) at column `i % 16`, row `i / 16`, top-left pixel `(1 + col * cw, 1 + row * ch)`;
//! cells 0..=94 are code points 32 + i, cell 95 is the fallback; gap pixels are ignored.
#![allow(clippy::needless_range_loop)]

use pin_assetgen::art::{ColorType, Image, font_sheet};
use pin_assetgen::fonts::{BitmapFont, FONT_5X7, FONT_8X16, FontSheetError, sheet_size};
use proptest::prelude::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

fn bitmap(g: &pin_assetgen::fonts::Glyph) -> Vec<bool> {
    let mut v = Vec::new();
    for y in 0..g.height() {
        for x in 0..g.width() {
            v.push(g.pixel(x, y));
        }
    }
    v
}

fn glyph_bits(font: &BitmapFont, c: char) -> Vec<bool> {
    bitmap(
        &font
            .glyph(c)
            .unwrap_or_else(|| panic!("glyph {c:?} missing")),
    )
}

fn fallback_bits(font: &BitmapFont) -> Vec<bool> {
    bitmap(&font.fallback())
}

/// Asserts two fonts are identical on every glyph 32..=126, the fallback and the geometry.
fn assert_same_font(a: &BitmapFont, b: &BitmapFont, what: &str) {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()), "{what}");
    assert_eq!(a.name(), b.name(), "{what}: name");
    for code in 32u32..=126 {
        let c = char::from_u32(code).unwrap();
        assert_eq!(glyph_bits(a, c), glyph_bits(b, c), "{what}: glyph {c:?}");
    }
    assert_eq!(fallback_bits(a), fallback_bits(b), "{what}: fallback");
}

fn layouts() -> [(&'static str, &'static BitmapFont); 2] {
    [("5x7", FONT_5X7), ("8x16", FONT_8X16)]
}

/// Top-left pixel of sheet cell `i` for `layout`.
fn cell_origin(layout: &BitmapFont, i: u32) -> (u32, u32) {
    let (cw, ch) = (layout.width() + 1, layout.height() + 1);
    (1 + (i % 16) * cw, 1 + (i / 16) * ch)
}

fn sheet_data(layout: &BitmapFont) -> (u32, u32, Vec<u8>) {
    let img = font_sheet(layout);
    assert_eq!(img.color, ColorType::Gray);
    (img.width, img.height, img.data)
}

fn parse(layout: &BitmapFont, w: u32, h: u32, px: &[u8]) -> BitmapFont {
    BitmapFont::from_sheet_gray(layout, w, h, px).expect("sheet parses")
}

/// A solid `w x h` block written into cell `i`.
fn fill_cell(layout: &BitmapFont, w: u32, px: &mut [u8], i: u32, value: u8) {
    let (x0, y0) = cell_origin(layout, i);
    for y in 0..layout.height() {
        for x in 0..layout.width() {
            px[((y0 + y) * w + x0 + x) as usize] = value;
        }
    }
}

// ---------------------------------------------------------------------------------------
// Sheet size and round trips (SPEC 4.6, D32)
// ---------------------------------------------------------------------------------------

#[test]
fn spec_4_6_sheet_size_values() {
    assert_eq!(sheet_size(FONT_5X7), (97, 49));
    assert_eq!(sheet_size(FONT_8X16), (145, 103));
    for (name, f) in layouts() {
        let img = font_sheet(f);
        assert_eq!((img.width, img.height), sheet_size(f), "{name}");
        assert_eq!(img.data.len(), (img.width * img.height) as usize, "{name}");
    }
}

#[test]
fn spec_4_6_d32_round_trip_gray_equals_builtin() {
    for (name, f) in layouts() {
        let (w, h, px) = sheet_data(f);
        let parsed = parse(f, w, h, &px);
        assert_same_font(&parsed, f, &format!("{name} gray round trip"));
    }
}

#[test]
fn spec_4_6_d32_round_trip_png_equals_builtin() {
    for (name, f) in layouts() {
        let png = font_sheet(f).to_png().expect("png encodes");
        assert!(png.len() <= 262_144, "{name}: sheet PNG within the cap");
        let parsed = BitmapFont::from_sheet_png(f, &png).expect("png sheet parses");
        assert_same_font(&parsed, f, &format!("{name} png round trip"));
    }
}

#[test]
fn spec_4_6_d32_rgb_and_rgba_pngs_use_luma_and_alpha() {
    for (name, f) in layouts() {
        let (w, h, px) = sheet_data(f);
        // RGB: grey expanded to three channels.
        let rgb = Image {
            width: w,
            height: h,
            color: ColorType::Rgb,
            data: px.iter().flat_map(|&v| [v, v, v]).collect(),
        };
        let parsed = BitmapFont::from_sheet_png(f, &rgb.to_png().unwrap()).expect("rgb sheet");
        assert_same_font(&parsed, f, &format!("{name} rgb"));
        // RGBA, opaque: same.
        let rgba = Image {
            width: w,
            height: h,
            color: ColorType::Rgba,
            data: px.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        };
        let parsed = BitmapFont::from_sheet_png(f, &rgba.to_png().unwrap()).expect("rgba sheet");
        assert_same_font(&parsed, f, &format!("{name} rgba opaque"));
        // RGBA, lit pixels transparent: nothing is lit -> Blank.
        let clear = Image {
            width: w,
            height: h,
            color: ColorType::Rgba,
            data: px.iter().flat_map(|&v| [v, v, v, 127]).collect(),
        };
        assert_eq!(
            BitmapFont::from_sheet_png(f, &clear.to_png().unwrap()).unwrap_err(),
            FontSheetError::Blank,
            "{name}: alpha 127 is unlit"
        );
        // RGBA: alpha 128 is lit.
        let half = Image {
            width: w,
            height: h,
            color: ColorType::Rgba,
            data: px.iter().flat_map(|&v| [v, v, v, 128]).collect(),
        };
        let parsed = BitmapFont::from_sheet_png(f, &half.to_png().unwrap()).expect("alpha 128");
        assert_same_font(&parsed, f, &format!("{name} alpha 128"));
    }
}

#[test]
fn spec_4_6_changing_one_cell_changes_exactly_that_glyph() {
    for (name, f) in layouts() {
        let (w, h, base) = sheet_data(f);
        // Cell 'Z' (code 90 -> cell 58), 'A' (33), the space cell (0) and the fallback cell (95).
        for cell in [0u32, 1, 33, 58, 94, 95] {
            let mut px = base.clone();
            fill_cell(f, w, &mut px, cell, 255);
            let parsed = parse(f, w, h, &px);
            let solid = vec![true; (f.width() * f.height()) as usize];
            for code in 32u32..=126 {
                let c = char::from_u32(code).unwrap();
                let expect = if code - 32 == cell {
                    solid.clone()
                } else {
                    glyph_bits(f, c)
                };
                assert_eq!(
                    glyph_bits(&parsed, c),
                    expect,
                    "{name} cell {cell} glyph {c:?}"
                );
            }
            let fb = if cell == 95 {
                solid.clone()
            } else {
                fallback_bits(f)
            };
            assert_eq!(fallback_bits(&parsed), fb, "{name} cell {cell} fallback");
        }
    }
}

#[test]
fn spec_4_6_gap_pixels_are_ignored() {
    for (name, f) in layouts() {
        let (w, h, base) = sheet_data(f);
        let (cw, ch) = (f.width() + 1, f.height() + 1);
        let mut px = base.clone();
        let mut toggled = 0usize;
        for y in 0..h {
            for x in 0..w {
                let in_gap = x % cw == 0 || y % ch == 0;
                if in_gap {
                    px[(y * w + x) as usize] = 255;
                    toggled += 1;
                }
            }
        }
        assert!(toggled > 0);
        let parsed = parse(f, w, h, &px);
        assert_same_font(&parsed, f, &format!("{name} gap lit"));
        // Also: gap values at the threshold edge.
        for gap_value in [0u8, 1, 127, 128, 254] {
            let mut px = base.clone();
            for y in 0..h {
                for x in 0..w {
                    if x % cw == 0 || y % ch == 0 {
                        px[(y * w + x) as usize] = gap_value;
                    }
                }
            }
            assert_same_font(&parse(f, w, h, &px), f, &format!("{name} gap {gap_value}"));
        }
    }
}

#[test]
fn spec_4_6_threshold_127_unlit_128_lit() {
    for (name, f) in layouts() {
        let (w, h, _) = sheet_data(f);
        // Cell for '!' (code 33 -> cell 1) filled with `v`; the other cell 'A' stays lit.
        for (v, lit) in [
            (0u8, false),
            (127, false),
            (128, true),
            (200, true),
            (255, true),
        ] {
            let mut px = vec![0u8; (w * h) as usize];
            fill_cell(f, w, &mut px, 33 - 32, v);
            fill_cell(f, w, &mut px, 65 - 32, 255); // keep the sheet non-blank
            let parsed = parse(f, w, h, &px);
            let bits = glyph_bits(&parsed, '!');
            assert!(
                bits.iter().all(|&b| b == lit),
                "{name}: gray {v} should be lit={lit}"
            );
            assert!(glyph_bits(&parsed, 'A').iter().all(|&b| b));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Errors (never panics)
// ---------------------------------------------------------------------------------------

#[test]
fn spec_4_6_error_variants() {
    for (name, f) in layouts() {
        let (w, h) = sheet_size(f);
        let good = vec![255u8; (w * h) as usize];
        // Wrong dimensions.
        for (bw, bh) in [(w - 1, h), (w, h - 1), (w + 1, h), (h, w), (0, 0), (1, 1)] {
            if (bw, bh) == (w, h) {
                continue;
            }
            let px = vec![255u8; (bw as usize) * (bh as usize)];
            let e = BitmapFont::from_sheet_gray(f, bw, bh, &px).unwrap_err();
            assert_eq!(
                e,
                FontSheetError::Size {
                    expected: (w, h),
                    got: (bw, bh)
                },
                "{name} {bw}x{bh}"
            );
        }
        // Wrong buffer length.
        let e = BitmapFont::from_sheet_gray(f, w, h, &good[..good.len() - 1]).unwrap_err();
        assert_eq!(
            e,
            FontSheetError::Pixels {
                expected: (w * h) as usize,
                got: good.len() - 1
            },
            "{name}"
        );
        let mut long = good.clone();
        long.push(0);
        let e = BitmapFont::from_sheet_gray(f, w, h, &long).unwrap_err();
        assert!(matches!(e, FontSheetError::Pixels { .. }), "{name}: {e:?}");
        let e = BitmapFont::from_sheet_gray(f, w, h, &[]).unwrap_err();
        assert!(matches!(e, FontSheetError::Pixels { .. }), "{name}: {e:?}");
        // All zero is Blank (also 127, which is unlit).
        for v in [0u8, 127] {
            let e = BitmapFont::from_sheet_gray(f, w, h, &vec![v; (w * h) as usize]).unwrap_err();
            assert_eq!(e, FontSheetError::Blank, "{name} all {v}");
        }
        // Display is non-empty for every variant.
        for e in [
            FontSheetError::TooLarge,
            FontSheetError::Png("x".into()),
            FontSheetError::Size {
                expected: (1, 2),
                got: (3, 4),
            },
            FontSheetError::Pixels {
                expected: 1,
                got: 2,
            },
            FontSheetError::Blank,
        ] {
            assert!(!e.to_string().is_empty());
            let _: &dyn std::error::Error = &e;
            assert_eq!(e.clone(), e);
        }
    }
}

#[test]
fn spec_4_6_png_errors() {
    let f = FONT_5X7;
    // Over-long PNG input.
    let big = vec![0u8; 262_145];
    assert_eq!(
        BitmapFont::from_sheet_png(f, &big).unwrap_err(),
        FontSheetError::TooLarge
    );
    // Exactly at the cap is not TooLarge (it is garbage, so a Png error).
    let at_cap = vec![0u8; 262_144];
    assert!(matches!(
        BitmapFont::from_sheet_png(f, &at_cap).unwrap_err(),
        FontSheetError::Png(_)
    ));
    // Non-PNG bytes.
    for bytes in [&b""[..], b"not a png", b"\x89PNG\r\n\x1a\n", &[0xffu8; 64]] {
        assert!(
            matches!(
                BitmapFont::from_sheet_png(f, bytes).unwrap_err(),
                FontSheetError::Png(_)
            ),
            "{bytes:?}"
        );
    }
    // A valid PNG of the wrong dimensions.
    let wrong = Image::new(10, 10, ColorType::Gray);
    let mut wrong = wrong;
    wrong.data.fill(255);
    let r = BitmapFont::from_sheet_png(f, &wrong.to_png().unwrap());
    assert!(r.is_err(), "wrong-size png is rejected");
    // The 8x16 sheet against the 5x7 layout is the wrong size too.
    let other = font_sheet(FONT_8X16).to_png().unwrap();
    assert!(BitmapFont::from_sheet_png(FONT_5X7, &other).is_err());
    assert!(
        BitmapFont::from_sheet_png(FONT_8X16, &font_sheet(FONT_5X7).to_png().unwrap()).is_err()
    );
    // A blank sheet of the right size is Blank.
    let blank = Image::new(97, 49, ColorType::Gray);
    assert_eq!(
        BitmapFont::from_sheet_png(f, &blank.to_png().unwrap()).unwrap_err(),
        FontSheetError::Blank
    );
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
    out
}

/// A PNG whose IHDR claims `w x h` (8-bit gray) with a tiny, truncated IDAT.
fn crafted_png(w: u32, h: u32, with_idat: bool) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    png.extend(chunk(b"IHDR", &ihdr));
    if with_idat {
        // zlib: header, one stored empty block, adler.
        png.extend(chunk(
            b"IDAT",
            &[
                0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01,
            ],
        ));
    }
    png.extend(chunk(b"IEND", &[]));
    png
}

#[test]
fn spec_4_6_huge_ihdr_is_rejected_quickly() {
    for (w, h) in [
        (60_000u32, 60_000u32),
        (u32::MAX, u32::MAX),
        (1 << 30, 1),
        (97, 1 << 30),
    ] {
        for idat in [false, true] {
            for layout in [FONT_5X7, FONT_8X16] {
                let r = BitmapFont::from_sheet_png(layout, &crafted_png(w, h, idat));
                assert!(r.is_err(), "{w}x{h} idat={idat} must be rejected");
            }
        }
    }
    // The right size with no pixel data is also an error, not a panic.
    assert!(BitmapFont::from_sheet_png(FONT_5X7, &crafted_png(97, 49, true)).is_err());
    assert!(BitmapFont::from_sheet_png(FONT_5X7, &crafted_png(97, 49, false)).is_err());
}

#[test]
fn spec_4_6_gray_never_panics_on_odd_sizes() {
    for (name, f) in layouts() {
        for (w, h) in [
            (0u32, 0u32),
            (u32::MAX, u32::MAX),
            (u32::MAX, 1),
            (1, u32::MAX),
            (1 << 20, 1 << 20),
        ] {
            let e = BitmapFont::from_sheet_gray(f, w, h, &[1, 2, 3]);
            assert!(e.is_err(), "{name} {w}x{h}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// Bounded random-bytes runs (R11)
// ---------------------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig { cases: 2500, ..ProptestConfig::default() })]

    #[test]
    fn spec_4_6_r11_png_arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
        for f in [FONT_5X7, FONT_8X16] {
            match BitmapFont::from_sheet_png(f, &bytes) {
                Ok(font) => prop_assert_eq!((font.width(), font.height()), (f.width(), f.height())),
                Err(e) => prop_assert!(!e.to_string().is_empty()),
            }
        }
    }

    #[test]
    fn spec_4_6_r11_png_with_signature_prefix_never_panics(tail in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend(tail);
        for f in [FONT_5X7, FONT_8X16] {
            let _ = BitmapFont::from_sheet_png(f, &bytes);
        }
    }

    #[test]
    fn spec_4_6_r11_png_mutations_of_a_valid_sheet_never_panic(
        which in 0usize..2,
        flips in proptest::collection::vec((any::<usize>(), 0u8..8), 0..12),
        trunc in proptest::option::of(any::<usize>()),
        ext in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let f = [FONT_5X7, FONT_8X16][which];
        let mut png = font_sheet(f).to_png().unwrap();
        for (pos, bit) in flips {
            let i = pos % png.len();
            png[i] ^= 1 << bit;
        }
        if let Some(t) = trunc {
            let n = t % (png.len() + 1);
            png.truncate(n);
        }
        png.extend(ext);
        if let Ok(font) = BitmapFont::from_sheet_png(f, &png) {
            prop_assert_eq!((font.width(), font.height()), (f.width(), f.height()));
        }
    }

    #[test]
    fn spec_4_6_r11_gray_arbitrary_dimensions_and_bytes_never_panic(
        w in 0u32..300,
        h in 0u32..300,
        px in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        for f in [FONT_5X7, FONT_8X16] {
            let r = BitmapFont::from_sheet_gray(f, w, h, &px);
            if (w, h) != sheet_size(f) {
                prop_assert!(r.is_err());
            }
            if px.len() != (w as usize) * (h as usize) {
                prop_assert!(r.is_err());
            }
        }
    }

    #[test]
    fn spec_4_6_r11_gray_right_size_random_pixels_is_ok_or_blank(seed in any::<u64>(), density in 0u8..=255) {
        for f in [FONT_5X7, FONT_8X16] {
            let (w, h) = sheet_size(f);
            let mut s = seed | 1;
            let px: Vec<u8> = (0..w * h)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    if (s & 0xff) as u8 <= density { (s >> 8) as u8 } else { 0 }
                })
                .collect();
            match BitmapFont::from_sheet_gray(f, w, h, &px) {
                Ok(font) => {
                    prop_assert_eq!((font.width(), font.height()), (f.width(), f.height()));
                    // Any lit pixel in a cell shows up in the parsed font.
                    let lit_cells = (0..96u32).any(|i| {
                        let (x0, y0) = cell_origin(f, i);
                        (0..f.height()).any(|y| (0..f.width()).any(|x| px[((y0 + y) * w + x0 + x) as usize] >= 128))
                    });
                    prop_assert!(lit_cells || px.iter().any(|&v| v >= 128));
                }
                Err(e) => prop_assert_eq!(e, FontSheetError::Blank),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// The six hand-tuned 8x16 glyphs (SPEC 4.6, D32)
// ---------------------------------------------------------------------------------------

const TUNED: [char; 6] = ['#', '*', '@', 'M', 'N', 'W'];

/// The old derivation: rows 1..=14 hold the 5x7 glyph with each source row `r` on rows
/// `1 + 2r` and `2 + 2r`; each source column `x` is drawn at columns `x + 1` and `x + 2`.
fn derived(c: char) -> Vec<bool> {
    let src = FONT_5X7.glyph(c).expect("5x7 glyph");
    let mut out = vec![false; 8 * 16];
    for r in 0..7u32 {
        for x in 0..5u32 {
            if src.pixel(x, r) {
                for dy in [1 + 2 * r, 2 + 2 * r] {
                    for dx in [x + 1, x + 2] {
                        out[(dy * 8 + dx) as usize] = true;
                    }
                }
            }
        }
    }
    out
}

fn px16(c: char) -> impl Fn(u32, u32) -> bool {
    let g = FONT_8X16.glyph(c).unwrap();
    move |x, y| g.pixel(x, y)
}

#[test]
fn spec_4_6_8x16_other_89_glyphs_equal_the_derivation() {
    let mut checked = 0;
    for code in 32u32..=126 {
        let c = char::from_u32(code).unwrap();
        if TUNED.contains(&c) {
            continue;
        }
        assert_eq!(glyph_bits(FONT_8X16, c), derived(c), "glyph {c:?}");
        checked += 1;
    }
    assert_eq!(checked, 89);
}

#[test]
fn spec_4_6_tuned_glyphs_are_non_blank_in_cell_and_differ_from_derivation() {
    for c in TUNED {
        let g = FONT_8X16.glyph(c).unwrap();
        assert_eq!((g.width(), g.height()), (8, 16));
        assert!(!g.is_blank(), "{c:?} blank");
        assert!(bitmap(&g).iter().any(|&b| b));
        assert_ne!(
            glyph_bits(FONT_8X16, c),
            derived(c),
            "{c:?} still the old derivation"
        );
        // Out-of-cell reads are unlit (no panic).
        assert!(!g.pixel(8, 0) && !g.pixel(0, 16) && !g.pixel(100, 100));
    }
}

#[test]
fn spec_4_6_tuned_glyphs_are_distinct_from_everything_else() {
    let fb = fallback_bits(FONT_8X16);
    for c in TUNED {
        let bits = glyph_bits(FONT_8X16, c);
        assert_ne!(bits, fb, "{c:?} equals the fallback");
        for code in 32u32..=126 {
            let o = char::from_u32(code).unwrap();
            if o != c {
                assert_ne!(bits, glyph_bits(FONT_8X16, o), "{c:?} equals {o:?}");
            }
        }
    }
}

#[test]
fn spec_4_6_tuned_glyph_symmetries() {
    for c in ['M', 'W', '#', '*'] {
        let p = px16(c);
        for y in 0..16 {
            for x in 0..8 {
                assert_eq!(p(x, y), p(7 - x, y), "{c:?} mirror at ({x},{y})");
            }
        }
    }
    let p = px16('N');
    for y in 0..16 {
        for x in 0..8 {
            assert_eq!(p(x, y), p(7 - x, 15 - y), "N 180 rotation at ({x},{y})");
        }
    }
}

#[test]
fn spec_4_6_m_n_w_have_two_pixel_stems_on_both_sides() {
    for c in ['M', 'N', 'W'] {
        let p = px16(c);
        let left = (0..16).filter(|&y| p(0, y) && p(1, y)).count();
        let right = (0..16).filter(|&y| p(6, y) && p(7, y)).count();
        assert!(left >= 10, "{c:?}: left stem rows {left}");
        assert!(right >= 10, "{c:?}: right stem rows {right}");
    }
}

#[test]
fn spec_4_6_5x7_font_is_unchanged() {
    // Pre-change rows (data of the shipped 5x7 font, top row first, bit 4 leftmost).
    let expect: [(char, [u8; 7]); 4] = [
        (
            'A',
            [
                0b01110, 0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001,
            ],
        ),
        (
            'I',
            [
                0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
            ],
        ),
        (
            '0',
            [
                0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
            ],
        ),
        (
            '!',
            [
                0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
            ],
        ),
    ];
    for (c, rows) in expect {
        let g = FONT_5X7.glyph(c).unwrap();
        assert_eq!((g.width(), g.height()), (5, 7));
        for (y, row) in rows.iter().enumerate() {
            for x in 0..5u32 {
                let want = row & (1 << (4 - x)) != 0;
                assert_eq!(g.pixel(x, y as u32), want, "5x7 {c:?} ({x},{y})");
            }
        }
    }
}

#[test]
fn spec_4_6_font_sheet_of_5x7_is_a_stable_round_trip() {
    // `font_sheet(FONT_5X7)` bytes are exactly what the built-in 5x7 glyphs draw: lit = 255.
    let (w, h, px) = sheet_data(FONT_5X7);
    let f = FONT_5X7;
    assert_eq!((w, h), (97, 49));
    for i in 0..95u32 {
        let c = char::from_u32(32 + i).unwrap();
        let (x0, y0) = cell_origin(f, i);
        for y in 0..7 {
            for x in 0..5 {
                let v = px[((y0 + y) * w + x0 + x) as usize];
                assert!(v == 0 || v == 255);
                assert_eq!(v == 255, f.glyph(c).unwrap().pixel(x, y), "{c:?}");
            }
        }
    }
    // Gaps are dark.
    for x in 0..w {
        assert_eq!(px[x as usize], 0);
    }
}

#[test]
fn spec_4_6_8x16_sheet_carries_the_tuned_glyphs() {
    let (w, h, px) = sheet_data(FONT_8X16);
    let parsed = parse(FONT_8X16, w, h, &px);
    for c in TUNED {
        assert_eq!(glyph_bits(&parsed, c), glyph_bits(FONT_8X16, c));
        assert_ne!(glyph_bits(&parsed, c), derived(c));
    }
}
