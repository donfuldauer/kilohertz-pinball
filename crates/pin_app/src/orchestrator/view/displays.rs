//! The display side of the table view: the backglass and score display
//! assets of a table, the scene images, the bundle's DMD fonts and persist
//! key names (#132), the display routes of a window and the format rules of
//! the display layers (unchanged by KP-019).

use pin_render::displays::{
    BackglassDesc, DisplayFonts, DisplayRoute, RgbaImage, SceneLibrary, ScoreDisplayConfig,
};
use pin_render::gpu::{LayerTarget, wgpu};
use pin_render::topology::{Rect, SurfaceRole};

/// The backglass and score display content of a table.
#[derive(Clone, Debug)]
pub struct DisplayAssets {
    /// DMD or LCD, from `backglass.toml` `[score_display]`.
    pub score: ScoreDisplayConfig,
    /// The `[[scenes]]` (missing files fall back to placeholders).
    pub scenes: SceneLibrary,
    /// The decoded images of the scenes' `kind = "image"` layers, by
    /// bundle path (each file once, path order). A file that cannot be
    /// read or decoded is missing here (a warning says why) and its layers
    /// are not drawn.
    pub scene_images: Vec<(String, RgbaImage)>,
    /// The translite layers; `None` when they could not be loaded (the
    /// reason is in [`TableVisuals::warnings`](super::TableVisuals::warnings)).
    pub backglass: Option<BackglassDesc>,
}

pub(super) fn decode_image(bytes: &[u8]) -> Result<RgbaImage, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let (w, h) = img.dimensions();
    RgbaImage::from_rgba(w, h, img.into_raw()).ok_or_else(|| "bad image size".to_owned())
}

/// Decodes every image the first `count` scenes of `scenes` reference
/// (`kind = "image"` layers; `SceneId(i)` for `i < count`, as
/// [`SceneLibrary::load`] numbers them), each file once, in path order.
/// `read` returns a bundle file's bytes; a file that cannot be read or
/// decoded adds a warning and is left out.
pub fn load_scene_images(
    scenes: &SceneLibrary,
    count: usize,
    mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    warnings: &mut Vec<String>,
) -> Vec<(String, RgbaImage)> {
    let mut files: Vec<&str> = (0..count.min(usize::from(u16::MAX) + 1))
        .filter_map(|i| scenes.get(pin_core::SceneId(i as u16)))
        .flat_map(|s| s.image_files())
        .collect();
    files.sort_unstable();
    files.dedup();
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        match read(f).and_then(|b| decode_image(&b)) {
            Ok(img) => out.push((f.to_owned(), img)),
            Err(e) => warnings.push(format!("scene image {f}: {e}")),
        }
    }
    out
}

/// The bundle's DMD fonts (D32: real assets replace the placeholders by
/// id). `read` returns a bundle file's bytes (the bundle VFS; nothing is
/// opened here). The sheets of the asset ids `font_dmd_5x7` and
/// `font_dmd_8x16` are found through `assets.toml` (`pin_assetgen`'s
/// `KitManifest`); when it is missing, unreadable, unparsable or lacks an
/// id, the kit's conventional path (`fonts/dmd_5x7.png`,
/// `fonts/dmd_8x16.png`) is used. Each sheet is parsed with
/// `BitmapFont::from_sheet_png`; a sheet that is missing, unreadable,
/// malformed, of the wrong size or blank pushes one warning
/// (`"display font <id>: <path>: <reason>"`) and that font falls back to
/// the built-in one (the other font is unaffected). Never panics.
/// (The work is [`DisplayFonts::from_bundle`]: `pin_assetgen` is a
/// `pin_render` dependency.)
// Unused until the #132 seam is wired (DECISIONS "#132 KP-051 — App
// wiring deferred").
#[allow(dead_code)]
pub fn load_display_fonts(
    read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    warnings: &mut Vec<String>,
) -> DisplayFonts {
    DisplayFonts::from_bundle(read, warnings)
}

