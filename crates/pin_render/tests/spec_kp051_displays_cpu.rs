//! Independent spec tests for issue #132 (KP-051), GPU-free: SPEC Subphase 5.3 (dual-mode
//! score display) and Subphase 4.6 / D32 (fonts and scene persist placeholders from the bundle).
//!
//! Written from the brief alone (black box): `PersistValues`, `expand_text_with`, bundle fonts
//! through `DisplayFonts` / `compose_with`, and the scripted Apex Circuit bonus and jackpot
//! scenes (`{persist:last_bonus}` / `{persist:last_jackpot}`).
#![allow(clippy::needless_range_loop)]

use pin_assetgen::art::font_sheet;
use pin_assetgen::fonts::{BitmapFont, FONT_5X7, FONT_8X16};
use pin_core::schema::backglass::DmdColor;
use pin_core::schema::table::SceneDef;
use pin_core::script::HostCommandQueue;
use pin_core::{PersistKey, SceneId};
use pin_render::displays::{
    DMD_128X32, DisplayContent, DisplayFonts, DmdFont, DmdFrame, DmdSpec, ImageSet, LcdDrawList,
    LcdItem, LcdSpec, PersistValues, Scene, SceneLibrary, ScoreDisplayConfig, ScoreDisplayModel,
    ScoreState, dmd_text_dots, dmd_text_dots_with, expand_text, expand_text_with, format_score,
};
use proptest::prelude::*;
use std::path::PathBuf;

// ---------------------------------------------------------------------------------------
// PersistValues
// ---------------------------------------------------------------------------------------

fn queue(writes: &[(u16, i64)]) -> HostCommandQueue {
    let mut q = HostCommandQueue::default();
    for &(k, v) in writes {
        q.write_persist(PersistKey(k), v).unwrap();
    }
    q
}

#[test]
fn spec_5_3_persist_values_basics() {
    let d = PersistValues::default();
    assert!(d.is_empty());
    assert_eq!(d.len(), 0);
    assert_eq!(d.get("x"), None);

    let mut p = PersistValues::new(["a", "b", "mode:c"]);
    assert_eq!(p.len(), 3);
    assert!(!p.is_empty());
    assert_eq!(p.get("a"), Some(0));
    assert_eq!(p.get("b"), Some(0));
    assert_eq!(p.get("mode:c"), Some(0));
    assert_eq!(p.get("nope"), None);
    assert_eq!(p.get(""), None);

    assert!(p.set(1, -77));
    assert_eq!(p.get("b"), Some(-77));
    assert_eq!(p.get("a"), Some(0));
    assert!(p.set(2, i64::MAX));
    assert_eq!(p.get("mode:c"), Some(i64::MAX));
    assert!(!p.set(3, 5), "index 3 is out of range");
    assert!(!p.set(u16::MAX, 5));
    assert_eq!(p.len(), 3);

    // Clone / PartialEq / Debug.
    let q = p.clone();
    assert_eq!(p, q);
    assert!(!format!("{p:?}").is_empty());
    let mut r = q.clone();
    r.set(0, 1);
    assert_ne!(p, r);
}

#[test]
fn spec_5_3_persist_values_keeps_at_most_64_names() {
    let p = PersistValues::new((0..100).map(|i| format!("k{i}")));
    assert_eq!(p.len(), 64);
    assert_eq!(p.get("k0"), Some(0));
    assert_eq!(p.get("k63"), Some(0));
    assert_eq!(p.get("k64"), None);
    let mut p = p;
    assert!(p.set(63, 9));
    assert!(!p.set(64, 9));
    assert_eq!(p.get("k63"), Some(9));
}

#[test]
fn spec_5_3_persist_values_apply_commands_in_order_and_report_change() {
    let mut p = PersistValues::new(["a", "b"]);
    assert!(
        !p.apply_commands(&HostCommandQueue::default()),
        "empty queue"
    );
    assert!(p.apply_commands(&queue(&[(0, 5)])));
    assert_eq!(p.get("a"), Some(5));
    assert!(
        !p.apply_commands(&queue(&[(0, 5)])),
        "same value is no change"
    );
    // Later writes win; the order of application is the queue order.
    assert!(p.apply_commands(&queue(&[(1, 1), (1, 2), (1, 3), (0, 9)])));
    assert_eq!((p.get("a"), p.get("b")), (Some(9), Some(3)));
    // Out-of-range writes are ignored and are not a change.
    assert!(!p.apply_commands(&queue(&[(2, 1), (500, 1)])));
    assert_eq!((p.get("a"), p.get("b")), (Some(9), Some(3)));
    // A change and then a revert within one queue: net no change is allowed either way, but
    // the final value must be the last write.
    let _ = p.apply_commands(&queue(&[(0, 100), (0, 9)]));
    assert_eq!(p.get("a"), Some(9));
    // Full queue (8 writes).
    let writes: Vec<(u16, i64)> = (0..8).map(|i| (i % 2, i64::from(i))).collect();
    assert!(p.apply_commands(&queue(&writes)));
    assert_eq!((p.get("a"), p.get("b")), (Some(6), Some(7)));
}

