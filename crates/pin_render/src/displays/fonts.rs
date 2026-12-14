//! The DMD / LCD bitmap fonts of a table (SPEC §4 5.3, D32): the kit's
//! built-in 5×7 and 8×16 fonts, or a bundle's `font_dmd_5x7` /
//! `font_dmd_8x16` sheets (parsed by
//! [`BitmapFont::from_sheet_png`](pin_assetgen::fonts::BitmapFont::from_sheet_png)).
//!
//! The DMD draws text with both; the LCD's vector font is the 5×7 glyph set
//! ([`LcdRenderer::set_fonts`](super::LcdRenderer::set_fonts)), so a
//! bundle's 8×16 sheet affects the DMD only.

use pin_assetgen::fonts::{BitmapFont, FONT_5X7, FONT_8X16};
use pin_assetgen::{KitManifest, MANIFEST_FILE};
use std::sync::Arc;

/// Largest `assets.toml` read for the font lookup (untrusted bundle
/// content, R11); a larger file is treated as absent.
pub const MAX_ASSETS_TOML_BYTES: usize = 1 << 20;

/// Asset id and conventional kit path of the bundle's 5×7 font sheet.
pub const FONT_5X7_ASSET: (&str, &str) = ("font_dmd_5x7", "fonts/dmd_5x7.png");
/// Asset id and conventional kit path of the bundle's 8×16 font sheet.
pub const FONT_8X16_ASSET: (&str, &str) = ("font_dmd_8x16", "fonts/dmd_8x16.png");

/// One font: a built-in static or a shared bundle font.
#[derive(Clone, Debug)]
enum FontRef {
    Builtin(&'static BitmapFont),
    Bundle(Arc<BitmapFont>),
}

impl FontRef {
    fn get(&self) -> &BitmapFont {
        match self {
            FontRef::Builtin(f) => f,
            FontRef::Bundle(f) => f,
        }
    }
}

/// The 5×7 and 8×16 fonts a score display draws with. Cloning is cheap
/// (bundle fonts are shared). [`Default`] is [`builtin`](Self::builtin).
#[derive(Clone, Debug)]
pub struct DisplayFonts {
    f5x7: FontRef,
    f8x16: FontRef,
}

impl Default for DisplayFonts {
    fn default() -> Self {
        DisplayFonts::builtin()
    }
}

impl PartialEq for DisplayFonts {
    fn eq(&self, other: &Self) -> bool {
        self.font_5x7() == other.font_5x7() && self.font_8x16() == other.font_8x16()
    }
}

impl Eq for DisplayFonts {}

impl DisplayFonts {
    /// The kit's built-in fonts ([`FONT_5X7`], [`FONT_8X16`]).
    pub fn builtin() -> DisplayFonts {
        DisplayFonts {
            f5x7: FontRef::Builtin(FONT_5X7),
            f8x16: FontRef::Builtin(FONT_8X16),
        }
    }

    /// These fonts with `font` as the 5×7 font (a bundle's
    /// `font_dmd_5x7`; it should have the 5×7 cell size).
    pub fn with_5x7(mut self, font: BitmapFont) -> DisplayFonts {
        self.f5x7 = FontRef::Bundle(Arc::new(font));
        self
    }

    /// These fonts with `font` as the 8×16 font (a bundle's
    /// `font_dmd_8x16`; it should have the 8×16 cell size).
    pub fn with_8x16(mut self, font: BitmapFont) -> DisplayFonts {
        self.f8x16 = FontRef::Bundle(Arc::new(font));
        self
    }

    /// The 5×7 font (DMD small text and the LCD vector font).
    pub fn font_5x7(&self) -> &BitmapFont {
        self.f5x7.get()
    }

    /// The 8×16 font (DMD large text).
    pub fn font_8x16(&self) -> &BitmapFont {
        self.f8x16.get()
    }

