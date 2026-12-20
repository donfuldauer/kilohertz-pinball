//! Display faces: coverage, fallback, styled LCD characters, the scene font
//! keys (strict per layer, lenient per scene) and untrusted input.

use super::faces::*;
use super::*;
use pin_assetgen::fonts::{FIRST_CHAR, LAST_CHAR};
use proptest::prelude::*;

fn printable() -> impl Iterator<Item = char> {
    (FIRST_CHAR..=LAST_CHAR).filter_map(char::from_u32)
}

/// Every character a table scene prints, from the scene files of the eight
/// themed tables, with the placeholders the score state can produce.
pub(super) fn printed_chars() -> std::collections::BTreeSet<char> {
    let mut out: std::collections::BTreeSet<char> = "0123456789,-".chars().collect();
    for (_, scenes) in super::look_tests::table_scenes() {
        for (_, scene) in scenes {
            for l in &scene.layers {
                if let LayerKind::Text(t) = &l.kind {
                    let st = super::identity_tests::sample_state();
                    let persist = super::look_tests::persist_for(&scene);
                    out.extend(expand_text_with(t, &st, &persist).chars());
                }
            }
        }
    }
    out
}

/// Every styled face has a non-blank glyph for each character the scenes
/// print (and the default face has one for all of ASCII).
#[test]
fn faces_cover_every_printed_character() {
    let chars = printed_chars();
    for face in Face::ALL.into_iter().skip(1) {
        let f = face_font(face).unwrap();
        assert!((1..=MAX_FACE_CELL).contains(&f.width()));
        assert!((1..=MAX_FACE_CELL).contains(&f.height()));
        for &c in &chars {
            let g = f
                .glyph(c)
                .unwrap_or_else(|| panic!("{} has no glyph for {c:?}", face.name()));
            let lit = (0..f.height()).any(|y| (0..f.width()).any(|x| f.lit(g, x, y)));
            assert_eq!(lit, c != ' ', "{} {c:?} blank={}", face.name(), !lit);
        }
    }
    assert!(face_font(Face::Default).is_none());
}

/// Missing glyphs draw the face's fallback box (never blank, never a
/// panic), for characters outside ASCII and those a face does not draw.
#[test]
fn missing_glyphs_draw_the_fallback_box() {
    for face in Face::ALL.into_iter().skip(1) {
        let f = face_font(face).unwrap();
        let fb = f.fallback();
        let (w, h) = (f.width(), f.height());
        for y in 0..h {
            for x in 0..w {
                let edge = x == 0 || y == 0 || x == w - 1 || y == h - 1;
                assert_eq!(f.lit(fb, x, y), edge, "{} fallback ({x},{y})", face.name());
            }
        }
        for c in ['é', '\n', '\u{7f}', '\u{1F600}', '\u{F0001}'] {
            assert!(f.glyph(c).is_none());
            assert_eq!(f.glyph_or_fallback(c), fb);
        }
        let mut out = Vec::new();
        let (tw, th) = f.render("é", &mut out);
        assert_eq!((tw, th), (w, h));
        assert!(out.contains(&255));
    }
    // The hand-drawn readout has no `@`: its fallback, not a blank cell.
    let r = face_font(Face::Readout).unwrap();
    assert!(r.glyph('@').is_none());
    assert_eq!(r.glyph_or_fallback('@'), r.fallback());
    // Lower case folds to the capitals there.
    assert_eq!(r.glyph('a'), r.glyph('A'));
    assert_ne!(r.glyph('x'), r.glyph('X'));
}

/// Faces are distinct typefaces: for the capitals and digits, each pair
/// of faces (resampled to one grid) differs in most glyphs.
#[test]
fn faces_are_distinct_from_the_default_and_each_other() {
    let sample: Vec<char> = ('A'..='Z').chain('0'..='9').collect();
    let grid = |face: Face, c: char| -> Vec<bool> {
        // The glyph's lit cells as a full `w × h` bitmap.
        let (w, h, bits): (u32, u32, Vec<bool>) = match face_font(face) {
            Some(f) => {
                let g = f.glyph_or_fallback(c);
                let (w, h) = (f.width(), f.height());
                let bits = (0..h)
                    .flat_map(|y| (0..w).map(move |x| (x, y)))
                    .map(|(x, y)| f.lit(g, x, y))
                    .collect();
                (w, h, bits)
            }
            None => {
                let g = pin_assetgen::fonts::FONT_5X7.glyph_or_fallback(c);
                let bits = (0..7)
                    .flat_map(|y| (0..5).map(move |x| (x, y)))
                    .map(|(x, y)| g.pixel(x, y))
                    .collect();
                (5, 7, bits)
            }
        };
        let lit = |x: u32, y: u32| bits[(y * w + x) as usize];
        (0..28)
            .flat_map(|y| (0..20).map(move |x| (x, y)))
            .map(|(x, y)| lit(x * w / 20, y * h / 28))
            .collect()
    };
    for (i, &a) in Face::ALL.iter().enumerate() {
        for &b in &Face::ALL[i + 1..] {
            let differ = sample.iter().filter(|&&c| grid(a, c) != grid(b, c)).count();
            assert!(
                differ * 10 >= sample.len() * 7,
                "{} and {} share {} of {} glyphs",
                a.name(),
                b.name(),
                sample.len() - differ,
                sample.len()
            );
        }
    }
}