// ---------------------------------------------------------------------------------------
// expand_text_with
// ---------------------------------------------------------------------------------------

fn pv() -> PersistValues {
    let mut p = PersistValues::new(["last_bonus", "neg", "zero", "mode:powerball_mania", "k"]);
    p.set(0, 12_000);
    p.set(1, -5);
    p.set(2, 0);
    p.set(3, 1_234_567);
    p.set(4, 42);
    p
}

fn st() -> ScoreState {
    ScoreState {
        scores: [1_000, 2_000, 3_000, 4_000],
        players: 3,
        current_player: 1,
        ball: 2,
        credits: 7,
    }
}

#[test]
fn spec_5_3_expand_persist_known_keys() {
    let (s, p) = (st(), pv());
    assert_eq!(expand_text_with("+{persist:last_bonus}", &s, &p), "+12,000");
    assert_eq!(expand_text_with("{persist:neg}", &s, &p), "-5");
    assert_eq!(expand_text_with("{persist:zero}", &s, &p), "0");
    assert_eq!(expand_text_with("{persist:k}{persist:k}", &s, &p), "4242");
    // A key with a colon in it.
    assert_eq!(
        expand_text_with("[{persist:mode:powerball_mania}]", &s, &p),
        "[1,234,567]"
    );
    assert_eq!(format_score(12_000), "12,000");
}

#[test]
fn spec_5_3_expand_persist_unknown_forms_stay_as_written() {
    let (s, p) = (st(), pv());
    for text in [
        "{persist:undeclared}",
        "{persist:}",
        "{persist:last_bonus",
        "{persist:",
        "x{persist:",
        "{persist}",
        "{persist:LAST_BONUS}",
        "{ persist:k}",
        "{persist :k}",
        "{persist:k }",
        "{unknown}",
        "{}",
        "{",
        "}",
        "a{b",
        "{{",
        "}}",
    ] {
        assert_eq!(expand_text_with(text, &s, &p), text, "{text:?}");
    }
    // Rest of the text after an undeclared key still expands.
    assert_eq!(
        expand_text_with("{persist:nope} {persist:k}", &s, &p),
        "{persist:nope} 42"
    );
}

#[test]
fn spec_5_3_expand_persist_nested_braces_do_not_panic_and_are_stable() {
    let (s, p) = (st(), pv());
    for text in [
        "{persist:{persist:k}}",
        "{{persist:k}}",
        "{persist:k}}",
        "{{persist:k}",
        "{persist:k{persist:k}",
        "{persist:{}",
        "{persist:}}",
    ] {
        let a = expand_text_with(text, &s, &p);
        let b = expand_text_with(text, &s, &p);
        assert_eq!(a, b, "deterministic {text:?}");
        assert!(a.len() <= text.len() + 26 * text.matches('{').count());
    }
    // The first '}' ends the name: "{persist:k}}" -> value then a stray brace.
    assert_eq!(expand_text_with("{persist:k}}", &s, &p), "42}");
}

#[test]
fn spec_5_3_expand_persist_mixes_with_older_placeholders() {
    let (s, p) = (st(), pv());
    let plain = [
        "{score}",
        "{score1}",
        "{score2}",
        "{score3}",
        "{score4}",
        "{player}",
        "{ball}",
        "{credits}",
    ];
    for ph in plain {
        let with = expand_text_with(&format!("<{ph}|{{persist:last_bonus}}>"), &s, &p);
        let base = expand_text(&format!("<{ph}|>"), &s);
        let (l, r) = base.split_once('|').unwrap();
        assert_eq!(with, format!("{l}|12,000{r}"), "{ph}");
        // The older placeholders are unchanged by the persist-aware expander.
        assert_eq!(expand_text_with(ph, &s, &p), expand_text(ph, &s), "{ph}");
    }
    assert_eq!(expand_text("{persist:k}", &s), "{persist:k}");
    let t = "BALL {ball} CR {credits} +{persist:last_bonus} {score1} {wat}";
    let got = expand_text_with(t, &s, &p);
    assert!(got.contains("+12,000"));
    assert!(got.ends_with(" {wat}"));
    assert_eq!(
        got.replace("+12,000", "+{persist:last_bonus}"),
        expand_text(t, &s)
    );
}