/// The table's persist key names, `table.toml` `[persist] keys` in
/// manifest order (index = position, as `PersistKey`s are interned); empty
/// without a `[persist]` section. For
/// `ScoreDisplayModel::set_persist_names` (the `{persist:<key>}` scene text
/// placeholder).
// Unused until the #132 seam is wired (DECISIONS "#132 KP-051 — App
// wiring deferred").
#[allow(dead_code)]
pub fn persist_key_names(manifest: &pin_core::schema::table::TableManifest) -> Vec<String> {
    manifest
        .persist
        .as_ref()
        .map(|p| p.keys.clone())
        .unwrap_or_default()
}

/// The layer target of an offscreen texture of `format` (created without
/// view formats) for display renderers built for `layer_format`:
/// [`LayerTarget::Direct`] when they are equal, else
/// [`LayerTarget::Intermediate`] (copies work on every backend, unlike
/// texture view formats).
pub fn offscreen_layer_target(
    format: wgpu::TextureFormat,
    layer_format: wgpu::TextureFormat,
) -> LayerTarget {
    if format == layer_format {
        LayerTarget::Direct(format)
    } else {
        LayerTarget::Intermediate {
            target: format,
            twin: layer_format,
        }
    }
}

/// The display routes of one window from its viewports (logical
/// coordinates, the window's own role first, PiPs after), scaled to
/// `pixel_size`: a backglass / score viewport becomes a route on `window`
/// (dedicated when it is the window's own role).
pub fn routes_for_window(
    window: usize,
    viewports: &[(SurfaceRole, Rect)],
    logical_size: (u32, u32),
    pixel_size: (u32, u32),
) -> Vec<DisplayRoute> {
    let sx = if logical_size.0 > 0 {
        pixel_size.0 as f32 / logical_size.0 as f32
    } else {
        1.0
    };
    let sy = if logical_size.1 > 0 {
        pixel_size.1 as f32 / logical_size.1 as f32
    } else {
        1.0
    };
    viewports
        .iter()
        .enumerate()
        .filter(|(_, (role, _))| *role != SurfaceRole::Playfield)
        .map(|(i, &(role, r))| DisplayRoute {
            role,
            window,
            viewport: if i == 0 {
                Rect::new(0, 0, pixel_size.0, pixel_size.1)
            } else {
                Rect::new(
                    (r.x as f32 * sx).round() as i32,
                    (r.y as f32 * sy).round() as i32,
                    (r.w as f32 * sx).round() as u32,
                    (r.h as f32 * sy).round() as u32,
                )
            },
            dedicated: i == 0,
        })
        .collect()
}

/// Whether display layers of `layer` format may be drawn for a `target`
/// format texture: equal formats, or an `*Srgb` target with its non-sRGB
/// twin. An `*Srgb` layer on a non-sRGB target is refused (the layers would
/// blend in linear space in a scratch texture, then be copied back
/// unchanged).
pub(crate) fn layer_format_allowed(
    target: wgpu::TextureFormat,
    layer: wgpu::TextureFormat,
) -> bool {
    layer == target
        || (target.is_srgb() && !layer.is_srgb() && layer == target.remove_srgb_suffix())
}

/// Whether a compositor for `compositor` suits a renderer built for
/// `target` / `layer`: its layer and target formats must equal the
/// renderer's (else the display pipelines and the view they draw into
/// would disagree, which wgpu rejects).
pub(crate) fn compositor_matches(
    target: wgpu::TextureFormat,
    layer: wgpu::TextureFormat,
    compositor: LayerTarget,
) -> bool {
    compositor.target_format() == target && compositor.layer_format() == layer
}

#[cfg(test)]
mod tests {
    use super::*;

    use pin_assetgen::art::font_sheet;
    use pin_assetgen::fonts::{BitmapFont, FIRST_CHAR, FONT_5X7, FONT_8X16};
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    type Bundle = BTreeMap<String, Vec<u8>>;