#[test]
fn styled_characters_round_trip() {
    for face in Face::ALL {
        for c in printable() {
            let s = styled_char(face, c);
            assert_eq!(unstyle_char(s), (face, Some(c)));
        }
        let s = styled_char(face, 'é');
        if face == Face::Default {
            assert_eq!(s, 'é');
        } else {
            assert_eq!(unstyle_char(s), (face, None));
        }
        let text = styled_text(face, "SKY DECK 1,234");
        assert_eq!(text_face(&text), face);
        assert_eq!(plain_text(&text), "SKY DECK 1,234");
    }
    assert_eq!(text_face(""), Face::Default);
    // Private-use characters outside the face range stay plain.
    for code in [STYLED_BASE - 1, STYLED_BASE + 128 * 9, 0x10_FFFD] {
        let c = char::from_u32(code).unwrap();
        assert_eq!(unstyle_char(c), (Face::Default, Some(c)));
    }
}

fn layer(extra: &str) -> String {
    format!("schema_version = 1\n[[layers]]\nkind = \"text\"\ntext = \"AB\"\n{extra}\n")
}

/// The layer key accepts every face name and keeps rejecting other values
/// (as before faces existed); the scene key falls back to the default face
/// for anything it does not know.
#[test]
fn font_keys_layer_strict_scene_lenient() {
    for face in Face::ALL.into_iter().skip(1) {
        let s = Scene::from_toml_str(&layer(&format!("font = \"{}\"", face.name()))).unwrap();
        assert_eq!(s.layers[0].font, FontChoice::Face(face));
        assert_eq!(s.face_of(&s.layers[0]), face);
    }
    assert_eq!(
        Scene::from_toml_str(&layer("font = \"default\""))
            .unwrap()
            .layers[0]
            .font,
        FontChoice::Auto
    );
    for bad in ["\"comic\"", "\"Italic\"", "3", "[\"italic\"]", "\"\""] {
        assert!(
            Scene::from_toml_str(&layer(&format!("font = {bad}"))).is_err(),
            "{bad}"
        );
    }
    let scene = |v: &str| Scene::from_toml_str(&format!("font = {v}\n{}", layer(""))).unwrap();
    assert_eq!(scene("\"stencil\"").font, Face::Stencil);
    for v in [
        "\"comic\"",
        "\"STENCIL\"",
        "7",
        "true",
        "[1, 2]",
        "{ a = 1 }",
        "\"default\"",
        &format!("\"{}\"", "x".repeat(4000)),
    ] {
        let s = scene(v);
        assert_eq!(s.font, Face::Default, "{v}");
        assert_eq!(s.face_of(&s.layers[0]), Face::Default);
    }
    // A layer's own face or explicit kit font wins over the scene's face.
    let s = Scene::from_toml_str(&format!(
        "font = \"wave\"\n{}[[layers]]\nkind = \"text\"\ntext = \"C\"\nfont = \"5x7\"\n\
         [[layers]]\nkind = \"text\"\ntext = \"D\"\nfont = \"board\"\n",
        layer("")
    ))
    .unwrap();
    let faces: Vec<Face> = s.layers.iter().map(|l| s.face_of(l)).collect();
    assert_eq!(faces, [Face::Wave, Face::Default, Face::Board]);
}

/// A scene that names a face changes what is drawn, on both displays; the
/// same scene without the key draws exactly the default text.
#[test]
fn scene_face_reaches_both_displays() {
    let plain = Scene::from_toml_str(&layer("size = 0.5")).unwrap();
    let st = ScoreState::default();
    let im = ImageSet::new();
    for face in Face::ALL.into_iter().skip(1) {
        let styled = Scene::from_toml_str(&format!(
            "font = \"{}\"\n{}",
            face.name(),
            layer("size = 0.5")
        ))
        .unwrap();
        let a = DmdFrame::compose(&DMD_128X32, &plain, 0, &st, &im);
        let b = DmdFrame::compose(&DMD_128X32, &styled, 0, &st, &im);
        assert_ne!(a, b, "{}", face.name());
        assert!(b.lit_count() > 0);
        let l = LcdDrawList::compose(&LcdSpec::default(), &styled, 0, &st, &im);
        let LcdItem::Text { text, .. } = &l.items[0] else {
            panic!("text item")
        };
        assert_eq!(text_face(text), face);
        assert_eq!(plain_text(text), "AB");
    }
}