    /// The fonts of a table bundle (D32: real assets replace the
    /// placeholders by id). `read` returns a bundle file's bytes (the bundle
    /// VFS). The sheets of the asset ids `font_dmd_5x7` / `font_dmd_8x16`
    /// are found through `assets.toml` ([`KitManifest`]); when it is
    /// missing, unreadable, larger than [`MAX_ASSETS_TOML_BYTES`],
    /// unparsable or lacks an id, the kit's conventional path is used
    /// ([`FONT_5X7_ASSET`], [`FONT_8X16_ASSET`]). Each sheet is parsed with
    /// [`BitmapFont::from_sheet_png`]; a sheet that is missing, unreadable,
    /// malformed, of the wrong size or blank pushes one warning
    /// (`"display font <id>: <path>: <reason>"`) and that font stays
    /// built-in (the other is unaffected). Never panics.
    pub fn from_bundle(
        mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
        warnings: &mut Vec<String>,
    ) -> DisplayFonts {
        let manifest = read(MANIFEST_FILE)
            .ok()
            .filter(|b| b.len() <= MAX_ASSETS_TOML_BYTES)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| KitManifest::from_toml(&t).ok());
        let mut load = |(id, default): (&str, &str), layout: &BitmapFont| {
            let path = manifest
                .as_ref()
                .and_then(|m| m.get(id))
                .map_or_else(|| default.to_owned(), |e| e.path.clone());
            let result = read(&path).and_then(|bytes| {
                BitmapFont::from_sheet_png(layout, &bytes).map_err(|e| e.to_string())
            });
            match result {
                Ok(font) => Some(font),
                Err(e) => {
                    warnings.push(format!("display font {id}: {path}: {e}"));
                    None
                }
            }
        };
        let mut fonts = DisplayFonts::builtin();
        if let Some(f) = load(FONT_5X7_ASSET, FONT_5X7) {
            fonts = fonts.with_5x7(f);
        }
        if let Some(f) = load(FONT_8X16_ASSET, FONT_8X16) {
            fonts = fonts.with_8x16(f);
        }
        fonts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_assetgen::art::font_sheet;
    use pin_assetgen::{AssetKind, KitEntry, TableMeta};
    use std::collections::BTreeMap;

    fn sheet(font: &BitmapFont, block: Option<char>) -> Vec<u8> {
        let mut img = font_sheet(font);
        if let Some(c) = block {
            let i = c as u32 - pin_assetgen::fonts::FIRST_CHAR;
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

    fn manifest(small: &str, big: &str) -> Vec<u8> {
        let e = |id: &str, path: &str| KitEntry {
            id: id.into(),
            path: path.into(),
            kind: AssetKind::Font,
            sha256_or_hash: String::new(),
        };
        KitManifest {
            entries: vec![e("font_dmd_5x7", small), e("font_dmd_8x16", big)],
        }
        .to_toml(&TableMeta {
            title: "t".into(),
            palette: Vec::new(),
            seed: 0,
        })
        .into_bytes()
    }

    fn load(files: &BTreeMap<&str, Vec<u8>>) -> (DisplayFonts, Vec<String>) {
        let mut w = Vec::new();
        let f = DisplayFonts::from_bundle(
            |p| files.get(p).cloned().ok_or_else(|| format!("{p} missing")),
            &mut w,
        );
        (f, w)
    }

    /// D32: sheets found by asset id through assets.toml replace the
    /// built-in fonts; the conventional paths are the fallback.
    #[test]
    fn d32_from_bundle_by_id_and_by_conventional_path() {
        let mut files = BTreeMap::new();
        files.insert(MANIFEST_FILE, manifest("a/s.png", "a/b.png"));
        files.insert("a/s.png", sheet(FONT_5X7, Some('A')));
        files.insert("a/b.png", sheet(FONT_8X16, Some('B')));
        let (f, w) = load(&files);
        assert!(w.is_empty(), "{w:?}");
        assert!(f.font_5x7().glyph('A').unwrap().pixel(0, 0));
        assert!(f.font_8x16().glyph('B').unwrap().pixel(0, 0));
        assert_ne!(f, DisplayFonts::builtin());

        let mut files = BTreeMap::new();
        files.insert(FONT_5X7_ASSET.1, sheet(FONT_5X7, None));
        files.insert(FONT_8X16_ASSET.1, sheet(FONT_8X16, Some('Q')));
        files.insert(MANIFEST_FILE, vec![b'x'; MAX_ASSETS_TOML_BYTES + 1]);
        let (f, w) = load(&files);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(f.font_5x7(), FONT_5X7);
        assert!(f.font_8x16().glyph('Q').unwrap().pixel(0, 0));
    }

    /// D32 / R11: a bad sheet falls back to the built-in font with one
    /// warning; the other sheet is unaffected.
    #[test]
    fn d32_r11_from_bundle_bad_sheets_fall_back() {
        let mut files = BTreeMap::new();
        files.insert(FONT_5X7_ASSET.1, b"\x89PNG\r\n\x1a\nnot really".to_vec());
        files.insert(FONT_8X16_ASSET.1, sheet(FONT_8X16, Some('Z')));
        let (f, w) = load(&files);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].starts_with("display font font_dmd_5x7: fonts/dmd_5x7.png: "));
        assert_eq!(f.font_5x7(), FONT_5X7);
        assert!(f.font_8x16().glyph('Z').unwrap().pixel(0, 0));
        let (f, w) = load(&BTreeMap::new());
        assert_eq!(w.len(), 2);
        assert_eq!(f, DisplayFonts::default());
    }
}
