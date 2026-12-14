//! Reading a bundle's DMD font sheet (SPEC §4 4.6 deliverable 5, D32: real
//! assets replace the placeholders by id).
//!
//! The sheet format is the one the kit writes (`art::font_sheet`): a
//! greyscale image of `16 × 6` cells of `(w + 1) × (h + 1)` pixels plus a
//! one-pixel border, [`sheet_size`]. Cell `i` (0..=95) sits at column
//! `i % 16`, row `i / 16`, its glyph's top-left pixel at
//! `(1 + col · (w + 1), 1 + row · (h + 1))`; cells 0..=94 are code points
//! `32 + i` and cell 95 is the fallback glyph. A pixel is lit when its 8-bit
//! grey value is ≥ 128. The gap pixels between cells are ignored.

use super::{BitmapFont, Rows, png};
use core::fmt;

/// Largest font sheet file accepted, bytes (256 KiB). Checked before
/// anything else is read (untrusted bundle content, R11).
pub const MAX_SHEET_BYTES: usize = 262_144;

/// Cells in a sheet: the 95 printable glyphs and the fallback.
const CELLS: usize = 96;

/// Size in pixels `(width, height)` of the glyph sheet of a font with the
/// cell size of `layout`: `(16 · (w + 1) + 1, 6 · (h + 1) + 1)`; 97 × 49 for
/// the 5×7 font and 145 × 103 for the 8×16 font.
pub fn sheet_size(layout: &BitmapFont) -> (u32, u32) {
    (16 * (layout.width + 1) + 1, 6 * (layout.height + 1) + 1)
}

/// Why a font sheet was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontSheetError {
    /// The file is larger than [`MAX_SHEET_BYTES`].
    TooLarge,
    /// Not a decodable PNG (reason).
    Png(String),
    /// The image is not the [`sheet_size`] of the font.
    Size {
        /// Required `(width, height)`.
        expected: (u32, u32),
        /// The image's `(width, height)`.
        got: (u32, u32),
    },
    /// The pixel buffer does not hold `width · height` bytes.
    Pixels {
        /// `width · height`.
        expected: usize,
        /// Bytes given.
        got: usize,
    },
    /// No glyph cell has a lit pixel.
    Blank,
}

impl fmt::Display for FontSheetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FontSheetError::TooLarge => {
                write!(f, "font sheet larger than {MAX_SHEET_BYTES} bytes")
            }
            FontSheetError::Png(e) => write!(f, "font sheet PNG: {e}"),
            FontSheetError::Size { expected, got } => write!(
                f,
                "font sheet is {}x{}, expected {}x{}",
                got.0, got.1, expected.0, expected.1
            ),
            FontSheetError::Pixels { expected, got } => {
                write!(f, "font sheet has {got} pixel bytes, expected {expected}")
            }
            FontSheetError::Blank => write!(f, "font sheet has no lit glyph pixel"),
        }
    }
}

impl std::error::Error for FontSheetError {}

