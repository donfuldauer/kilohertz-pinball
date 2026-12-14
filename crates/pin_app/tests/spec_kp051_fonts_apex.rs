//! Independent spec tests for issue #132 (KP-051), GPU-free: the app loads the DMD / LCD
//! font sheets from the bundle (SPEC Subphase 4.6, D32; Subphase 5.3) and derives the persist
//! key names from the table manifest.
//!
//! Written from the brief alone (black box): `pin_app::orchestrator::{load_display_fonts,
//! persist_key_names}`. A malformed or missing sheet falls back to the built-in font with
//! exactly one warning and never panics (R11, bounded random bytes).

use pin_assetgen::art::{ColorType, Image, font_sheet};
use pin_assetgen::fonts::{BitmapFont, FONT_5X7, FONT_8X16};
use pin_assetgen::{AssetKind, KitEntry, KitManifest, TableMeta};
use pin_core::schema::table::TableManifest;
use pin_render::displays::DisplayFonts;
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

use pin_app::orchestrator::{load_display_fonts, persist_key_names};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

fn bits(font: &BitmapFont, c: char) -> Vec<bool> {
    let g = font.glyph(c).unwrap();
    let mut v = Vec::new();
    for y in 0..g.height() {
        for x in 0..g.width() {
            v.push(g.pixel(x, y));
        }
    }
    v
}

fn same_font(a: &BitmapFont, b: &BitmapFont) -> bool {
    (a.width(), a.height()) == (b.width(), b.height())
        && (32u32..=126).all(|c| {
            let c = char::from_u32(c).unwrap();
            bits(a, c) == bits(b, c)
        })
        && {
            let (fa, fb) = (a.fallback(), b.fallback());
            (0..fa.height()).all(|y| (0..fa.width()).all(|x| fa.pixel(x, y) == fb.pixel(x, y)))
        }
}

/// A sheet PNG of `layout` whose `ch` cell is a solid block.
fn sheet_png_with_solid(layout: &BitmapFont, ch: char) -> Vec<u8> {
    let mut img = font_sheet(layout);
    let (cw, chh) = (layout.width() + 1, layout.height() + 1);
    let i = u32::from(ch) - 32;
    let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * chh);
    for y in 0..layout.height() {
        for x in 0..layout.width() {
            img.data[((y0 + y) * img.width + x0 + x) as usize] = 255;
        }
    }
    img.to_png().unwrap()
}

fn assets_toml(entries: &[(&str, &str)]) -> String {
    let manifest = KitManifest {
        entries: entries
            .iter()
            .map(|(id, path)| KitEntry {
                id: (*id).into(),
                path: (*path).into(),
                kind: AssetKind::Font,
                sha256_or_hash: "0".repeat(64),
            })
            .collect(),
    };
    manifest.to_toml(&TableMeta {
        title: "T".into(),
        palette: vec![],
        seed: 0,
    })
}

/// An in-memory bundle: path -> bytes. Reads of other paths fail.
fn bundle(files: &[(&str, Vec<u8>)]) -> BTreeMap<String, Vec<u8>> {
    files
        .iter()
        .map(|(p, b)| ((*p).to_owned(), b.clone()))
        .collect()
}

fn load(files: &BTreeMap<String, Vec<u8>>) -> (DisplayFonts, Vec<String>) {
    let mut warnings = Vec::new();
    let fonts = load_display_fonts(
        |path: &str| {
            files
                .get(path)
                .cloned()
                .ok_or_else(|| format!("{path}: not found"))
        },
        &mut warnings,
    );
    (fonts, warnings)
}

// ---------------------------------------------------------------------------------------
// (i) assets.toml ids, (ii) conventional paths
// ---------------------------------------------------------------------------------------