/// The DMD draws a styled face's own glyph bits at the anchor: "1" in the
/// readout face at scale 2 is its hand-drawn 3×5 form.
#[test]
fn dmd_draws_the_readout_glyph_bits() {
    let s = Scene::from_toml_str(
        "schema_version = 1\n[[layers]]\nkind = \"text\"\ntext = \"1\"\nfont = \"readout\"\n\
         x = 0.0\ny = 0.0\nalign = \"left\"\nvalign = \"top\"\nsize = 0.34375\n",
    )
    .unwrap();
    let f = DmdFrame::compose(&DMD_128X32, &s, 0, &ScoreState::default(), &ImageSet::new());
    let r = face_font(Face::Readout).unwrap();
    let g = r.glyph('1').unwrap();
    for y in 0..12 {
        for x in 0..8 {
            let want = x < 6 && y < 10 && r.lit(g, x / 2, y / 2);
            assert_eq!(f.get(x, y)[0] > 0, want, "({x},{y})");
        }
    }
}

proptest! {
    /// Untrusted scene bytes with a scene font key and a layer font key
    /// never panic, and a scene that parses composes on both displays.
    #[test]
    fn random_scene_font_bytes_never_panic(
        key in proptest::collection::vec(any::<u8>(), 0..48),
        val in proptest::collection::vec(any::<u8>(), 0..48),
        text in "[ -~é]{0,24}",
    ) {
        let key = String::from_utf8_lossy(&key).replace(['"', '\\', '\n'], "");
        let val = String::from_utf8_lossy(&val).into_owned();
        for src in [
            format!("font = \"{key}\"\nschema_version = 1\n[[layers]]\nkind = \"text\"\ntext = {text:?}\n"),
            format!("schema_version = 1\nfont = {val}\n"),
            format!("schema_version = 1\n[[layers]]\nkind = \"score\"\nfont = \"{key}\"\n"),
        ] {
            let _ = Scene::from_bytes(src.as_bytes());
            if let Ok(s) = Scene::from_toml_str(&src) {
                let st = ScoreState::default();
                let _ = DmdFrame::compose(&DMD_128X32, &s, 0, &st, &ImageSet::new());
                let _ = LcdDrawList::compose(&LcdSpec::default(), &s, 0, &st, &ImageSet::new());
            }
        }
    }

    /// Arbitrary bytes as a whole scene file never panic.
    #[test]
    fn random_scene_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let mut src = b"schema_version = 1\nfont = ".to_vec();
        src.extend(bytes);
        let _ = Scene::from_bytes(&src);
    }

    /// Styled text of any characters keeps its length and plain form.
    #[test]
    fn styled_text_of_any_string(text in "\\PC{0,40}", face in 0u32..9) {
        let face = Face::from_index(face).unwrap();
        let s = styled_text(face, &text);
        prop_assert_eq!(s.chars().count(), text.chars().count());
        let back = plain_text(&s);
        for (a, b) in back.chars().zip(text.chars()) {
            let replaced = face != Face::Default && a == char::REPLACEMENT_CHARACTER;
            prop_assert!(a == b || replaced, "{:?} vs {:?}", a, b);
        }
    }
}

/// The scene key reads any TOML value: a date, a time, nested arrays and
/// tables, and an array of tables are skipped whole and give the default
/// face, and the rest of the scene still parses.
#[test]
fn scene_font_of_any_toml_type_is_the_default_face() {
    for v in [
        "1979-05-27T07:32:00Z",
        "1979-05-27",
        "07:32:00",
        "[[1, 2], [\"italic\"], { a = [3] }]",
        "{ a = { b = \"italic\" }, c = 1979-05-27 }",
        "-0.5",
        "inf",
    ] {
        let s = Scene::from_toml_str(&format!("font = {v}\n{}", layer(""))).unwrap();
        assert_eq!(s.font, Face::Default, "{v}");
        assert_eq!(s.layers.len(), 1, "{v}");
    }
    let s = Scene::from_toml_str(&format!(
        "{}[[font]]\nx = 1\n[[font]]\ny = \"wave\"\n",
        layer("")
    ))
    .unwrap();
    assert_eq!(s.font, Face::Default);
}