impl BitmapFont {
    /// Reads a font from a greyscale glyph sheet (`width × height` bytes,
    /// row-major, one byte per pixel; a pixel is lit when ≥ 128). The result
    /// has `layout`'s name and cell size. Errors: [`FontSheetError::Size`]
    /// when the size is not [`sheet_size`]`(layout)`,
    /// [`FontSheetError::Pixels`] when `pixels` has the wrong length,
    /// [`FontSheetError::Blank`] when no glyph cell has a lit pixel.
    pub fn from_sheet_gray(
        layout: &BitmapFont,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<BitmapFont, FontSheetError> {
        check_size(layout, (width, height))?;
        let expected = width as usize * height as usize;
        if pixels.len() != expected {
            return Err(FontSheetError::Pixels {
                expected,
                got: pixels.len(),
            });
        }
        from_lit(layout, width, |o| pixels[o] >= 128)
    }

    /// Reads a font from the PNG bytes of a glyph sheet (untrusted bundle
    /// content, R11): input over [`MAX_SHEET_BYTES`] is
    /// [`FontSheetError::TooLarge`]; the IHDR size in the first 24 bytes must
    /// be [`sheet_size`]`(layout)` before anything is decoded
    /// ([`FontSheetError::Size`], or [`FontSheetError::Png`] when the bytes
    /// do not start like a PNG); any decode error is
    /// [`FontSheetError::Png`]. Each pixel becomes an 8-bit luma (and alpha);
    /// it is lit when luma ≥ 128 and alpha ≥ 128. Never panics.
    pub fn from_sheet_png(layout: &BitmapFont, png: &[u8]) -> Result<BitmapFont, FontSheetError> {
        if png.len() > MAX_SHEET_BYTES {
            return Err(FontSheetError::TooLarge);
        }
        let size = png::ihdr_size(png).map_err(FontSheetError::Png)?;
        check_size(layout, size)?;
        let img = png::decode(png).map_err(FontSheetError::Png)?;
        // The decoder read the same IHDR; re-check defensively.
        check_size(layout, (img.width, img.height))?;
        from_lit(layout, img.width, |o| {
            img.luma[o] >= 128 && img.alpha[o] >= 128
        })
    }
}

fn check_size(layout: &BitmapFont, got: (u32, u32)) -> Result<(), FontSheetError> {
    let expected = sheet_size(layout);
    if got != expected {
        return Err(FontSheetError::Size { expected, got });
    }
    Ok(())
}

/// Builds the font from a lit-pixel predicate over a sheet of row width
/// `width` whose size has been checked.
fn from_lit(
    layout: &BitmapFont,
    width: u32,
    lit: impl Fn(usize) -> bool,
) -> Result<BitmapFont, FontSheetError> {
    let (w, h) = (layout.width, layout.height);
    let (cw, ch) = (w + 1, h + 1);
    let mut cells = [[0u8; 16]; CELLS];
    for (i, rows) in cells.iter_mut().enumerate() {
        let i = i as u32;
        let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * ch);
        for y in 0..h {
            let mut row = 0u8;
            for x in 0..w {
                if lit(((y0 + y) * width + x0 + x) as usize) {
                    row |= 1 << (w - 1 - x);
                }
            }
            rows[y as usize] = row;
        }
    }
    if cells.iter().all(|r: &Rows| r.iter().all(|&b| b == 0)) {
        return Err(FontSheetError::Blank);
    }
    let mut glyphs = [[0u8; 16]; 95];
    glyphs.copy_from_slice(&cells[..95]);
    Ok(BitmapFont {
        name: layout.name,
        width: w,
        height: h,
        glyphs,
        fallback: cells[95],
    })
}

#[cfg(test)]
mod tests {
    use super::super::{FIRST_CHAR, FONT_5X7, FONT_8X16, LAST_CHAR};
    use super::*;
    use crate::art::font_sheet;
    use proptest::prelude::*;

    fn fonts() -> [&'static BitmapFont; 2] {
        [FONT_5X7, FONT_8X16]
    }

    fn assert_same(a: &BitmapFont, b: &BitmapFont) {
        assert_eq!(
            (a.name(), a.width(), a.height()),
            (b.name(), b.width(), b.height())
        );
        for code in FIRST_CHAR..=LAST_CHAR {
            let c = char::from_u32(code).unwrap();
            assert_eq!(a.glyph(c), b.glyph(c), "{c:?} in {}", a.name());
        }
        assert_eq!(a.fallback(), b.fallback());
        assert_eq!(a, b);
    }

    /// 4.6 / D32: the kit's own sheet reads back as the built-in font, from
    /// grey pixels and from its PNG bytes.
    #[test]
    fn spec_4_6_d32_sheet_round_trip_both_fonts() {
        for font in fonts() {
            let img = font_sheet(font);
            assert_eq!((img.width, img.height), sheet_size(font));
            let parsed = BitmapFont::from_sheet_gray(font, img.width, img.height, &img.data)
                .expect("kit sheet parses");
            assert_same(&parsed, font);
            let png = img.to_png().unwrap();
            let parsed = BitmapFont::from_sheet_png(font, &png).expect("kit PNG parses");
            assert_same(&parsed, font);
        }
        assert_eq!(sheet_size(FONT_5X7), (97, 49));
        assert_eq!(sheet_size(FONT_8X16), (145, 103));
    }