#[test]
fn spec_4_6_d32_assets_toml_ids_select_the_sheet_paths() {
    let files = bundle(&[
        (
            "assets.toml",
            assets_toml(&[
                ("font_dmd_5x7", "custom/five.png"),
                ("font_dmd_8x16", "custom/sixteen.png"),
            ])
            .into_bytes(),
        ),
        ("custom/five.png", sheet_png_with_solid(FONT_5X7, 'Q')),
        ("custom/sixteen.png", sheet_png_with_solid(FONT_8X16, 'W')),
        // Decoys at the conventional paths must not be used when the ids say otherwise.
        ("fonts/dmd_5x7.png", sheet_png_with_solid(FONT_5X7, 'A')),
        ("fonts/dmd_8x16.png", sheet_png_with_solid(FONT_8X16, 'A')),
    ]);
    let (fonts, warnings) = load(&files);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!same_font(fonts.font_5x7(), FONT_5X7));
    assert!(
        bits(fonts.font_5x7(), 'Q').iter().all(|&b| b),
        "solid Q from the bundle"
    );
    assert_eq!(
        bits(fonts.font_5x7(), 'A'),
        bits(FONT_5X7, 'A'),
        "decoy not used"
    );
    assert!(
        bits(fonts.font_8x16(), 'W').iter().all(|&b| b),
        "solid W from the bundle"
    );
    assert_eq!(bits(fonts.font_8x16(), 'A'), bits(FONT_8X16, 'A'));
}

#[test]
fn spec_4_6_d32_conventional_paths_without_assets_toml() {
    let files = bundle(&[
        ("fonts/dmd_5x7.png", sheet_png_with_solid(FONT_5X7, 'Q')),
        ("fonts/dmd_8x16.png", sheet_png_with_solid(FONT_8X16, 'W')),
    ]);
    let (fonts, warnings) = load(&files);
    assert!(
        warnings.is_empty(),
        "no manifest is not a warning: {warnings:?}"
    );
    assert!(bits(fonts.font_5x7(), 'Q').iter().all(|&b| b));
    assert!(bits(fonts.font_8x16(), 'W').iter().all(|&b| b));
    // The kit's own sheets round trip to the built-in fonts.
    let files = bundle(&[
        ("fonts/dmd_5x7.png", font_sheet(FONT_5X7).to_png().unwrap()),
        (
            "fonts/dmd_8x16.png",
            font_sheet(FONT_8X16).to_png().unwrap(),
        ),
    ]);
    let (fonts, warnings) = load(&files);
    assert!(warnings.is_empty());
    assert!(same_font(fonts.font_5x7(), FONT_5X7));
    assert!(same_font(fonts.font_8x16(), FONT_8X16));
}

#[test]
fn spec_4_6_d32_manifest_without_font_ids_uses_conventional_paths() {
    let files = bundle(&[
        ("assets.toml", assets_toml(&[]).into_bytes()),
        ("fonts/dmd_5x7.png", sheet_png_with_solid(FONT_5X7, 'Q')),
        ("fonts/dmd_8x16.png", sheet_png_with_solid(FONT_8X16, 'W')),
    ]);
    let (fonts, warnings) = load(&files);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(bits(fonts.font_5x7(), 'Q').iter().all(|&b| b));
    assert!(bits(fonts.font_8x16(), 'W').iter().all(|&b| b));
}

// ---------------------------------------------------------------------------------------
// (iii) missing / malformed sheets
// ---------------------------------------------------------------------------------------

#[test]
fn spec_4_6_d32_missing_sheet_falls_back_with_one_warning_and_other_sheet_loads() {
    // 5x7 missing, 8x16 present.
    let files = bundle(&[("fonts/dmd_8x16.png", sheet_png_with_solid(FONT_8X16, 'W'))]);
    let (fonts, warnings) = load(&files);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(same_font(fonts.font_5x7(), FONT_5X7));
    assert!(bits(fonts.font_8x16(), 'W').iter().all(|&b| b));
    // 8x16 missing, 5x7 present.
    let files = bundle(&[("fonts/dmd_5x7.png", sheet_png_with_solid(FONT_5X7, 'Q'))]);
    let (fonts, warnings) = load(&files);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(same_font(fonts.font_8x16(), FONT_8X16));
    assert!(bits(fonts.font_5x7(), 'Q').iter().all(|&b| b));
    // Both missing: built-in fonts, no panic.
    let (fonts, warnings) = load(&bundle(&[]));
    assert!(same_font(fonts.font_5x7(), FONT_5X7));
    assert!(same_font(fonts.font_8x16(), FONT_8X16));
    assert!(warnings.len() <= 2);
}