#[test]
fn spec_5_3_expand_text_is_the_empty_persist_case() {
    let s = st();
    for t in [
        "",
        "plain",
        "{score} {persist:a}",
        "{ball}{",
        "{persist:k}",
        "é{score2}日本",
    ] {
        assert_eq!(
            expand_text(t, &s),
            expand_text_with(t, &s, &PersistValues::default()),
            "{t:?}"
        );
    }
}

fn piece() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "{",
        "}",
        ":",
        "persist",
        "persist:",
        "{persist:",
        "{persist:k}",
        "{persist:neg}",
        "{persist:mode:powerball_mania}",
        "k",
        "a",
        "0",
        "7",
        "{score}",
        "{score3}",
        "{ball}",
        "{credits}",
        "{player}",
        " ",
        "é",
        "日本",
        "😀",
        "\u{0}",
        "\n",
    ])
}

fn text_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(piece(), 0..24).prop_map(|v| v.concat())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1500, ..ProptestConfig::default() })]

    #[test]
    fn spec_5_3_expand_with_never_panics_and_output_is_bounded(text in text_strategy(), any_text in ".{0,80}") {
        let (s, p) = (st(), pv());
        for t in [&text, &any_text] {
            let out = expand_text_with(t, &s, &p);
            prop_assert!(out.len() <= t.len() + 26 * t.matches('{').count(), "{t:?} -> {out:?}");
        }
    }

    #[test]
    fn spec_5_3_expand_with_empty_persist_equals_expand_text(text in text_strategy(), any_text in ".{0,80}") {
        let s = st();
        for t in [&text, &any_text] {
            prop_assert_eq!(expand_text_with(t, &s, &PersistValues::default()), expand_text(t, &s));
        }
    }

    #[test]
    fn spec_5_3_expand_text_without_open_brace_is_unchanged(text in "[^{]{0,80}") {
        let (s, p) = (st(), pv());
        prop_assert_eq!(expand_text_with(&text, &s, &p), text.clone());
        prop_assert_eq!(expand_text(&text, &s), text);
    }

    #[test]
    fn spec_5_3_expand_declared_key_equals_manual_replacement(
        prefix in "[^{}]{0,20}",
        suffix in "[^{}]{0,20}",
        value in any::<i64>(),
        which in 0usize..3,
    ) {
        let names = ["k", "last_bonus", "mode:powerball_mania"];
        let mut p = PersistValues::new(names);
        p.set(which as u16, value);
        let name = names[which];
        let text = format!("{prefix}{{persist:{name}}}{suffix}");
        let want = format!("{prefix}{}{suffix}", format_score(value));
        prop_assert_eq!(expand_text_with(&text, &st(), &p), want);
        // Twice in one text.
        let text2 = format!("{text}{text}");
        let want2 = format!("{prefix}{v}{suffix}{prefix}{v}{suffix}", v = format_score(value));
        prop_assert_eq!(expand_text_with(&text2, &st(), &p), want2);
    }
}

// ---------------------------------------------------------------------------------------
// D32: bundle fonts replace the DMD font (analytic pixel test first, R12 / D30)
// ---------------------------------------------------------------------------------------

fn font_with_solid(layout: &BitmapFont, ch: char) -> BitmapFont {
    let img = font_sheet(layout);
    let (w, mut px) = (img.width, img.data);
    let (cw, chh) = (layout.width() + 1, layout.height() + 1);
    let i = u32::from(ch) - 32;
    let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * chh);
    for y in 0..layout.height() {
        for x in 0..layout.width() {
            px[((y0 + y) * w + x0 + x) as usize] = 255;
        }
    }
    BitmapFont::from_sheet_gray(layout, img.width, img.height, &px).expect("sheet parses")
}

fn text_scene(extra: &str) -> Scene {
    Scene::from_toml_str(&format!(
        "schema_version = 1\n[[layers]]\nkind = \"text\"\n{extra}\n"
    ))
    .unwrap_or_else(|e| panic!("scene: {e}"))
}