    fn reader(b: &Bundle) -> impl FnMut(&str) -> Result<Vec<u8>, String> + '_ {
        |f| {
            b.get(f)
                .cloned()
                .ok_or_else(|| format!("{f}: not in bundle"))
        }
    }

    /// The kit's sheet of `font` as PNG, with glyph `c` a solid block when
    /// given.
    fn sheet_png(font: &BitmapFont, block: Option<char>) -> Vec<u8> {
        let mut img = font_sheet(font);
        if let Some(c) = block {
            let i = c as u32 - FIRST_CHAR;
            let (cw, ch) = (font.width() + 1, font.height() + 1);
            let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * ch);
            for y in 0..font.height() {
                for x in 0..font.width() {
                    img.data[((y0 + y) * img.width + x0 + x) as usize] = 255;
                }
            }
        }
        img.to_png().unwrap()
    }

    /// An `assets.toml` mapping the font ids to non-default paths.
    fn assets_toml() -> String {
        use pin_assetgen::{AssetKind, KitEntry, KitManifest, TableMeta};
        let entry = |id: &str, path: &str| KitEntry {
            id: id.into(),
            path: path.into(),
            kind: AssetKind::Font,
            sha256_or_hash: String::new(),
        };
        KitManifest {
            entries: vec![
                entry("font_dmd_5x7", "art/small.png"),
                entry("font_dmd_8x16", "art/big.png"),
            ],
        }
        .to_toml(&TableMeta {
            title: "t".into(),
            palette: Vec::new(),
            seed: 0,
        })
    }

    /// D32 (i): assets.toml maps the ids to non-default paths; a modified
    /// 5x7 sheet there changes the 5x7 font, the 8x16 one equals the kit.
    #[test]
    fn d32_fonts_load_by_asset_id() {
        let mut b = Bundle::new();
        b.insert("assets.toml".into(), assets_toml().into_bytes());
        b.insert("art/small.png".into(), sheet_png(FONT_5X7, Some('A')));
        b.insert("art/big.png".into(), sheet_png(FONT_8X16, None));
        // Decoys at the conventional paths must not be used.
        b.insert("fonts/dmd_5x7.png".into(), b"junk".to_vec());
        b.insert("fonts/dmd_8x16.png".into(), b"junk".to_vec());
        let mut warnings = Vec::new();
        let fonts = load_display_fonts(reader(&b), &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_ne!(fonts.font_5x7(), FONT_5X7);
        assert!(fonts.font_5x7().glyph('A').unwrap().pixel(0, 0));
        assert_eq!(fonts.font_5x7().glyph('B'), FONT_5X7.glyph('B'));
        assert_eq!(fonts.font_8x16(), FONT_8X16);
    }

    /// D32 (ii): without assets.toml (or with an unparsable one, or one
    /// lacking the ids) the conventional kit paths are read.
    #[test]
    fn d32_fonts_fall_back_to_conventional_paths() {
        for manifest in [
            None,
            Some(b"not toml [[[".to_vec()),
            Some(assets_toml().replace("font_dmd_", "other_").into_bytes()),
            Some(vec![0xff, 0xfe]),
        ] {
            let mut b = Bundle::new();
            if let Some(m) = manifest {
                b.insert("assets.toml".into(), m);
            }
            b.insert("fonts/dmd_5x7.png".into(), sheet_png(FONT_5X7, None));
            b.insert("fonts/dmd_8x16.png".into(), sheet_png(FONT_8X16, Some('Z')));
            let mut warnings = Vec::new();
            let fonts = load_display_fonts(reader(&b), &mut warnings);
            assert!(warnings.is_empty(), "{warnings:?}");
            assert_eq!(fonts.font_5x7(), FONT_5X7);
            assert_ne!(fonts.font_8x16(), FONT_8X16);
            assert!(fonts.font_8x16().glyph('Z').unwrap().pixel(0, 0));
        }
    }

    /// D32 / R11 (iii): a missing, malformed, wrong-size or random sheet
    /// gives the built-in font for that sheet and exactly one warning; the
    /// other sheet is unaffected.
    #[test]
    fn d32_r11_bad_sheets_fall_back_with_one_warning() {
        let cases: [(&str, Option<Vec<u8>>); 4] = [
            ("missing", None),
            (
                "malformed",
                Some(b"\x89PNG\r\n\x1a\n garbage bytes, not a PNG".to_vec()),
            ),
            ("wrong size", Some(sheet_png(FONT_8X16, None))),
            (
                "blank",
                Some(
                    pin_assetgen::art::Image::new(97, 49, pin_assetgen::art::ColorType::Gray)
                        .to_png()
                        .unwrap(),
                ),
            ),
        ];
        for (name, bytes) in cases {
            let mut b = Bundle::new();
            if let Some(bytes) = bytes {
                b.insert("fonts/dmd_5x7.png".into(), bytes);
            }
            b.insert("fonts/dmd_8x16.png".into(), sheet_png(FONT_8X16, Some('Q')));
            let mut warnings = Vec::new();
            let fonts = load_display_fonts(reader(&b), &mut warnings);
            assert_eq!(warnings.len(), 1, "{name}: {warnings:?}");
            assert!(
                warnings[0].starts_with("display font font_dmd_5x7: "),
                "{name}: {warnings:?}"
            );
            assert_eq!(fonts.font_5x7(), FONT_5X7, "{name}");
            assert!(fonts.font_8x16().glyph('Q').unwrap().pixel(0, 0), "{name}");
        }
        // Both missing: two warnings, both built-in.
        let mut warnings = Vec::new();
        let fonts = load_display_fonts(|_| Err("no".into()), &mut warnings);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[1].starts_with("display font font_dmd_8x16: "));
        assert_eq!(fonts, pin_render::displays::DisplayFonts::builtin());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// R11: random sheet and assets.toml bytes never panic; each sheet
        /// is either parsed or the built-in font with one warning.
        #[test]
        fn r11_random_bundle_bytes_never_panic(
            small in proptest::collection::vec(any::<u8>(), 0..512),
            big in proptest::collection::vec(any::<u8>(), 0..512),
            assets in proptest::collection::vec(any::<u8>(), 0..256),
        ) {
            let mut b = Bundle::new();
            b.insert("assets.toml".into(), assets);
            b.insert("fonts/dmd_5x7.png".into(), small);
            b.insert("fonts/dmd_8x16.png".into(), big);
            let mut warnings = Vec::new();
            let fonts = load_display_fonts(reader(&b), &mut warnings);
            prop_assert_eq!(warnings.len(), 2);
            prop_assert_eq!(fonts, pin_render::displays::DisplayFonts::builtin());
        }
    }

    /// SPEC §4 5.3: the persist key names in manifest order, empty without
    /// a `[persist]` section.
    #[test]
    fn persist_key_names_follow_the_manifest() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tables/apex_circuit/table.toml"
        );
        let text = std::fs::read_to_string(path).unwrap();
        let mut manifest: pin_core::schema::table::TableManifest = toml::from_str(&text).unwrap();
        let names = persist_key_names(&manifest);
        assert_eq!(names.first().map(String::as_str), Some("ball"));
        assert_eq!(names.last().map(String::as_str), Some("last_jackpot"));
        let bonus = names.iter().position(|n| n == "last_bonus").unwrap();
        assert_eq!(
            bonus + 1,
            names.len() - 1,
            "last_jackpot appended after last_bonus"
        );
        manifest.persist = None;
        assert!(persist_key_names(&manifest).is_empty());
    }

    #[test]
    fn layer_format_pairs() {
        use wgpu::TextureFormat as F;
        assert!(layer_format_allowed(F::Rgba8Unorm, F::Rgba8Unorm));
        assert!(layer_format_allowed(F::Rgba8UnormSrgb, F::Rgba8UnormSrgb));
        assert!(layer_format_allowed(F::Rgba8UnormSrgb, F::Rgba8Unorm));
        assert!(layer_format_allowed(F::Bgra8UnormSrgb, F::Bgra8Unorm));
        assert!(layer_format_allowed(F::Bgra8Unorm, F::Bgra8Unorm));
        assert!(!layer_format_allowed(F::Rgba8Unorm, F::Rgba8UnormSrgb));
        assert!(!layer_format_allowed(F::Bgra8Unorm, F::Bgra8UnormSrgb));
        assert!(!layer_format_allowed(F::Rgba8Unorm, F::Bgra8Unorm));
        assert!(!layer_format_allowed(F::Rgba8UnormSrgb, F::Bgra8Unorm));
        assert!(!layer_format_allowed(F::Rgba16Float, F::Rgba8Unorm));
    }

    #[test]
    fn compositor_must_match_renderer_formats() {
        use wgpu::TextureFormat as F;
        let twin = LayerTarget::TwinView {
            target: F::Rgba8UnormSrgb,
            twin: F::Rgba8Unorm,
        };
        assert!(compositor_matches(F::Rgba8UnormSrgb, F::Rgba8Unorm, twin));
        // Renderer built with an sRGB layer format: compositor wants the twin.
        assert!(!compositor_matches(
            F::Rgba8UnormSrgb,
            F::Rgba8UnormSrgb,
            twin
        ));
        assert!(!compositor_matches(F::Bgra8UnormSrgb, F::Rgba8Unorm, twin));
        let direct = LayerTarget::Direct(F::Rgba8UnormSrgb);
        assert!(compositor_matches(
            F::Rgba8UnormSrgb,
            F::Rgba8UnormSrgb,
            direct
        ));
        // Non-sRGB layer pipelines with a Direct sRGB compositor: rejected.
        assert!(!compositor_matches(
            F::Rgba8UnormSrgb,
            F::Rgba8Unorm,
            direct
        ));
    }

    #[test]
    fn routes_scale_pips_and_mark_dedicated_windows() {
        let vps = [
            (SurfaceRole::Playfield, Rect::new(0, 0, 100, 200)),
            (SurfaceRole::Backglass, Rect::new(10, 20, 30, 40)),
            (SurfaceRole::Score, Rect::new(0, 100, 50, 10)),
        ];
        let r = routes_for_window(2, &vps, (100, 200), (200, 400));
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].role, SurfaceRole::Backglass);
        assert_eq!(r[0].viewport, Rect::new(20, 40, 60, 80));
        assert!(!r[0].dedicated && r[0].window == 2);
        let r = routes_for_window(
            1,
            &[(SurfaceRole::Score, Rect::new(0, 0, 9, 9))],
            (9, 9),
            (18, 18),
        );
        assert_eq!(r[0].viewport, Rect::new(0, 0, 18, 18));
        assert!(r[0].dedicated);
    }

    #[test]
    fn offscreen_layers_are_direct_unless_the_layer_format_is_a_twin() {
        use wgpu::TextureFormat as F;
        for f in [
            F::Rgba8Unorm,
            F::Bgra8Unorm,
            F::Rgba8UnormSrgb,
            F::Bgra8UnormSrgb,
        ] {
            let t = offscreen_layer_target(f, f);
            assert_eq!(t, LayerTarget::Direct(f));
            assert!(t.extra_usages().is_empty() && t.view_formats().is_empty());
        }
        for (srgb, twin) in [
            (F::Rgba8UnormSrgb, F::Rgba8Unorm),
            (F::Bgra8UnormSrgb, F::Bgra8Unorm),
        ] {
            let t = offscreen_layer_target(srgb, twin);
            assert_eq!(t, LayerTarget::Intermediate { target: srgb, twin });
            assert_eq!(t.layer_format(), twin);
            assert!(
                t.view_formats().is_empty(),
                "no texture view formats needed"
            );
            assert_eq!(
                t.extra_usages(),
                wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST
            );
        }
    }
}