#[test]
fn spec_4_6_d32_wrong_size_and_blank_sheets_fall_back_with_one_warning() {
    let mut wrong = Image::new(10, 10, ColorType::Gray);
    wrong.data.fill(255);
    let blank = Image::new(97, 49, ColorType::Gray);
    let bad: [Vec<u8>; 4] = [
        wrong.to_png().unwrap(),
        blank.to_png().unwrap(),
        font_sheet(FONT_8X16).to_png().unwrap(), // the other font's sheet
        b"not a png".to_vec(),
    ];
    for b in bad {
        let files = bundle(&[
            ("fonts/dmd_5x7.png", b),
            ("fonts/dmd_8x16.png", sheet_png_with_solid(FONT_8X16, 'W')),
        ]);
        let (fonts, warnings) = load(&files);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(same_font(fonts.font_5x7(), FONT_5X7));
        assert!(bits(fonts.font_8x16(), 'W').iter().all(|&b| b));
    }
}

#[test]
fn spec_4_6_d32_bad_assets_toml_falls_back_to_conventional_paths_without_panic() {
    for toml in [
        &b""[..],
        b"not = [valid",
        b"\xff\xfe\x00",
        b"schema_version = 99",
    ] {
        let files = bundle(&[
            ("assets.toml", toml.to_vec()),
            ("fonts/dmd_5x7.png", sheet_png_with_solid(FONT_5X7, 'Q')),
            ("fonts/dmd_8x16.png", sheet_png_with_solid(FONT_8X16, 'W')),
        ]);
        let (fonts, _warnings) = load(&files);
        // A readable font pair either way; never a panic.
        assert_eq!(fonts.font_5x7().width(), 5);
        assert_eq!(fonts.font_8x16().width(), 8);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 600, ..ProptestConfig::default() })]

    #[test]
    fn spec_4_6_r11_random_sheet_bytes_fall_back_without_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
        which in 0usize..2,
    ) {
        let good5 = sheet_png_with_solid(FONT_5X7, 'Q');
        let good8 = sheet_png_with_solid(FONT_8X16, 'W');
        let (p5, p8) = if which == 0 { (bytes.clone(), good8) } else { (good5, bytes.clone()) };
        let files = bundle(&[("fonts/dmd_5x7.png", p5), ("fonts/dmd_8x16.png", p8)]);
        let (fonts, warnings) = load(&files);
        prop_assert!(warnings.len() <= 1, "{warnings:?}");
        if which == 0 {
            prop_assert!(bits(fonts.font_8x16(), 'W').iter().all(|&b| b), "the other sheet loads");
            if warnings.len() == 1 {
                prop_assert!(same_font(fonts.font_5x7(), FONT_5X7));
            }
        } else {
            prop_assert!(bits(fonts.font_5x7(), 'Q').iter().all(|&b| b));
            if warnings.len() == 1 {
                prop_assert!(same_font(fonts.font_8x16(), FONT_8X16));
            }
        }
        // Random bytes as the manifest itself.
        let files = bundle(&[("assets.toml", bytes)]);
        let (fonts, _) = load(&files);
        prop_assert_eq!(fonts.font_5x7().height(), 7);
        prop_assert_eq!(fonts.font_8x16().height(), 16);
    }
}

// ---------------------------------------------------------------------------------------
// (iv) persist key names of the Apex Circuit manifest
// ---------------------------------------------------------------------------------------

#[test]
fn spec_5_3_persist_key_names_equal_the_apex_manifest_keys_in_order() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tables/apex_circuit/table.toml");
    let text = std::fs::read_to_string(path).expect("table.toml");
    let manifest: TableManifest = toml::from_str(&text).expect("Apex table manifest parses");
    let raw: toml::Table = text.parse().unwrap();
    let want: Vec<String> = raw["persist"]["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    let got = persist_key_names(&manifest);
    assert_eq!(got, want);
    assert_eq!(got.last().map(String::as_str), Some("last_jackpot"));
    let bonus = got.iter().position(|k| k == "last_bonus").unwrap();
    assert_eq!(got[bonus + 1], "last_jackpot");
}