fn lit(f: &DmdFrame, x: u32, y: u32) -> bool {
    f.get(x, y) != [0, 0, 0]
}

fn lit_bbox(f: &DmdFrame) -> (u32, u32, u32, u32) {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..f.height {
        for x in 0..f.width {
            if lit(f, x, y) {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    assert!(x0 != u32::MAX, "nothing lit");
    (x0, y0, x1, y1)
}

/// Shared body: the bundle font replaces the glyph of `Z`; `A` is the built-in glyph.
fn check_bundle_font(font: &BitmapFont, scene_extra: &str, five: bool) {
    let (w, h) = (font.width(), font.height());
    let scene = text_scene(scene_extra);
    let builtin = DisplayFonts::builtin();
    let solid_font = font_with_solid(font, 'Z');
    let fonts = if five {
        DisplayFonts::builtin().with_5x7(solid_font.clone())
    } else {
        DisplayFonts::builtin().with_8x16(solid_font.clone())
    };
    let (sc, im, pv) = (
        ScoreState::default(),
        ImageSet::new(),
        PersistValues::default(),
    );
    let base = DmdFrame::compose(&DMD_128X32, &scene, 0, &sc, &im);
    let base_with = DmdFrame::compose_with(&DMD_128X32, &scene, 0, &sc, &im, &builtin, &pv);
    assert_eq!(base, base_with, "compose == compose_with(builtin, empty)");
    let got = DmdFrame::compose_with(&DMD_128X32, &scene, 0, &sc, &im, &fonts, &pv);

    // The Z cell is the top-left of the lit area: a full, solid w x h block.
    let (x0, y0, x1, y1) = lit_bbox(&got);
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            assert!(lit(&got, x, y), "Z block dot ({x},{y}) must be lit");
        }
    }
    // Text is "ZA": width 2w + 1 spacing; nothing lit outside the two cells.
    assert!(
        x1 - x0 <= 2 * w + 1 && y1 - y0 <= h,
        "nothing lit outside the two cells"
    );
    // Gap column between the cells is unlit.
    for y in y0..y0 + h {
        assert!(!lit(&got, x0 + w, y), "gap dot at row {y}");
    }
    // The A cell equals the built-in A glyph dot for dot.
    let a = font.glyph('A').unwrap();
    for y in 0..h {
        for x in 0..w {
            assert_eq!(
                lit(&got, x0 + w + 1 + x, y0 + y),
                a.pixel(x, y),
                "A dot ({x},{y})"
            );
        }
    }
    // Everything the bundle changes is inside the Z cell, and something does change.
    let mut changed = 0;
    for y in 0..got.height {
        for x in 0..got.width {
            if got.get(x, y) != base.get(x, y) {
                changed += 1;
                assert!(
                    (x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y),
                    "dot ({x},{y}) changed outside the Z cell"
                );
            }
        }
    }
    assert!(changed > 0, "the bundle font must change the frame");
    // The built-in frame's Z cell is not solid (so the test can fail).
    let z = font.glyph('Z').unwrap();
    assert!(!z.is_blank());
    assert!((0..h).any(|y| (0..w).any(|x| !z.pixel(x, y))));
}

#[test]
fn spec_4_6_d32_bundle_5x7_font_renders_in_dmd_text() {
    check_bundle_font(
        FONT_5X7,
        "text = \"ZA\"\nsize = 0.21875\nfont = \"5x7\"",
        true,
    );
}

#[test]
fn spec_4_6_d32_bundle_8x16_font_renders_in_dmd_text() {
    check_bundle_font(
        FONT_8X16,
        "text = \"ZA\"\nsize = 0.5\nfont = \"8x16\"",
        false,
    );
}

#[test]
fn spec_4_6_d32_bundle_font_of_the_other_size_does_not_leak() {
    // A 5x7 bundle font must not affect an 8x16 layer and vice versa.
    let scene8 = text_scene("text = \"ZA\"\nsize = 0.5\nfont = \"8x16\"");
    let scene5 = text_scene("text = \"ZA\"\nsize = 0.21875\nfont = \"5x7\"");
    let (sc, im, pv) = (
        ScoreState::default(),
        ImageSet::new(),
        PersistValues::default(),
    );
    let f5 = DisplayFonts::builtin().with_5x7(font_with_solid(FONT_5X7, 'Z'));
    let f8 = DisplayFonts::builtin().with_8x16(font_with_solid(FONT_8X16, 'Z'));
    let c =
        |s: &Scene, f: &DisplayFonts| DmdFrame::compose_with(&DMD_128X32, s, 0, &sc, &im, f, &pv);
    let b = DisplayFonts::builtin();
    assert_eq!(c(&scene8, &f5), c(&scene8, &b));
    assert_eq!(c(&scene5, &f8), c(&scene5, &b));
    assert_ne!(c(&scene8, &f8), c(&scene8, &b));
    assert_ne!(c(&scene5, &f5), c(&scene5, &b));
}

#[test]
fn spec_4_6_d32_display_fonts_accessors_and_default() {
    let b = DisplayFonts::builtin();
    let d = DisplayFonts::default();
    for code in 32u32..=126 {
        let ch = char::from_u32(code).unwrap();
        for (x, y) in [(b.font_5x7(), FONT_5X7), (b.font_8x16(), FONT_8X16)] {
            assert_eq!(x.width(), y.width());
            for yy in 0..y.height() {
                for xx in 0..y.width() {
                    assert_eq!(
                        x.glyph(ch).unwrap().pixel(xx, yy),
                        y.glyph(ch).unwrap().pixel(xx, yy)
                    );
                }
            }
        }
        assert_eq!(
            d.font_5x7().glyph(ch).unwrap().is_blank(),
            b.font_5x7().glyph(ch).unwrap().is_blank()
        );
    }
    let custom = font_with_solid(FONT_5X7, 'Z');
    let f = b.clone().with_5x7(custom);
    assert!(f.font_5x7().glyph('Z').unwrap().pixel(0, 1));
    assert!(
        !FONT_5X7.glyph('Z').unwrap().pixel(0, 1),
        "built-in untouched"
    );
    assert!(!format!("{f:?}").is_empty());
}

#[test]
fn spec_4_6_d32_dmd_text_dots_with_agrees_with_the_glyph_size() {
    let b = DisplayFonts::builtin();
    let f5 = DisplayFonts::builtin().with_5x7(font_with_solid(FONT_5X7, 'Z'));
    let f8 = DisplayFonts::builtin().with_8x16(font_with_solid(FONT_8X16, 'Z'));
    for text in ["", "A", "ZA", "HELLO 1,234", "é"] {
        for scale in 1..=4u32 {
            for (font, glyph_font) in [(DmdFont::Font5x7, FONT_5X7), (DmdFont::Font8x16, FONT_8X16)]
            {
                let want = (
                    glyph_font.text_width(text) * scale,
                    glyph_font.height() * scale,
                );
                assert_eq!(
                    dmd_text_dots_with(text, font, scale, &b),
                    want,
                    "{text:?} x{scale}"
                );
                assert_eq!(dmd_text_dots_with(text, font, scale, &f5), want);
                assert_eq!(dmd_text_dots_with(text, font, scale, &f8), want);
                assert_eq!(dmd_text_dots(text, font, scale), want);
            }
        }
    }
    assert_eq!(dmd_text_dots_with("ZA", DmdFont::Font5x7, 1, &b), (11, 7));
}

fn model_with_scene(extra: &str) -> ScoreDisplayModel {
    let defs = vec![SceneDef {
        id: "scene_t".into(),
        file: "display/t.toml".into(),
    }];
    let doc = format!("schema_version = 1\n[[layers]]\nkind = \"text\"\n{extra}\n");
    let lib = SceneLibrary::load(&defs, |_| Ok(doc.clone().into_bytes())).expect("library");
    ScoreDisplayModel::new(ScoreDisplayConfig::Dmd(DMD_128X32), lib)
}

fn dmd_of(c: DisplayContent) -> DmdFrame {
    match c {
        DisplayContent::Dmd(f) => f,
        DisplayContent::Lcd(_) => panic!("expected a DMD frame"),
    }
}

#[test]
fn spec_4_6_d32_score_display_model_set_fonts_is_used_by_compose() {
    let extra = "text = \"ZA\"\nsize = 0.21875\nfont = \"5x7\"";
    let mut model = model_with_scene(extra);
    let mut q = HostCommandQueue::default();
    q.show_scene(SceneId(0)).unwrap();
    model.apply_commands(&q, 100);
    let before = dmd_of(model.compose(100));
    assert!(before.lit_count() > 0);

    let fonts = DisplayFonts::builtin().with_5x7(font_with_solid(FONT_5X7, 'Z'));
    model.set_fonts(fonts.clone());
    assert!(model.fonts().font_5x7().glyph('Z').unwrap().pixel(0, 1));
    let after = dmd_of(model.compose(100));
    assert_ne!(before, after, "bundle font picked up by compose");
    let want = DmdFrame::compose_with(
        &DMD_128X32,
        &text_scene(extra),
        0,
        &ScoreState::default(),
        &ImageSet::new(),
        &fonts,
        &PersistValues::default(),
    );
    assert_eq!(after, want);
    // Back to built-in.
    model.set_fonts(DisplayFonts::builtin());
    assert_eq!(dmd_of(model.compose(100)), before);
}

// ---------------------------------------------------------------------------------------
// LCD draw list persist expansion (compose_with)
// ---------------------------------------------------------------------------------------

#[test]
fn spec_5_3_lcd_compose_with_expands_persist_text() {
    let scene = text_scene("text = \"+{persist:k}\"\nsize = 0.2");
    let spec = LcdSpec::new(1920, 1080).unwrap();
    let (sc, im) = (ScoreState::default(), ImageSet::new());
    let mut p = PersistValues::new(["k"]);
    p.set(0, 12_000);
    let texts = |l: &LcdDrawList| -> Vec<String> {
        l.items
            .iter()
            .filter_map(|i| match i {
                LcdItem::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };
    let with = LcdDrawList::compose_with(&spec, &scene, 0, &sc, &im, &p);
    assert_eq!(texts(&with), vec!["+12,000".to_string()]);
    let plain = LcdDrawList::compose(&spec, &scene, 0, &sc, &im);
    assert_eq!(texts(&plain), vec!["+{persist:k}".to_string()]);
    let empty = LcdDrawList::compose_with(&spec, &scene, 0, &sc, &im, &PersistValues::default());
    assert_eq!(empty, plain);
}

// ---------------------------------------------------------------------------------------
// Persist placeholder with no declared names; scripted Apex Circuit scenes
// ---------------------------------------------------------------------------------------

#[test]
fn spec_5_3_compose_without_persist_names_leaves_the_literal_text() {
    let extra = "text = \"A {persist:x}\"\nsize = 0.21875\nfont = \"5x7\"";
    let mut model = model_with_scene(extra);
    let mut q = HostCommandQueue::default();
    q.show_scene(SceneId(0)).unwrap();
    q.write_persist(PersistKey(0), 5).unwrap();
    model.apply_commands(&q, 0);
    let got = dmd_of(model.compose(10));
    // The reference: the same text drawn directly as characters (no placeholder logic).
    let direct = DmdFrame::compose(
        &DMD_128X32,
        &text_scene("text = \"A {persist:x}\"\nsize = 0.21875\nfont = \"5x7\""),
        10,
        &ScoreState::default(),
        &ImageSet::new(),
    );
    assert_eq!(got, direct);
    assert!(got.lit_count() > 0);
    // And it really is the literal characters: wider than the expanded "A 5".
    let (x0, _, x1, _) = lit_bbox(&got);
    assert!(x1 - x0 > FONT_5X7.text_width("A 5"));
    // An undeclared name with declared others also stays literal.
    model.set_persist_names(["y"]);
    assert_eq!(dmd_of(model.compose(10)), got);
}

fn apex_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tables/apex_circuit")
}

struct Apex {
    keys: Vec<String>,
    defs: Vec<SceneDef>,
}

fn apex() -> Apex {
    let text = std::fs::read_to_string(apex_dir().join("table.toml")).expect("table.toml");
    let t: toml::Table = text.parse().expect("table.toml parses");
    let keys = t["persist"]["keys"]
        .as_array()
        .expect("persist.keys")
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    let defs = t["scenes"]
        .as_array()
        .expect("scenes")
        .iter()
        .map(|s| SceneDef {
            id: s["id"].as_str().unwrap().to_owned(),
            file: s["file"].as_str().unwrap().to_owned(),
        })
        .collect();
    Apex { keys, defs }
}

fn read_scene(file: &str) -> String {
    std::fs::read_to_string(apex_dir().join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

#[test]
fn spec_5_3_apex_persist_keys_end_with_last_jackpot_after_last_bonus() {
    let a = apex();
    let bonus = a
        .keys
        .iter()
        .position(|k| k == "last_bonus")
        .expect("last_bonus");
    let jackpot = a
        .keys
        .iter()
        .position(|k| k == "last_jackpot")
        .expect("last_jackpot");
    assert_eq!(jackpot, a.keys.len() - 1, "last_jackpot is last");
    assert_eq!(jackpot, bonus + 1, "last_jackpot directly after last_bonus");
    // Existing indices unchanged.
    let old = [
        "ball",
        "game_state",
        "high_score",
        "games_played",
        "firewall_save_count",
        "apex_jackpot_count",
        "skill_shot_count",
        "mode:powerball_mania",
        "mode:combo_chain",
        "combo_level",
        "overdrive_ready",
        "match_digit",
        "replays",
        "last_bonus",
    ];
    assert_eq!(&a.keys[..old.len()], &old);
    assert!(a.keys.len() <= 64);
}

#[test]
fn spec_5_3_apex_scene_files_show_the_persist_amount_not_total_score() {
    for (file, title, key) in [
        ("display/scene_bonus.toml", "BONUS", "last_bonus"),
        (
            "display/scene_apex_jackpot.toml",
            "APEX JACKPOT",
            "last_jackpot",
        ),
    ] {
        let s = read_scene(file);
        assert!(
            !s.contains("TOTAL {score}"),
            "{file}: still shows TOTAL {{score}}"
        );
        assert!(s.contains(title), "{file}");
        assert!(s.contains(&format!("+{{persist:{key}}}")), "{file}");
        // The award now fades over the moving reel and stays legible.
        let scene = Scene::from_toml_str(&s).unwrap();
        let amount = scene
            .layers
            .iter()
            .find(|layer| {
                layer.kind == pin_render::displays::LayerKind::Text(format!("+{{persist:{key}}}"))
            })
            .expect("award layer");
        assert_eq!(amount.start_ms, 145, "{file}");
        assert_eq!(amount.fade_in_ms, 120, "{file}");
        assert_eq!(
            (amount.blink_ms, amount.end_ms, amount.fade_out_ms),
            (0, 0, 0),
            "{file}"
        );
    }
}

/// A one-scene-per-table-scene library whose `replace_file` content has `from` replaced by `to`.
fn library(a: &Apex, replace_file: &str, from: &str, to: &str) -> SceneLibrary {
    SceneLibrary::load(&a.defs, |file| {
        let mut s = std::fs::read_to_string(apex_dir().join(file)).map_err(|e| e.to_string())?;
        if file == replace_file {
            s = s.replace(from, to);
        }
        Ok(s.into_bytes())
    })
    .expect("apex scenes load")
}

fn apex_model(a: &Apex, lib: SceneLibrary) -> ScoreDisplayModel {
    let mut m = ScoreDisplayModel::new(ScoreDisplayConfig::Dmd(DMD_128X32), lib);
    m.set_persist_names(a.keys.clone());
    m
}

fn run_apex_scene(scene_id: &str, file: &str, key: &str) {
    let a = apex();
    let key_idx = a.keys.iter().position(|k| k == key).unwrap() as u16;
    let scene = SceneId(a.defs.iter().position(|d| d.id == scene_id).unwrap() as u16);
    let placeholder = format!("{{persist:{key}}}");
    let value = if key == "last_bonus" { 12_000 } else { 37_000 };
    let other = 45_000;
    let literal = |v: i64| format_score(v);

    let drive = |m: &mut ScoreDisplayModel, v: Option<i64>, now: u64| {
        let mut q = HostCommandQueue::default();
        if let Some(v) = v {
            q.write_persist(PersistKey(key_idx), v).unwrap();
        }
        q.show_scene(scene).unwrap();
        m.apply_commands(&q, now);
    };
    let frames = |m: &ScoreDisplayModel, now: u64| -> Vec<DmdFrame> {
        (0..2000u64)
            .step_by(10)
            .map(|t| dmd_of(m.clone().compose(now + t)))
            .collect()
    };

    let now = 5_000;
    let mut model = apex_model(&a, library(&a, "", "", ""));
    drive(&mut model, Some(value), now);
    let shown = frames(&model, now);

    // Reference: the literal amount in the scene text, no placeholder involved.
    let mut reference = apex_model(&a, library(&a, file, &placeholder, &literal(value)));
    drive(&mut reference, None, now);
    let want = frames(&reference, now);
    assert_eq!(shown.len(), want.len());
    for (i, (g, w)) in shown.iter().zip(&want).enumerate() {
        assert_eq!(
            g,
            w,
            "{scene_id}: frame at +{} ms differs from the literal reference",
            i * 10
        );
    }

    // A different amount differs (in the visible phase), and so does never having written.
    let mut other_model = apex_model(&a, library(&a, "", "", ""));
    drive(&mut other_model, Some(other), now);
    let other_frames = frames(&other_model, now);
    let mut unwritten = apex_model(&a, library(&a, "", "", ""));
    drive(&mut unwritten, None, now);
    let before = frames(&unwritten, now);
    let diff_other = shown
        .iter()
        .zip(&other_frames)
        .filter(|(a, b)| a != b)
        .count();
    let diff_before = shown.iter().zip(&before).filter(|(a, b)| a != b).count();
    assert!(
        diff_other >= 5,
        "{scene_id}: only {diff_other} frames show the amount"
    );
    assert!(
        diff_before >= 5,
        "{scene_id}: only {diff_before} frames differ from unwritten"
    );
    // The frames that differ are exactly the visible phase of the amount layer: compare the
    // reference with the 45,000 literal.
    let mut ref_other = apex_model(&a, library(&a, file, &placeholder, &literal(other)));
    drive(&mut ref_other, None, now);
    assert_eq!(frames(&ref_other, now), other_frames, "{scene_id}: 45,000");
    // Visible frames carry more lit dots than the title-only phase.
    let max_lit = shown.iter().map(DmdFrame::lit_count).max().unwrap();
    let min_lit = shown.iter().map(DmdFrame::lit_count).min().unwrap();
    assert!(max_lit > min_lit);

    // The write is visible on the same running scene: write after the scene started.
    let mut live = apex_model(&a, library(&a, "", "", ""));
    drive(&mut live, None, now);
    let t_vis = (0..2000u64)
        .step_by(10)
        .find(|&t| shown[(t / 10) as usize] != before[(t / 10) as usize])
        .expect("a visible time");
    let early = dmd_of(live.compose(now + t_vis));
    let mut q = HostCommandQueue::default();
    q.write_persist(PersistKey(key_idx), value).unwrap();
    live.apply_commands(&q, now);
    let late = dmd_of(live.compose(now + t_vis));
    assert_ne!(
        early, late,
        "a persist write changes the next composed frame"
    );
    assert_eq!(late, shown[(t_vis / 10) as usize]);
}

#[test]
fn spec_5_3_apex_bonus_scene_shows_the_awarded_bonus() {
    run_apex_scene("scene_bonus", "display/scene_bonus.toml", "last_bonus");
}

#[test]
fn spec_5_3_apex_jackpot_scene_shows_the_awarded_jackpot() {
    run_apex_scene(
        "scene_apex_jackpot",
        "display/scene_apex_jackpot.toml",
        "last_jackpot",
    );
}

#[test]
fn spec_5_3_apex_bonus_and_jackpot_keys_are_independent() {
    let a = apex();
    let (b, j) = (
        a.keys.iter().position(|k| k == "last_bonus").unwrap(),
        a.keys.iter().position(|k| k == "last_jackpot").unwrap(),
    );
    let mut p = PersistValues::new(a.keys.clone());
    p.apply_commands(&queue(&[(b as u16, 12_000), (j as u16, 37_000)]));
    assert_eq!(p.get("last_bonus"), Some(12_000));
    assert_eq!(p.get("last_jackpot"), Some(37_000));
    let s = ScoreState::default();
    assert_eq!(expand_text_with("+{persist:last_bonus}", &s, &p), "+12,000");
    assert_eq!(
        expand_text_with("+{persist:last_jackpot}", &s, &p),
        "+37,000"
    );
}

#[test]
fn spec_5_3_model_persist_accessors_and_names_reset() {
    let mut m = ScoreDisplayModel::new(ScoreDisplayConfig::Dmd(DMD_128X32), SceneLibrary::new());
    assert!(m.persist().is_empty());
    m.set_persist_names(["a", "b"]);
    assert_eq!(m.persist().len(), 2);
    m.persist_mut().set(0, 9);
    assert_eq!(m.persist().get("a"), Some(9));
    m.apply_commands(&queue(&[(1, 4)]), 0);
    assert_eq!(m.persist().get("b"), Some(4));
    m.set_persist_names(["a", "b"]);
    assert_eq!(m.persist().get("a"), Some(0), "names reset the values");
    assert_eq!(m.persist().get("b"), Some(0));
    // DmdSpec for a second geometry keeps working with persist text.
    let spec = DmdSpec::new(192, 64, DmdColor::Red).unwrap();
    let scene = text_scene("text = \"{persist:a}\"");
    let _ = DmdFrame::compose_with(
        &spec,
        &scene,
        0,
        &ScoreState::default(),
        &ImageSet::new(),
        &DisplayFonts::builtin(),
        m.persist(),
    );
}