    /// Lights or clears every pixel of glyph cell `i` per `f(x, y)`.
    fn paint(font: &BitmapFont, data: &mut [u8], i: u32, f: impl Fn(u32, u32) -> bool) {
        let (sw, _) = sheet_size(font);
        let (cw, ch) = (font.width() + 1, font.height() + 1);
        let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * ch);
        for y in 0..font.height() {
            for x in 0..font.width() {
                data[((y0 + y) * sw + x0 + x) as usize] = if f(x, y) { 200 } else { 10 };
            }
        }
    }

    /// 4.6 / D32: a sheet with one cell changed yields exactly that glyph
    /// changed; the gap pixels are ignored; the fallback is cell 95.
    #[test]
    fn spec_4_6_one_changed_cell_changes_one_glyph() {
        for font in fonts() {
            let mut img = font_sheet(font);
            // 'A' becomes a solid block.
            paint(font, &mut img.data, 'A' as u32 - FIRST_CHAR, |_, _| true);
            // Gap pixels (border row and column) lit: ignored.
            for x in 0..img.width {
                img.data[x as usize] = 255;
            }
            let parsed =
                BitmapFont::from_sheet_gray(font, img.width, img.height, &img.data).unwrap();
            for code in FIRST_CHAR..=LAST_CHAR {
                let c = char::from_u32(code).unwrap();
                let g = parsed.glyph(c).unwrap();
                if c == 'A' {
                    for y in 0..font.height() {
                        for x in 0..font.width() {
                            assert!(g.pixel(x, y));
                        }
                    }
                } else {
                    assert_eq!(Some(g), font.glyph(c), "{c:?}");
                }
            }
            assert_eq!(parsed.fallback(), font.fallback());
            // The fallback cell (95) changes only the fallback.
            let mut img = font_sheet(font);
            paint(font, &mut img.data, 95, |x, _| x == 0);
            let parsed =
                BitmapFont::from_sheet_gray(font, img.width, img.height, &img.data).unwrap();
            assert_ne!(parsed.fallback(), font.fallback());
            assert!(parsed.fallback().pixel(0, 0) && !parsed.fallback().pixel(1, 0));
            assert_eq!(parsed.glyph('A'), font.glyph('A'));
        }
    }

    /// The lit threshold is 128.
    #[test]
    fn spec_4_6_lit_threshold_is_128() {
        let font = FONT_5X7;
        let (w, h) = sheet_size(font);
        let mut data = vec![0u8; (w * h) as usize];
        // Cell 0 (space): pixel (0,0) at 128, (1,0) at 127.
        data[(w + 1) as usize] = 128;
        data[(w + 2) as usize] = 127;
        let parsed = BitmapFont::from_sheet_gray(font, w, h, &data).unwrap();
        let g = parsed.glyph(' ').unwrap();
        assert!(g.pixel(0, 0));
        assert!(!g.pixel(1, 0));
    }

    /// Wrong size, wrong pixel count and an all-zero sheet are rejected
    /// with the right variant.
    #[test]
    fn spec_4_6_sheet_errors() {
        let (w, h) = sheet_size(FONT_5X7);
        let px = vec![255u8; (w * h) as usize];
        assert_eq!(
            BitmapFont::from_sheet_gray(FONT_5X7, w + 1, h, &px),
            Err(FontSheetError::Size {
                expected: (w, h),
                got: (w + 1, h)
            })
        );
        assert_eq!(
            BitmapFont::from_sheet_gray(FONT_5X7, w, h, &px[1..]),
            Err(FontSheetError::Pixels {
                expected: (w * h) as usize,
                got: (w * h) as usize - 1
            })
        );
        let zero = vec![0u8; (w * h) as usize];
        assert_eq!(
            BitmapFont::from_sheet_gray(FONT_5X7, w, h, &zero),
            Err(FontSheetError::Blank)
        );
        // Only gap pixels lit: still blank (gaps are ignored).
        let mut gaps = zero.clone();
        gaps[..w as usize].fill(255);
        assert_eq!(
            BitmapFont::from_sheet_gray(FONT_5X7, w, h, &gaps),
            Err(FontSheetError::Blank)
        );
        // The 8x16 sheet against the 5x7 layout.
        let big = font_sheet(FONT_8X16).to_png().unwrap();
        assert_eq!(
            BitmapFont::from_sheet_png(FONT_5X7, &big),
            Err(FontSheetError::Size {
                expected: (97, 49),
                got: (145, 103)
            })
        );
        // Blank PNG.
        let blank = crate::art::Image::new(w, h, crate::art::ColorType::Gray)
            .to_png()
            .unwrap();
        assert_eq!(
            BitmapFont::from_sheet_png(FONT_5X7, &blank),
            Err(FontSheetError::Blank)
        );
        // Over-long input is TooLarge before anything else.
        let mut long = font_sheet(FONT_5X7).to_png().unwrap();
        long.resize(MAX_SHEET_BYTES + 1, 0);
        assert_eq!(
            BitmapFont::from_sheet_png(FONT_5X7, &long),
            Err(FontSheetError::TooLarge)
        );
        assert!(matches!(
            BitmapFont::from_sheet_png(FONT_5X7, b"not a png at all, really not"),
            Err(FontSheetError::Png(_))
        ));
        assert!(matches!(
            BitmapFont::from_sheet_png(FONT_5X7, &[]),
            Err(FontSheetError::Png(_))
        ));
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
        }
    }

    /// A PNG whose IHDR claims a huge size is rejected from the header,
    /// without decoding (no decode bomb): the IDAT here is garbage, and the
    /// error is `Size`, not `Png`.
    #[test]
    fn spec_4_6_r11_huge_ihdr_rejected_before_decode() {
        let mut png = font_sheet(FONT_5X7).to_png().unwrap();
        png[16..20].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
        png[20..24].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
        let r = BitmapFont::from_sheet_png(FONT_5X7, &png);
        assert_eq!(
            r,
            Err(FontSheetError::Size {
                expected: (97, 49),
                got: (0x7fff_ffff, 0x7fff_ffff)
            })
        );
    }

    fn image_png(img: image::DynamicImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// Other PNG layouts (RGB, RGBA, grey + alpha, 16-bit) decode to the same
    /// glyphs; transparent pixels are unlit.
    #[test]
    fn spec_4_6_other_png_layouts_decode() {
        let sheet = font_sheet(FONT_5X7);
        let (w, h) = (sheet.width, sheet.height);
        let gray = image::GrayImage::from_raw(w, h, sheet.data.clone()).unwrap();
        let rgb = image::DynamicImage::ImageLuma8(gray.clone()).to_rgb8();
        let rgba = image::DynamicImage::ImageLuma8(gray.clone()).to_rgba8();
        let la = image::DynamicImage::ImageLuma8(gray.clone()).to_luma_alpha8();
        let l16 = image::DynamicImage::ImageLuma8(gray.clone()).to_luma16();
        let rgba16 = image::DynamicImage::ImageLuma8(gray.clone()).to_rgba16();
        for img in [
            image::DynamicImage::ImageRgb8(rgb),
            image::DynamicImage::ImageRgba8(rgba.clone()),
            image::DynamicImage::ImageLumaA8(la),
            image::DynamicImage::ImageLuma16(l16),
            image::DynamicImage::ImageRgba16(rgba16),
        ] {
            let parsed = BitmapFont::from_sheet_png(FONT_5X7, &image_png(img)).unwrap();
            assert_same(&parsed, FONT_5X7);
        }
        // White but transparent everywhere: blank.
        let mut clear = rgba;
        for p in clear.pixels_mut() {
            *p = image::Rgba([255, 255, 255, 0]);
        }
        assert_eq!(
            BitmapFont::from_sheet_png(
                FONT_5X7,
                &image_png(image::DynamicImage::ImageRgba8(clear))
            ),
            Err(FontSheetError::Blank)
        );
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut c = crc32fast::Hasher::new();
        c.update(kind);
        c.update(data);
        out.extend_from_slice(&c.finalize().to_be_bytes());
    }

    /// A hand-built PNG: `depth`/`color`/`interlace` with the given filtered
    /// scanline bytes and optional PLTE / tRNS.
    #[allow(clippy::too_many_arguments)] // every PNG header field is varied
    fn raw_png(
        w: u32,
        h: u32,
        depth: u8,
        color: u8,
        interlace: u8,
        scan: &[u8],
        plte: Option<&[u8]>,
        trns: Option<&[u8]>,
    ) -> Vec<u8> {
        use std::io::Write as _;
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[depth, color, 0, 0, interlace]);
        chunk(&mut out, b"IHDR", &ihdr);
        if let Some(p) = plte {
            chunk(&mut out, b"PLTE", p);
        }
        if let Some(t) = trns {
            chunk(&mut out, b"tRNS", t);
        }
        chunk(&mut out, b"tEXt", b"k\0v");
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
        z.write_all(scan).unwrap();
        chunk(&mut out, b"IDAT", &z.finish().unwrap());
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// The lit mask of the 5x7 kit sheet, row-major.
    fn kit_mask() -> (u32, u32, Vec<bool>) {
        let s = font_sheet(FONT_5X7);
        (
            s.width,
            s.height,
            s.data.iter().map(|&v| v >= 128).collect(),
        )
    }

    /// Scanlines (filter byte + packed samples) of a 1-bit-per-pixel image,
    /// using filter `f` on every row (the "previous row" for Up/Avg/Paeth).
    fn packed_rows(w: u32, h: u32, bits: u32, value: impl Fn(u32, u32) -> u8, f: u8) -> Vec<u8> {
        let stride = (w * bits).div_ceil(8) as usize;
        let mut prev = vec![0u8; stride];
        let mut out = Vec::new();
        for y in 0..h {
            let mut row = vec![0u8; stride];
            for x in 0..w {
                let bit = (x * bits) as usize;
                row[bit / 8] |= value(x, y) << (8 - bits as usize - bit % 8);
            }
            out.push(f);
            for i in 0..stride {
                let a = if i >= 1 { row[i - 1] } else { 0 };
                let b = prev[i];
                let c = if i >= 1 { prev[i - 1] } else { 0 };
                let pred = match f {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                    _ => super::png::tests_paeth(a, b, c),
                };
                out.push(row[i].wrapping_sub(pred));
            }
            prev = row;
        }
        out
    }

    /// Low bit depths, palettes with tRNS and every filter type decode.
    #[test]
    fn spec_4_6_bit_depths_palette_and_filters() {
        let (w, h, mask) = kit_mask();
        let lit = |x: u32, y: u32| mask[(y * w + x) as usize];
        for f in 0..=4u8 {
            // 1-bit grey.
            let scan = packed_rows(w, h, 1, |x, y| u8::from(lit(x, y)), f);
            let png = raw_png(w, h, 1, 0, 0, &scan, None, None);
            assert_same(
                &BitmapFont::from_sheet_png(FONT_5X7, &png).unwrap(),
                FONT_5X7,
            );
            // 2-bit grey (3 = white).
            let scan = packed_rows(w, h, 2, |x, y| if lit(x, y) { 3 } else { 0 }, f);
            let png = raw_png(w, h, 2, 0, 0, &scan, None, None);
            assert_same(
                &BitmapFont::from_sheet_png(FONT_5X7, &png).unwrap(),
                FONT_5X7,
            );
            // 4-bit palette: index 1 white, index 2 white but transparent.
            let scan = packed_rows(
                w,
                h,
                4,
                |x, y| {
                    if lit(x, y) {
                        1
                    } else if x % 2 == 0 {
                        2
                    } else {
                        0
                    }
                },
                f,
            );
            let plte = [0, 0, 0, 255, 255, 255, 255, 255, 255];
            let png = raw_png(w, h, 4, 3, 0, &scan, Some(&plte), Some(&[255, 255, 0]));
            assert_same(
                &BitmapFont::from_sheet_png(FONT_5X7, &png).unwrap(),
                FONT_5X7,
            );
        }
        // Palette index out of range.
        let scan = packed_rows(w, h, 8, |_, _| 9, 0);
        let png = raw_png(w, h, 8, 3, 0, &scan, Some(&[0, 0, 0]), None);
        assert!(matches!(
            BitmapFont::from_sheet_png(FONT_5X7, &png),
            Err(FontSheetError::Png(_))
        ));
        // Palette image without PLTE; bad filter type; truncated data.
        let png = raw_png(w, h, 8, 3, 0, &scan, None, None);
        assert!(BitmapFont::from_sheet_png(FONT_5X7, &png).is_err());
        let scan = packed_rows(w, h, 8, |_, _| 255, 7);
        assert!(
            BitmapFont::from_sheet_png(FONT_5X7, &raw_png(w, h, 8, 0, 0, &scan, None, None))
                .is_err()
        );
        let scan = packed_rows(w, h, 8, |_, _| 255, 0);
        let png = raw_png(w, h, 8, 0, 0, &scan[..scan.len() / 2], None, None);
        assert!(matches!(
            BitmapFont::from_sheet_png(FONT_5X7, &png),
            Err(FontSheetError::Png(_))
        ));
        // Grey with a tRNS colour key: keyed white pixels are unlit.
        let scan = packed_rows(w, h, 8, |x, y| if lit(x, y) { 255 } else { 200 }, 0);
        let png = raw_png(w, h, 8, 0, 0, &scan, None, Some(&[0, 200]));
        assert_same(
            &BitmapFont::from_sheet_png(FONT_5X7, &png).unwrap(),
            FONT_5X7,
        );
        // Bad depth for the colour type, unknown colour type.
        for (d, c) in [(4u8, 2u8), (3, 0), (8, 5)] {
            let png = raw_png(w, h, d, c, 0, &scan, None, None);
            assert!(matches!(
                BitmapFont::from_sheet_png(FONT_5X7, &png),
                Err(FontSheetError::Png(_))
            ));
        }
    }

    /// Adam7-interlaced sheets decode to the same glyphs.
    #[test]
    fn spec_4_6_adam7_interlaced_sheet() {
        let (w, h, mask) = kit_mask();
        let mut scan = Vec::new();
        for (x0, y0, dx, dy) in [
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ] {
            let pw = (w.saturating_sub(x0)).div_ceil(dx);
            let ph = (h.saturating_sub(y0)).div_ceil(dy);
            if pw == 0 || ph == 0 {
                continue;
            }
            for j in 0..ph {
                scan.push(0);
                for i in 0..pw {
                    let (x, y) = (x0 + i * dx, y0 + j * dy);
                    scan.push(if mask[(y * w + x) as usize] { 255 } else { 0 });
                }
            }
        }
        let png = raw_png(w, h, 8, 0, 1, &scan, None, None);
        assert_same(
            &BitmapFont::from_sheet_png(FONT_5X7, &png).unwrap(),
            FONT_5X7,
        );
    }

    /// Structural damage: bad CRC, missing IEND, chunk past the end, second
    /// IHDR, unknown critical chunk.
    #[test]
    fn spec_4_6_r11_structural_damage_is_png_error() {
        let good = font_sheet(FONT_5X7).to_png().unwrap();
        let mut bad_crc = good.clone();
        bad_crc[29] ^= 1; // IHDR CRC
        let no_iend = good[..good.len() - 12].to_vec();
        let mut past_end = good.clone();
        past_end.truncate(40);
        let mut second = good[..33].to_vec();
        second.extend_from_slice(&good[8..33]);
        second.extend_from_slice(&good[33..]);
        let mut critical = good[..33].to_vec();
        chunk(&mut critical, b"ABCD", b"x");
        critical.extend_from_slice(&good[33..]);
        for (name, bytes) in [
            ("crc", bad_crc),
            ("iend", no_iend),
            ("past end", past_end),
            ("second ihdr", second),
            ("critical", critical),
        ] {
            assert!(
                matches!(
                    BitmapFont::from_sheet_png(FONT_5X7, &bytes),
                    Err(FontSheetError::Png(_))
                ),
                "{name}"
            );
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1500))]

        /// R11: arbitrary bytes never panic and are never accepted as a
        /// font unless they are a valid sheet.
        #[test]
        fn spec_4_6_r11_random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
            let _ = BitmapFont::from_sheet_png(FONT_5X7, &bytes);
            let _ = BitmapFont::from_sheet_png(FONT_8X16, &bytes);
        }

        /// R11: the valid PNG with random byte flips and a random
        /// truncation never panics.
        #[test]
        fn spec_4_6_r11_mutated_png_never_panics(
            big in any::<bool>(),
            flips in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..8),
            cut in any::<prop::sample::Index>(),
            truncate in any::<bool>(),
        ) {
            let font = if big { FONT_8X16 } else { FONT_5X7 };
            let mut png = font_sheet(font).to_png().unwrap();
            for (i, v) in flips {
                let i = i.index(png.len());
                png[i] ^= v;
            }
            if truncate {
                png.truncate(cut.index(png.len() + 1));
            }
            let _ = BitmapFont::from_sheet_png(font, &png);
        }

        /// R11: arbitrary grey pixel buffers of any length never panic.
        #[test]
        fn spec_4_6_r11_gray_never_panics(
            w in 0u32..200, h in 0u32..200,
            pixels in proptest::collection::vec(any::<u8>(), 0..20_000),
        ) {
            let _ = BitmapFont::from_sheet_gray(FONT_8X16, w, h, &pixels);
            let (sw, sh) = sheet_size(FONT_8X16);
            let mut full = pixels.clone();
            full.resize((sw * sh) as usize, 0);
            let r = BitmapFont::from_sheet_gray(FONT_8X16, sw, sh, &full);
            prop_assert!(matches!(r, Ok(_) | Err(FontSheetError::Blank)));
        }
    }
}
