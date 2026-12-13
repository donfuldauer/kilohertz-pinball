//! 5.3 Implementer tests, GPU-free: score formatting, scenes, DMD frames,
//! LCD draw lists, routing, change detection and shader validation.

use pin_core::schema::backglass::{
    BackglassManifest, DmdColor, DmdConfig, LampMask, LcdConfig, ScoreDisplay, ScoreDisplayMode,
    Translite, TransliteLayer,
};
use pin_core::schema::table::{LampKind, SceneDef};
use pin_core::script::HostCommandQueue;
use pin_core::{LampId, SceneId};
use pin_render::displays::*;
use pin_render::topology::{
    DEFAULT_BACKGLASS_PIP, DEFAULT_SCORE_PIP, DisplayInfo, Rect, SurfaceRole, TopologyMode,
    plan_topology,
};
use proptest::prelude::*;

// ---------- score formatting ----------

#[test]
fn format_score_examples() {
    assert_eq!(format_score(0), "0");
    assert_eq!(format_score(7), "7");
    assert_eq!(format_score(999), "999");
    assert_eq!(format_score(1000), "1,000");
    assert_eq!(format_score(123_456), "123,456");
    assert_eq!(format_score(1_234_567), "1,234,567");
    assert_eq!(format_score(-1_234_567), "-1,234,567");
    assert_eq!(format_score(-999), "-999");
    assert_eq!(format_score(i64::MAX), "9,223,372,036,854,775,807");
    assert_eq!(format_score(i64::MIN), "-9,223,372,036,854,775,808");
    assert_eq!(format_score_with(1_234_567, None), "1234567");
    assert_eq!(format_score_with(1_234_567, Some('.')), "1.234.567");
}

proptest! {
    #[test]
    fn format_score_roundtrips_and_groups(score in any::<i64>()) {
        let s = format_score(score);
        let digits: String = s.chars().filter(|c| *c != ',').collect();
        prop_assert_eq!(digits.parse::<i64>().unwrap(), score);
        let body = s.strip_prefix('-').unwrap_or(&s);
        prop_assert_eq!(s.starts_with('-'), score < 0);
        let groups: Vec<&str> = body.split(',').collect();
        prop_assert!(!groups[0].is_empty() && groups[0].len() <= 3);
        prop_assert!(!groups[0].starts_with('0') || body == "0");
        for g in &groups[1..] {
            prop_assert_eq!(g.len(), 3);
        }
        prop_assert_eq!(format_score_with(score, None), score.to_string());
    }

    #[test]
    fn score_lines_cover_players(scores in prop::array::uniform4(any::<i64>()),
                                 players in 0u8..8, current in 0u8..8, ball in 0u8..6, credits in 0u32..100) {
        let st = ScoreState { scores, players, current_player: current, ball, credits };
        let l = score_lines(&st);
        let n = usize::from(players).clamp(1, 4);
        prop_assert_eq!(l.rows.len(), n);
        prop_assert_eq!(l.rows.iter().filter(|r| r.current).count(), 1);
        for (i, r) in l.rows.iter().enumerate() {
            prop_assert_eq!(r.player as usize, i + 1);
            prop_assert_eq!(&r.text, &format_score(scores[i]));
        }
        prop_assert!(!l.status.is_empty());
        let layout = score_view_layout(&st);
        prop_assert_eq!(layout.len(), n + 1);
        for t in &layout {
            prop_assert!(t.x >= 0.0 && t.x <= 1.0 && t.y >= 0.0 && t.y <= 1.0 && t.size > 0.0);
        }
    }

    #[test]
    fn scene_parser_survives_random_bytes(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        let _ = Scene::from_bytes(&bytes);
    }

    #[test]
    fn scene_parser_survives_mutated_scenes(idx in 0usize..6, pos in 0usize..4000, byte in any::<u8>()) {
        let mut text = PLACEHOLDER_SCENES[idx].1.as_bytes().to_vec();
        let p = pos % text.len();
        text[p] = byte;
        let _ = Scene::from_bytes(&text);
    }

    #[test]
    fn color_parser_never_panics(s in ".{0,10}") {
        if let Some(c) = parse_color(&s) {
            prop_assert_eq!(format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]), s.to_ascii_lowercase());
        }
    }

    #[test]
    fn fit_aspect_is_inside_and_maximal(x in -500i32..500, y in -500i32..500, w in 1u32..4000, h in 1u32..4000,
                                        aw in 1u32..2000, ah in 1u32..2000) {
        let vp = Rect::new(x, y, w, h);
        let r = fit_aspect(vp, aw, ah);
        prop_assert!(vp.contains(&r));
        // One side fills the viewport.
        prop_assert!(r.w == w || r.h == h);
        // Aspect within rounding.
        let err = (f64::from(r.w) * f64::from(ah) - f64::from(r.h) * f64::from(aw)).abs();
        prop_assert!(err <= f64::from(aw.max(ah)), "{r:?} vs {aw}:{ah}");
    }

    #[test]
    fn layer_state_opacity_bounded(t in 0u64..10_000, start in 0u64..3000, blink in 0u64..500,
                                   fade_in in 0u64..1000, fade_out in 0u64..1000, alpha in 0.0f32..=1.0) {
        let text = format!(
            "schema_version = 1\nduration_ms = 5000\n[[layers]]\nkind = \"rect\"\nalpha = {alpha}\nstart_ms = {start}\nblink_ms = {blink}\nfade_in_ms = {fade_in}\nfade_out_ms = {fade_out}\nfrom = [0.0, 0.0]\nmove_ms = 500\nx = 1.0\ny = 1.0\n");
        let s = Scene::from_toml_str(&text).unwrap();
        if let Some(st) = s.layers[0].state_at(t, s.duration_ms) {
            prop_assert!(st.opacity > 0.0 && st.opacity <= alpha + 1e-6);
            prop_assert!((0.0..=1.0).contains(&st.x) && (0.0..=1.0).contains(&st.y));
            prop_assert!(t >= start && t < 5000);
        }
    }
}

#[test]
fn score_state_applies_commands() {
    let mut st = ScoreState::default();
    let mut q = HostCommandQueue::default();
    assert!(!st.apply_commands(&q));
    q.set_score(0, 1500).unwrap();
    q.set_score(2, 99).unwrap();
    q.set_score(9, 5).unwrap();
    assert!(st.apply_commands(&q));
    assert_eq!(st.scores, [1500, 0, 99, 0]);
    assert_eq!(st.players, 3);
    assert!(!st.apply_commands(&q));
}

#[test]
fn score_status_lines() {
    let mut st = ScoreState {
        credits: 3,
        ..ScoreState::default()
    };
    assert_eq!(score_lines(&st).status, "CREDITS 3");
    st.ball = 2;
    assert_eq!(score_lines(&st).status, "BALL 2  CREDITS 3");
    st.players = 3;
    st.current_player = 1;
    assert_eq!(score_lines(&st).status, "PLAYER 2  BALL 2");
}

#[test]
fn expand_text_placeholders() {
    let st = ScoreState {
        scores: [1234, 5, 6, 7],
        players: 2,
        current_player: 1,
        ball: 3,
        credits: 9,
    };
    assert_eq!(
        expand_text(
            "{score} {score1} {score4} P{player} B{ball} C{credits} {x} {",
            &st
        ),
        "5 1,234 7 P2 B3 C9 {x} {"
    );
    assert_eq!(expand_text("plain", &st), "plain");
}

// ---------- scenes ----------

#[test]
fn placeholder_scenes_parse_and_cover_brief() {
    for (id, text) in PLACEHOLDER_SCENES {
        let s = Scene::from_toml_str(text).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(!s.layers.is_empty(), "{id}");
    }
    for needed in [
        "scene_powerball_mania",
        "scene_attract",
        "scene_score",
        "scene_game_over",
    ] {
        assert!(placeholder_scene(needed).is_some(), "{needed}");
    }
    assert!(placeholder_scene("nope").is_none());
    let lib = SceneLibrary::placeholders();
    assert_eq!(lib.len(), PLACEHOLDER_SCENES.len());
    assert_eq!(lib.id_of("scene_score"), Some(SceneId(1)));
    assert_eq!(lib.name(SceneId(3)), Some("scene_powerball_mania"));
}

#[test]
fn scene_validation_errors() {
    let bad = [
        ("schema_version = 2", "SchemaVersion"),
        ("schema_version = 1\nfoo = 1", "Parse"),
        ("schema_version = 1\nbackground = \"red\"", "Invalid"),
        ("schema_version = 1\nrepeat = true", "Invalid"),
        ("schema_version = 1\nduration_ms = 99999999", "Invalid"),
        ("schema_version = 1\n[[layers]]\nkind = \"text\"", "Invalid"),
        (
            "schema_version = 1\n[[layers]]\nkind = \"image\"",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"rect\"\ntext = \"x\"",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"text\"\ntext = \"x\"\nfile = \"a\"",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"rect\"\nx = 9.0",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"rect\"\nw = -1.0",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"text\"\ntext = \"a\"\nsize = 0.0",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"rect\"\nalpha = 2.0",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"rect\"\nblink_ms = 99999999",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"rect\"\ncolor = \"#12345\"",
            "Invalid",
        ),
        (
            "schema_version = 1\n[[layers]]\nkind = \"rect\"\nfrom = [9.0, 0.0]",
            "Invalid",
        ),
        ("schema_version = 1\n[[layers]]\nkind = \"blob\"", "Parse"),
    ];
    for (text, kind) in bad {
        let e = Scene::from_toml_str(text).unwrap_err();
        assert!(format!("{e:?}").starts_with(kind), "{text}: {e:?}");
        assert!(!e.to_string().is_empty());
    }
    let long = format!(
        "schema_version = 1\n[[layers]]\nkind = \"text\"\ntext = \"{}\"",
        "a".repeat(MAX_TEXT_CHARS + 1)
    );
    assert!(Scene::from_toml_str(&long).is_err());
    let many = format!(
        "schema_version = 1\n{}",
        "[[layers]]\nkind = \"rect\"\n".repeat(MAX_SCENE_LAYERS + 1)
    );
    assert!(Scene::from_toml_str(&many).is_err());
    assert_eq!(
        Scene::from_bytes(&vec![b' '; MAX_SCENE_BYTES + 1]),
        Err(SceneError::TooLarge(MAX_SCENE_BYTES + 1))
    );
    assert_eq!(Scene::from_bytes(&[0xff, 0xfe]), Err(SceneError::NotUtf8));
}

#[test]
fn scene_defaults_and_images() {
    let s = Scene::from_toml_str(
        "schema_version = 1\n[[layers]]\nkind = \"text\"\ntext = \"HI\"\n[[layers]]\nkind = \"image\"\nfile = \"a.png\"\nfont = \"5x7\"\n[[layers]]\nkind = \"score\"",
    )
    .unwrap();
    let t = &s.layers[0];
    assert_eq!(
        (t.x, t.y, t.align, t.valign),
        (0.5, 0.5, Align::Center, VAlign::Middle)
    );
    assert_eq!(t.color, [255, 255, 255]);
    let i = &s.layers[1];
    assert_eq!((i.x, i.y, i.w, i.h), (0.0, 0.0, 1.0, 0.0));
    assert_eq!(i.font, FontChoice::Dmd5x7);
    assert_eq!(s.image_files().collect::<Vec<_>>(), ["a.png"]);
    assert_eq!(s.layers[2].kind, LayerKind::Score);
}

#[test]
fn layer_animation_timeline() {
    let s = Scene::from_toml_str(
        "schema_version = 1\nduration_ms = 1000\n[[layers]]\nkind = \"rect\"\nx = 0.5\ny = 0.5\nstart_ms = 100\nblink_ms = 50\nfade_in_ms = 100\nfade_out_ms = 200\nfrom = [0.0, 0.5]\nmove_ms = 100",
    )
    .unwrap();
    let l = &s.layers[0];
    assert!(l.state_at(99, 1000).is_none());
    assert!(
        l.state_at(100, 1000).is_none(),
        "fade-in starts at 0 opacity"
    );
    let a = l.state_at(125, 1000).unwrap();
    assert!((a.opacity - 0.25).abs() < 1e-6 && (a.x - 0.125).abs() < 1e-6);
    assert!(l.state_at(150, 1000).is_none(), "blink off phase");
    let b = l.state_at(300, 1000).unwrap();
    assert_eq!((b.x, b.y, b.opacity), (0.5, 0.5, 1.0));
    let c = l.state_at(900, 1000).unwrap();
    assert!((c.opacity - 0.5).abs() < 1e-6);
    assert!(l.state_at(1000, 1000).is_none());
    // Open-ended scene: no fade-out, never ends.
    assert!(l.state_at(1_000_000, 0).is_some());
}

#[test]
fn scene_library_load_with_fallback() {
    let defs = vec![
        SceneDef {
            id: "scene_custom".into(),
            file: "display/custom.toml".into(),
        },
        SceneDef {
            id: "scene_powerball_mania".into(),
            file: "display/powerball_mania.toml".into(),
        },
    ];
    let lib = SceneLibrary::load(&defs, |path| {
        if path == "display/custom.toml" {
            Ok(b"schema_version = 1\n[[layers]]\nkind = \"rect\"".to_vec())
        } else {
            Err("not found".into())
        }
    })
    .unwrap();
    assert_eq!(lib.id_of("scene_custom"), Some(SceneId(0)));
    assert_eq!(lib.id_of("scene_powerball_mania"), Some(SceneId(1)));
    assert_eq!(
        lib.get(SceneId(1)),
        placeholder_scene("scene_powerball_mania").as_ref()
    );
    // Missing without placeholder → Read error; bad content → InFile.
    let e = SceneLibrary::load(&defs[..1], |_| Err("gone".into())).unwrap_err();
    assert!(matches!(e, SceneError::Read { .. }), "{e:?}");
    let e = SceneLibrary::load(&defs[..1], |_| Ok(b"nonsense".to_vec())).unwrap_err();
    assert!(matches!(e, SceneError::InFile { .. }), "{e}");
    // Re-inserting a name moves it.
    let mut lib = SceneLibrary::new();
    assert!(lib.is_empty());
    let s = placeholder_scene("scene_score").unwrap();
    lib.insert(SceneId(2), "a", s.clone());
    lib.insert(SceneId(2), "b", s);
    assert_eq!(lib.id_of("a"), None);
    assert_eq!(lib.id_of("b"), Some(SceneId(2)));
    assert!(lib.get(SceneId(0)).is_none());
    // A name reused under another id moves there; the indices stay in step.
    let s = placeholder_scene("scene_score").unwrap();
    lib.insert(SceneId(0), "b", s.clone());
    assert_eq!(lib.len(), 1);
    assert_eq!(lib.id_of("b"), Some(SceneId(0)));
    assert!(lib.get(SceneId(2)).is_none());
    assert_eq!(lib.name(SceneId(2)), None);
    lib.insert(SceneId(1), "c", s.clone());
    lib.insert(SceneId(1), "d", s);
    assert_eq!(lib.len(), 2);
    assert_eq!(lib.id_of("b"), Some(SceneId(0)));
    assert_eq!(lib.id_of("c"), None);
    // `load` refuses a repeated id instead of dropping a scene.
    let dup = [defs[1].clone(), defs[1].clone()];
    let e = SceneLibrary::load(&dup, |_| Err("gone".into())).unwrap_err();
    assert!(matches!(e, SceneError::Invalid(_)), "{e:?}");
}

#[test]
fn scene_player_timing() {
    let lib = SceneLibrary::placeholders();
    let attract = lib.id_of("scene_attract").unwrap();
    let pm = lib.id_of("scene_powerball_mania").unwrap();
    let mut p = ScenePlayer::new();
    assert!(p.active(&lib, 0).is_none());
    let mut q = HostCommandQueue::default();
    q.show_scene(attract).unwrap();
    q.show_scene(pm).unwrap();
    p.apply_commands(&q, 1000);
    assert_eq!(p.current(), Some((pm, 1000)));
    let (_, e) = p.active(&lib, 3999).unwrap();
    assert_eq!(e, 2999);
    assert!(p.active(&lib, 4000).is_none(), "3 s scene ended");
    p.show(attract, 0);
    let (_, e) = p.active(&lib, 4500).unwrap();
    assert_eq!(e, 500, "repeat wraps");
    p.show(SceneId(999), 0);
    assert!(p.active(&lib, 1).is_none());
    p.clear();
    assert!(p.current().is_none());
    p.apply_commands(&HostCommandQueue::default(), 5);
    assert!(p.current().is_none());
}

// ---------- DMD frames ----------

fn text_scene(text: &str, size: f32, font: &str) -> Scene {
    Scene::from_toml_str(&format!(
        "schema_version = 1\n[[layers]]\nkind = \"text\"\ntext = \"{text}\"\nx = 0.0\ny = 0.0\nalign = \"left\"\nvalign = \"top\"\nsize = {size}\nfont = \"{font}\""
    ))
    .unwrap()
}

#[test]
fn dmd_text_matches_font_bitmap() {
    use pin_assetgen::fonts::{FONT_5X7, FONT_8X16};
    let st = ScoreState::default();
    let images = ImageSet::new();
    for (spec, font, size, bmp) in [
        (DMD_128X32, "5x7", 0.25, FONT_5X7),
        (DMD_128X32, "auto", 0.5, FONT_8X16),
        (DMD_192X64, "8x16", 0.25, FONT_8X16),
    ] {
        let f = DmdFrame::compose(&spec, &text_scene("A1", size, font), 0, &st, &images);
        let mut lit = 0;
        for (i, c) in "A1".chars().enumerate() {
            let g = bmp.glyph(c).unwrap();
            let x0 = i as u32 * (bmp.width() + 1);
            for y in 0..bmp.height() {
                for x in 0..bmp.width() {
                    let expect = if g.pixel(x, y) { [255; 3] } else { [0; 3] };
                    assert_eq!(f.get(x0 + x, y), expect, "{font} ({x0}+{x},{y})");
                    lit += usize::from(g.pixel(x, y));
                }
            }
        }
        assert_eq!(f.lit_count(), lit, "{font}: nothing else lit");
    }
}

#[test]
fn dmd_font_choice_and_scaling() {
    assert_eq!(dmd_text_dots("AB", DmdFont::Font5x7, 1), (11, 7));
    assert_eq!(dmd_text_dots("AB", DmdFont::Font8x16, 2), (34, 32));
    assert_eq!(dmd_text_dots("", DmdFont::Font5x7, 3), (0, 21));
    let st = ScoreState::default();
    let im = ImageSet::new();
    // size 1.0 on 64 dots → 8×16 at scale 4: "A" is 32×64 dots.
    let f = DmdFrame::compose(&DMD_192X64, &text_scene("A", 1.0, "auto"), 0, &st, &im);
    let (mut maxx, mut maxy) = (0, 0);
    for y in 0..64 {
        for x in 0..192 {
            if f.get(x, y)[0] > 0 {
                maxx = maxx.max(x);
                maxy = maxy.max(y);
            }
        }
    }
    assert_eq!(maxy, 59, "8x16 row 14 doubled ×4 ends at 59");
    assert!(maxx < 32);
    // Too wide for 8×16 → falls back to 5×7.
    let long = "ABCDEFGHIJKLMNOPQRST";
    let f = DmdFrame::compose(&DMD_128X32, &text_scene(long, 0.5, "auto"), 0, &st, &im);
    let rows = (0..32)
        .filter(|&y| (0..128).any(|x| f.get(x, y)[0] > 0))
        .count();
    assert!(rows <= 7, "5x7 font used ({rows} rows)");
}

#[test]
fn dmd_mono_quantises_and_rgb_keeps_colour() {
    let scene = Scene::from_toml_str(
        "schema_version = 1\nbackground = \"#000000\"\n[[layers]]\nkind = \"rect\"\nw = 0.5\ncolor = \"#804020\"\n[[layers]]\nkind = \"rect\"\nx = 0.5\nw = 0.5\ncolor = \"#ffffff\"\nalpha = 0.5",
    )
    .unwrap();
    let st = ScoreState::default();
    let im = ImageSet::new();
    let mono = DmdFrame::compose(&DMD_128X32, &scene, 0, &st, &im);
    // 0x80/255 = 0.502 → level 8 → 136.
    assert_eq!(mono.get(0, 0), [136; 3]);
    assert_eq!(mono.get(127, 31), [136; 3]);
    let rgb = DmdSpec::new(128, 32, DmdColor::Rgb).unwrap();
    let f = DmdFrame::compose(&rgb, &scene, 0, &st, &im);
    assert_eq!(f.get(10, 10), [0x80, 0x40, 0x20]);
    assert_eq!(f.get(100, 10), [128, 128, 128]);
    for d in &mono.dots {
        assert!(d[0] % 17 == 0 && d[0] == d[1] && d[1] == d[2]);
    }
}

#[test]
fn dmd_image_and_score_layers() {
    let mut im = ImageSet::new();
    // 2×1 image: left opaque white, right transparent.
    im.insert(
        "a.png",
        RgbaImage::from_rgba(2, 1, vec![255, 255, 255, 255, 255, 255, 255, 0]).unwrap(),
    );
    let scene = Scene::from_toml_str(
        "schema_version = 1\n[[layers]]\nkind = \"image\"\nfile = \"a.png\"\nw = 0.5\nh = 1.0\n[[layers]]\nkind = \"image\"\nfile = \"missing.png\"",
    )
    .unwrap();
    let st = ScoreState::default();
    let f = DmdFrame::compose(&DMD_128X32, &scene, 0, &st, &im);
    assert_eq!(f.get(10, 5), [255; 3]);
    assert_eq!(f.get(40, 5), [0; 3]);
    assert_eq!(f.get(100, 5), [0; 3]);
    // Image keeping aspect: 2×1 at w = 0.25 (32 dots) → 16 rows.
    let s2 = Scene::from_toml_str(
        "schema_version = 1\n[[layers]]\nkind = \"image\"\nfile = \"a.png\"\nw = 0.25",
    )
    .unwrap();
    let f = DmdFrame::compose(&DMD_128X32, &s2, 0, &st, &im);
    assert_eq!(f.lit_count(), 16 * 16);
    // Score view: single player shows the formatted score.
    let mut model = ScoreDisplayModel::new(
        ScoreDisplayConfig::Dmd(DMD_128X32),
        SceneLibrary::placeholders(),
    );
    model.scores_mut().scores[0] = 1_234_567;
    let DisplayContent::Dmd(f) = model.compose(0) else {
        panic!()
    };
    assert!(f.lit_count() > 100);
    // Multi-player: the player up is brighter than the others.
    model.scores_mut().players = 2;
    model.scores_mut().current_player = 1;
    model.scores_mut().scores[1] = 8_888;
    let DisplayContent::Dmd(f) = model.compose(0) else {
        panic!()
    };
    let max_in = |x0: u32, x1: u32| {
        (0..12)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .map(|(x, y)| f.get(x, y)[0])
            .max()
            .unwrap()
    };
    assert_eq!(max_in(64, 128), 255, "player 2 up");
    assert_eq!(max_in(0, 64), 136, "player 1 at half brightness");
}

#[test]
fn dmd_spec_and_geometry() {
    assert!(DmdSpec::new(8, 32, DmdColor::Red).is_err());
    assert!(DmdSpec::new(128, 300, DmdColor::Red).is_err());
    let g = dmd_geometry(&DMD_128X32, Rect::new(10, 20, 1024, 512));
    assert_eq!(g.pitch, 8.0);
    assert_eq!(g.origin, [10.0, 20.0 + (512.0 - 256.0) / 2.0]);
    assert_eq!(g.dot_center(0, 0), [14.0, 152.0]);
    assert!((g.radius - 3.2).abs() < 1e-6);
    assert_eq!(dmd_dot_color(DmdColor::Rgb, [255, 0, 0]), [1.0, 0.1, 0.1]);
    let o = dmd_dot_color(DmdColor::Orange, [0; 3]);
    assert_eq!(o, dmd_tint(DmdColor::Orange).map(|c| c * DMD_UNLIT_LEVEL));
    let mut f = DmdFrame::new(4, 2);
    f.set(3, 1, [1, 2, 3]);
    f.set(9, 9, [9; 3]);
    assert_eq!(f.get(3, 1), [1, 2, 3]);
    assert_eq!(f.get(9, 9), [0; 3]);
    assert_eq!(f.lit_count(), 1);
}

// ---------- LCD ----------

#[test]
fn lcd_compose_items() {
    let spec = LcdSpec::default();
    assert!(LcdSpec::new(8, 1080).is_err());
    let mut im = ImageSet::new();
    im.insert("logo.png", RgbaImage::new(200, 100));
    let scene = Scene::from_toml_str(
        "schema_version = 1\nbackground = \"#102030\"\n[[layers]]\nkind = \"rect\"\nw = 0.5\nh = 0.5\ncolor = \"#ff0000\"\nalpha = 0.5\n[[layers]]\nkind = \"image\"\nfile = \"logo.png\"\nx = 0.5\nw = 0.25\n[[layers]]\nkind = \"text\"\ntext = \"HELLO\"\nsize = 0.2\n[[layers]]\nkind = \"image\"\nfile = \"none.png\"",
    )
    .unwrap();
    let l = LcdDrawList::compose(&spec, &scene, 0, &ScoreState::default(), &im);
    assert_eq!(l.background, [0x10, 0x20, 0x30]);
    assert_eq!(l.items.len(), 3, "missing image without size skipped");
    assert_eq!(
        l.items[0],
        LcdItem::Rect {
            rect: [0.0, 0.0, 960.0, 540.0],
            color: [255, 0, 0, 128]
        }
    );
    assert_eq!(
        l.items[1],
        LcdItem::Image {
            file: "logo.png".into(),
            rect: [960.0, 0.0, 1440.0, 240.0],
            color: [255, 255, 255, 255]
        }
    );
    let LcdItem::Text { origin, cell, .. } = &l.items[2] else {
        panic!()
    };
    assert!((cell - 216.0).abs() < 1e-3);
    let w = vector_text_width("HELLO", 216.0);
    assert!((w - 29.0 * 216.0 / 7.0).abs() < 1e-3);
    assert!((origin[0] - (960.0 - w / 2.0)).abs() < 1e-3);
    assert!((origin[1] - (540.0 - 108.0)).abs() < 1e-3);
    // Long text shrinks to fit the canvas.
    let s = text_scene(&"W".repeat(60), 1.0, "auto");
    let l = LcdDrawList::compose(&spec, &s, 0, &ScoreState::default(), &im);
    let LcdItem::Text { text, cell, .. } = &l.items[0] else {
        panic!()
    };
    assert!(vector_text_width(text, *cell) <= 1920.0 + 1e-3);
    assert_eq!(vector_text_width("", 10.0), 0.0);
}

// ---------- routing / config / change detection ----------

fn display(i: usize, x: i32) -> DisplayInfo {
    DisplayInfo {
        index: i,
        bounds: Rect::new(x, 0, 1920, 1080),
        refresh_hz: 60.0,
        content_scale: 1.0,
    }
}

#[test]
fn routes_pip_and_dedicated() {
    let displays = [display(0, 0), display(1, 1920), display(2, 3840)];
    let single = plan_topology(
        &displays,
        &TopologyMode::SingleMonitor {
            display: 0,
            backglass: DEFAULT_BACKGLASS_PIP,
            score: DEFAULT_SCORE_PIP,
        },
    )
    .unwrap();
    let r = display_routes(&single);
    assert_eq!(r.len(), 2);
    assert!(r.iter().all(|r| r.window == 0 && !r.dedicated));
    assert_eq!(r[0].role, SurfaceRole::Backglass);
    assert_eq!(r[1].role, SurfaceRole::Score);
    assert_eq!(
        Some(r[0].viewport),
        single.windows[0].viewport(SurfaceRole::Backglass)
    );
    let cab = plan_topology(
        &displays,
        &TopologyMode::Cabinet {
            playfield: 0,
            backglass: Some(1),
            score: None,
        },
    )
    .unwrap();
    let r = display_routes(&cab);
    assert_eq!(r[0].role, SurfaceRole::Backglass);
    assert!(r[0].dedicated && r[0].window == 1);
    assert_eq!(r[0].viewport, Rect::new(0, 0, 1920, 1080));
    assert!(!r[1].dedicated && r[1].window == 0);
}

#[test]
fn fit_aspect_examples() {
    assert_eq!(
        fit_aspect(Rect::new(0, 0, 1920, 1080), 4, 3),
        Rect::new(240, 0, 1440, 1080)
    );
    assert_eq!(
        fit_aspect(Rect::new(10, 10, 400, 400), 4, 1),
        Rect::new(10, 160, 400, 100)
    );
    assert_eq!(
        fit_aspect(Rect::new(1, 2, 3, 4), 0, 1),
        Rect::new(1, 2, 3, 4)
    );
}

#[test]
fn score_display_config_from_manifest() {
    let sd = ScoreDisplay {
        mode: ScoreDisplayMode::Dmd,
        dmd: Some(DmdConfig {
            width: 192,
            height: 64,
            color: DmdColor::Rgb,
        }),
        lcd: None,
    };
    let c = ScoreDisplayConfig::from_manifest(&sd).unwrap();
    assert_eq!(
        c,
        ScoreDisplayConfig::Dmd(DmdSpec::new(192, 64, DmdColor::Rgb).unwrap())
    );
    assert_eq!(c.aspect(), (192, 64));
    let lcd = ScoreDisplay {
        mode: ScoreDisplayMode::Lcd,
        dmd: None,
        lcd: None,
    };
    assert_eq!(
        ScoreDisplayConfig::from_manifest(&lcd).unwrap(),
        ScoreDisplayConfig::Lcd(LcdSpec::default())
    );
    let bad = ScoreDisplay {
        mode: ScoreDisplayMode::Lcd,
        dmd: None,
        lcd: Some(LcdConfig {
            width: 0,
            height: 10,
        }),
    };
    assert!(ScoreDisplayConfig::from_manifest(&bad).is_err());
    let dflt = ScoreDisplay {
        mode: ScoreDisplayMode::Dmd,
        dmd: None,
        lcd: None,
    };
    assert_eq!(
        ScoreDisplayConfig::from_manifest(&dflt).unwrap(),
        ScoreDisplayConfig::Dmd(DMD_128X32)
    );
}

#[test]
fn change_tracker_detects_lamps_scores_and_scenes() {
    let mut model = ScoreDisplayModel::new(
        ScoreDisplayConfig::Dmd(DMD_128X32),
        SceneLibrary::placeholders(),
    );
    let mut tr = ChangeTracker::new(vec![LampId(3)]);
    let mut lamps = [0.0f32; 8];
    let d = tr.observe(&lamps, &model.compose(0));
    assert!(d.backglass && d.score);
    assert_eq!(
        tr.observe(&lamps, &model.compose(1)),
        DisplayDirty::default()
    );
    lamps[5] = 1.0; // unwatched lamp
    lamps[3] = 0.0005; // below epsilon
    assert_eq!(
        tr.observe(&lamps, &model.compose(2)),
        DisplayDirty::default()
    );
    lamps[3] = 0.5;
    assert!(tr.observe(&lamps, &model.compose(3)).backglass);
    lamps[3] = 0.5004;
    assert!(!tr.observe(&lamps, &model.compose(3)).backglass);
    lamps[3] = 0.0;
    assert!(
        tr.observe(&lamps, &model.compose(3)).backglass,
        "reaching 0 counts"
    );
    // A score command changes the content.
    let mut q = HostCommandQueue::default();
    q.set_score(0, 100).unwrap();
    model.apply_commands(&q, 10);
    assert!(tr.observe(&lamps, &model.compose(10)).score);
    assert!(!tr.observe(&lamps, &model.compose(11)).score);
    // A blinking scene changes over time, then stays static between toggles.
    let mut q = HostCommandQueue::default();
    q.show_scene(model.library().id_of("scene_ball_saved").unwrap())
        .unwrap();
    model.apply_commands(&q, 100);
    assert!(tr.observe(&lamps, &model.compose(100)).score);
    assert!(!tr.observe(&lamps, &model.compose(200)).score);
    assert!(tr.observe(&lamps, &model.compose(400)).score, "blink off");
    // After the scene the score view returns.
    let a = model.compose(100 + 2000);
    let DisplayContent::Dmd(f) = &a else { panic!() };
    assert!(f.lit_count() > 0);
    assert_eq!(model.config(), ScoreDisplayConfig::Dmd(DMD_128X32));
    assert!(model.scenes().current().is_some());
    model.scenes_mut().clear();
    assert_eq!(model.scores().scores[0], 100);
}

#[test]
fn lcd_model_composes_draw_lists() {
    let mut model = ScoreDisplayModel::new(
        ScoreDisplayConfig::Lcd(LcdSpec::default()),
        SceneLibrary::new(),
    );
    model.images_mut().insert("x.png", RgbaImage::new(1, 1));
    let DisplayContent::Lcd(l) = model.compose(0) else {
        panic!()
    };
    // Single player: score + status.
    assert_eq!(l.items.len(), 2);
    let LcdItem::Text { text, .. } = &l.items[0] else {
        panic!()
    };
    assert_eq!(text, "0");
}

#[test]
fn score_view_timeline_advances() {
    // A table-supplied `scene_score` with a late layer and a repeat.
    let score = Scene::from_toml_str(
        "schema_version = 1\nduration_ms = 1000\nrepeat = true\n\
         [[layers]]\nkind = \"score\"\n\
         [[layers]]\nkind = \"text\"\ntext = \"HI\"\nstart_ms = 600\n",
    )
    .unwrap();
    let timed = Scene::from_toml_str(
        "schema_version = 1\nduration_ms = 500\n[[layers]]\nkind = \"text\"\ntext = \"X\"\n",
    )
    .unwrap();
    let mut lib = SceneLibrary::new();
    lib.insert(SceneId(0), "scene_score", score);
    lib.insert(SceneId(1), "timed", timed);
    let mut model = ScoreDisplayModel::new(ScoreDisplayConfig::Lcd(LcdSpec::default()), lib);
    let has_hi = |m: &ScoreDisplayModel, t: u64| {
        let DisplayContent::Lcd(l) = m.compose(t) else {
            panic!()
        };
        l.items
            .iter()
            .any(|i| matches!(i, LcdItem::Text { text, .. } if text == "HI"))
    };
    // Nothing shown yet: the score view runs on the clock and repeats.
    assert!(!has_hi(&model, 0));
    assert!(!has_hi(&model, 599));
    assert!(has_hi(&model, 600));
    assert!(!has_hi(&model, 1000));
    assert!(has_hi(&model, 1700));
    // After a timed scene the score view restarts at the scene's end.
    model.scenes_mut().show(SceneId(1), 10_000);
    assert!(!has_hi(&model, 10_499)); // the timed scene itself
    assert!(!has_hi(&model, 10_500));
    assert!(!has_hi(&model, 11_099));
    assert!(has_hi(&model, 11_100));
}

// ---------- backglass description ----------

#[test]
fn backglass_from_manifest() {
    let m = BackglassManifest {
        schema_version: 1,
        translite: Translite {
            layers: vec![
                TransliteLayer {
                    file: "flash.png".into(),
                    depth: 2,
                    lamp_mask: Some("bg_flash".into()),
                },
                TransliteLayer {
                    file: "base.png".into(),
                    depth: 0,
                    lamp_mask: None,
                },
                TransliteLayer {
                    file: "logo.png".into(),
                    depth: 1,
                    lamp_mask: Some("bg_logo".into()),
                },
            ],
        },
        lamp_masks: vec![
            LampMask {
                id: "bg_logo".into(),
                lamp: "backglass_logo".into(),
                file: "logo_mask.png".into(),
            },
            LampMask {
                id: "bg_flash".into(),
                lamp: "flasher_1".into(),
                file: "flash_mask.png".into(),
            },
        ],
        score_display: ScoreDisplay {
            mode: ScoreDisplayMode::Dmd,
            dmd: None,
            lcd: None,
        },
        backbox: None,
    };
    let resolve = |name: &str| match name {
        "backglass_logo" => Some((LampId(4), LampKind::Insert)),
        "flasher_1" => Some((LampId(9), LampKind::Flasher)),
        _ => None,
    };
    let mut loaded = Vec::new();
    let d = BackglassDesc::from_manifest(&m, resolve, |p| {
        loaded.push(p.to_owned());
        Ok(RgbaImage::new(8, 6))
    })
    .unwrap();
    assert_eq!(d.aspect(), (8, 6));
    assert!(d.layers[0].lamp.is_none());
    let l1 = d.layers[1].lamp.as_ref().unwrap();
    assert_eq!((l1.lamp, l1.blend), (LampId(4), LayerBlend::Over));
    let l2 = d.layers[2].lamp.as_ref().unwrap();
    assert_eq!((l2.lamp, l2.blend), (LampId(9), LayerBlend::Additive));
    assert_eq!(
        loaded,
        [
            "base.png",
            "logo.png",
            "logo_mask.png",
            "flash.png",
            "flash_mask.png"
        ]
    );
    // Errors.
    let e = BackglassDesc::from_manifest(&m, |_| None, |_| Ok(RgbaImage::new(1, 1))).unwrap_err();
    assert!(matches!(e, DisplayError::Reference(_)), "{e}");
    let e = BackglassDesc::from_manifest(&m, resolve, |_| Err("io".into())).unwrap_err();
    assert!(matches!(e, DisplayError::Image(..)), "{e}");
    let mut m2 = m.clone();
    m2.lamp_masks.clear();
    assert!(BackglassDesc::from_manifest(&m2, resolve, |_| Ok(RgbaImage::new(1, 1))).is_err());
    m2.translite.layers.clear();
    assert!(BackglassDesc::from_manifest(&m2, resolve, |_| Ok(RgbaImage::new(1, 1))).is_err());
    assert_eq!(BackglassDesc { layers: vec![] }.aspect(), (4, 3));
}

#[test]
fn rgba_image_constructors() {
    assert!(RgbaImage::from_gray(2, 2, vec![0; 3]).is_none());
    assert!(RgbaImage::from_rgb(0, 2, vec![]).is_none());
    assert!(RgbaImage::from_rgba(1, 1, vec![0; 3]).is_none());
    let g = RgbaImage::from_gray(1, 1, vec![7]).unwrap();
    assert_eq!(g.pixel(0, 0), [7, 7, 7, 255]);
    assert_eq!(g.pixel(1, 0), [0; 4]);
    let c = RgbaImage::from_rgb(1, 1, vec![1, 2, 3]).unwrap();
    assert_eq!(c.pixel(0, 0), [1, 2, 3, 255]);
    let mut set = ImageSet::new();
    set.insert("a", c.clone());
    assert_eq!(set.get("a"), Some(&c));
    assert_eq!(set.iter().count(), 1);
    assert!(DisplayError::BadSize("x".into()).to_string().contains("x"));
}

// ---------- shaders ----------

#[test]
fn display_shaders_validate_and_translate() {
    for (name, src) in shader_sources() {
        let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| {
            panic!("{name}: {}", e.emit_to_string(&src));
        });
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        naga::back::spv::write_vec(&module, &info, &Default::default(), None)
            .unwrap_or_else(|e| panic!("{name} spv: {e:?}"));
    }
}

// ---------- review/tester follow-ups (D1, N2, N3) ----------

#[test]
fn from_needs_exactly_two_numbers() {
    for bad in ["[0.0]", "[0.0, 0.0, 0.0]", "[]"] {
        let t = format!("schema_version = 1\n[[layers]]\nkind = \"rect\"\nfrom = {bad}\n");
        assert!(Scene::from_toml_str(&t).is_err(), "{bad}");
    }
    let ok = "schema_version = 1\n[[layers]]\nkind = \"rect\"\nfrom = [0.25, 0.5]\n";
    assert_eq!(
        Scene::from_toml_str(ok).unwrap().layers[0].from,
        Some([0.25, 0.5])
    );
}

#[test]
fn fit_aspect_extremes_do_not_panic() {
    let r = fit_aspect(
        Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
        u32::MAX,
        1,
    );
    assert_eq!((r.w, r.x), (u32::MAX, i32::MAX));
    let r = fit_aspect(Rect::new(i32::MIN, 0, u32::MAX, 1), 1, u32::MAX);
    assert_eq!(r.h, 1);
}

proptest! {
    #[test]
    fn fit_aspect_never_panics(x in any::<i32>(), y in any::<i32>(), w in any::<u32>(), h in any::<u32>(),
                               aw in any::<u32>(), ah in any::<u32>()) {
        let r = fit_aspect(Rect::new(x, y, w, h), aw, ah);
        prop_assert!(r.w <= w && r.h <= h);
    }
}

#[test]
fn score_layer_stays_inside_its_box() {
    let spec = DmdSpec::new(192, 64, DmdColor::Orange).unwrap();
    let scene = Scene::from_toml_str(
        "schema_version = 1\n[[layers]]\nkind = \"score\"\nx = 0.5\nw = 0.5\n",
    )
    .unwrap();
    let st = ScoreState {
        scores: [123_456_789, 0, 0, 0],
        ball: 2,
        credits: 1,
        ..ScoreState::default()
    };
    let f = DmdFrame::compose(&spec, &scene, 0, &st, &ImageSet::new());
    assert!(f.lit_count() > 0);
    for y in 0..64 {
        for x in 0..96 {
            assert_eq!(f.get(x, y), [0; 3], "dot ({x},{y}) outside the box");
        }
    }
}

#[test]
fn multiplayer_scores_stay_in_their_columns() {
    let score = placeholder_scene("scene_score").unwrap();
    let im = ImageSet::new();
    for scores in [
        [100, 200, 300, 400],
        [1_234_567, 7_654_321, 9, 99_999_999_999],
    ] {
        let st = ScoreState {
            scores,
            players: 4,
            current_player: 0,
            ball: 1,
            credits: 0,
        };
        // LCD: the horizontal extents of each row's two scores are disjoint.
        let spec = LcdSpec::new(800, 600).unwrap();
        let l = LcdDrawList::compose(&spec, &score, 0, &st, &im);
        let extent = |i: usize| {
            let LcdItem::Text {
                text, origin, cell, ..
            } = &l.items[i]
            else {
                panic!()
            };
            (origin[0], origin[0] + vector_text_width(text, *cell))
        };
        for row in [0, 2] {
            let (left, right) = (extent(row), extent(row + 1));
            assert!(left.0 >= 0.0 && right.1 <= 800.0, "{left:?} {right:?}");
            assert!(left.1 < right.0, "{scores:?}: {left:?} overlaps {right:?}");
        }
        // DMD: the font is chosen to fit the column (the long scores fit the
        // full width in 8x16 but a column only in 5x7), so no dot of the
        // score rows is lit in the gap between the columns.
        let f = DmdFrame::compose(&DMD_192X64, &score, 0, &st, &im);
        assert!(f.lit_count() > 0);
        for y in 0..44 {
            assert_eq!(f.get(96, y), [0; 3], "{scores:?} row {y}");
        }
    }
    for t in score_view_layout(&ScoreState {
        players: 2,
        ..ScoreState::default()
    })
    .iter()
    .take(2)
    {
        assert_eq!(t.max_w, SCORE_COLUMN_WIDTH);
    }
}

// ---------- fix round 1 (B1, N1, N2, N8) ----------

#[test]
fn invalid_images_are_skipped_by_composition() {
    let mut im = ImageSet::new();
    im.insert("zero.png", RgbaImage::new(0, 0));
    im.insert(
        "short.png",
        RgbaImage {
            width: 8,
            height: 8,
            pixels: vec![255; 10],
        },
    );
    let scene = Scene::from_toml_str(
        "schema_version = 1\n[[layers]]\nkind = \"image\"\nfile = \"zero.png\"\n[[layers]]\nkind = \"image\"\nfile = \"short.png\"\nh = 1.0\n[[layers]]\nkind = \"image\"\nfile = \"short.png\"\n",
    )
    .unwrap();
    let st = ScoreState::default();
    let f = DmdFrame::compose(&DMD_128X32, &scene, 0, &st, &im);
    assert_eq!(f.lit_count(), 0);
    let l = LcdDrawList::compose(&LcdSpec::default(), &scene, 0, &st, &im);
    // Only the explicit-size layer stays in the list; the renderer has no
    // texture for it and skips it.
    assert_eq!(l.items.len(), 1);
    assert!(!RgbaImage::new(0, 5).is_valid());
    assert!(RgbaImage::new(3, 2).is_valid());
    // Byte count overflowing usize: empty buffer, invalid, no panic.
    if usize::BITS == 32 {
        assert!(!RgbaImage::new(u32::MAX, u32::MAX).is_valid());
    }
    let bad = RgbaImage {
        width: 4,
        height: 4,
        pixels: vec![1; 7],
    };
    assert_eq!(bad.pixel(3, 3), [0; 4]);
    // An in-range coordinate whose byte offset overflows usize is
    // transparent too (the fields are public, so such an image can exist).
    let huge = RgbaImage::new(u32::MAX, u32::MAX);
    assert_eq!(huge.pixel(0, u32::MAX - 1), [0; 4]);
    assert_eq!(huge.pixel(u32::MAX - 1, u32::MAX - 1), [0; 4]);
}

/// The worst parseable scenes: 64 layers of each heavy kind with boxes 4 × 4
/// displays large and the longest texts. Composition work is bounded by the
/// display area per layer. Times are printed for the record only (D8: tests
/// never assert on wall-clock time).
#[test]
fn hostile_scenes_compose_with_bounded_work() {
    let long = "W".repeat(MAX_TEXT_CHARS);
    let mut texts = String::from("schema_version = 1\n");
    let mut scores = String::from("schema_version = 1\n");
    let mut images = String::from("schema_version = 1\n");
    let mut huge = String::from("schema_version = 1\n");
    for i in 0..MAX_SCENE_LAYERS {
        texts += &format!(
            "[[layers]]\nkind = \"text\"\ntext = \"{}\"\nsize = 4.0\nx = 0.{i}\n",
            if i % 2 == 0 { long.as_str() } else { "W" }
        );
        scores += "[[layers]]\nkind = \"score\"\nx = -1.0\ny = -1.0\nw = 4.0\nh = 4.0\n";
        images += "[[layers]]\nkind = \"image\"\nfile = \"big.png\"\nx = -1.0\ny = -1.0\nw = 4.0\nh = 4.0\nalpha = 0.5\n";
        huge += "[[layers]]\nkind = \"text\"\ntext = \"{score}{score}{score}{score}\"\nsize = 4.0\nfont = \"8x16\"\n";
    }
    let mut im = ImageSet::new();
    im.insert(
        "big.png",
        RgbaImage::from_rgba(1024, 1024, vec![200; 1024 * 1024 * 4]).unwrap(),
    );
    let st = ScoreState {
        scores: [i64::MIN, i64::MAX, -1, 1],
        players: 4,
        ball: 255,
        credits: u32::MAX,
        ..ScoreState::default()
    };
    for spec in [DMD_192X64, DmdSpec::new(512, 256, DmdColor::Rgb).unwrap()] {
        for (name, text) in [
            ("text", &texts),
            ("score", &scores),
            ("image", &images),
            ("8x16", &huge),
        ] {
            let scene = Scene::from_toml_str(text).unwrap();
            let t = std::time::Instant::now();
            let f = DmdFrame::compose(&spec, &scene, 0, &st, &im);
            println!(
                "hostile {name} {}x{}: {:?} ({} lit)",
                spec.width,
                spec.height,
                t.elapsed(),
                f.lit_count()
            );
            assert_eq!(f.dots.len(), (spec.width * spec.height) as usize);
            let l = LcdDrawList::compose(&LcdSpec::default(), &scene, 0, &st, &im);
            assert!(l.items.len() <= MAX_SCENE_LAYERS * 5);
        }
    }
}

// ---------- #132: bundle fonts and the persist placeholder ----------

mod kp051 {
    use super::*;
    use pin_assetgen::art::font_sheet;
    use pin_assetgen::fonts::{BitmapFont, FIRST_CHAR, FONT_5X7, FONT_8X16, render_text};
    use pin_core::PersistKey;

    fn persist(pairs: &[(&str, i64)]) -> PersistValues {
        let mut p = PersistValues::new(pairs.iter().map(|(n, _)| *n));
        for (i, (_, v)) in pairs.iter().enumerate() {
            assert!(p.set(i as u16, *v));
        }
        p
    }

    /// SPEC §4 5.3: `{persist:NAME}` is replaced by the grouped value of a
    /// declared key; everything else behaves as `expand_text`.
    #[test]
    fn spec_5_3_expand_text_with_persist_placeholder() {
        let st = ScoreState {
            scores: [1_234, 0, 0, 0],
            ball: 2,
            ..ScoreState::default()
        };
        let p = persist(&[
            ("last_bonus", 12_000),
            ("zero", 0),
            ("neg", -1_500_000),
            ("mode:combo_chain", 3),
            ("last_bonus", 99),
        ]);
        let e = |t: &str| expand_text_with(t, &st, &p);
        assert_eq!(e("+{persist:last_bonus}"), "+12,000");
        assert_eq!(e("{persist:zero}"), "0");
        assert_eq!(e("{persist:neg}"), "-1,500,000");
        assert_eq!(e("x{persist:mode:combo_chain}y"), "x3y");
        assert_eq!(e("{persist:nope}"), "{persist:nope}");
        assert_eq!(e("{persist:}"), "{persist:}");
        assert_eq!(e("{persist:last_bonus"), "{persist:last_bonus");
        assert_eq!(
            e("a {persist:last_bonus} {score} B{ball}"),
            "a 12,000 1,234 B2"
        );
        assert_eq!(e("{persist:last_bonus}{unknown}{"), "12,000{unknown}{");
        assert_eq!(e("{Persist:last_bonus}"), "{Persist:last_bonus}");
        // Empty persist values leave the placeholder as written.
        let none = PersistValues::default();
        assert_eq!(
            expand_text_with("{persist:last_bonus}", &st, &none),
            "{persist:last_bonus}"
        );
        assert_eq!(
            expand_text("{persist:last_bonus}", &st),
            "{persist:last_bonus}"
        );
    }

    /// SPEC §4 5.3: set / get / out of range / duplicates / the 64-key cap,
    /// and `apply_commands` (order, last write wins, change report).
    #[test]
    fn spec_5_3_persist_values() {
        let mut p = PersistValues::new(["a", "b", "a"]);
        assert_eq!(p.len(), 3);
        assert!(!p.is_empty());
        assert_eq!(p.get("a"), Some(0));
        assert!(p.set(2, 7));
        assert_eq!(p.get("a"), Some(0), "the first `a` wins");
        assert!(p.set(0, 5));
        assert_eq!(p.get("a"), Some(5));
        assert!(!p.set(3, 1));
        assert!(!p.set(u16::MAX, 1));
        assert_eq!(p.get("c"), None);
        assert!(PersistValues::default().is_empty());
        let many = PersistValues::new((0..100).map(|i| format!("k{i}")));
        assert_eq!(many.len(), MAX_PERSIST_KEYS);
        assert_eq!(many.get("k63"), Some(0));
        assert_eq!(many.get("k64"), None);

        let mut q = HostCommandQueue::default();
        q.write_persist(PersistKey(1), 10).unwrap();
        q.write_persist(PersistKey(1), 20).unwrap();
        q.write_persist(PersistKey(9), 30).unwrap();
        assert!(p.apply_commands(&q));
        assert_eq!(p.get("b"), Some(20), "last write wins");
        assert!(!p.apply_commands(&q), "same values: no change");
        assert!(!p.apply_commands(&HostCommandQueue::default()));
    }

    proptest! {
        /// SPEC §4 5.3: never panics on any text; with empty persist values
        /// it equals `expand_text`; text without `{` is unchanged; a known
        /// key equals manual replacement.
        #[test]
        fn spec_5_3_expand_text_with_properties(
            text in "\\PC{0,40}",
            braces in "[{}:a-z0-9]{0,40}",
            persist_text in "[{}:persita-z0-9]{0,60}",
            value in any::<i64>(),
            prefix in "[a-zA-Z ]{0,10}",
            suffix in "[a-zA-Z ]{0,10}",
        ) {
            let st = ScoreState::default();
            let p = persist(&[("key", value), ("mode:x", value)]);
            for t in [&text, &braces, &persist_text] {
                let _ = expand_text_with(t, &st, &p);
                prop_assert_eq!(
                    expand_text_with(t, &st, &PersistValues::default()),
                    expand_text(t, &st)
                );
                if !t.contains('{') {
                    prop_assert_eq!(&expand_text_with(t, &st, &p), t);
                }
            }
            let t = format!("{prefix}{{persist:key}}{suffix}");
            prop_assert_eq!(
                expand_text_with(&t, &st, &p),
                format!("{prefix}{}{suffix}", format_score(value))
            );
            let t = format!("{prefix}{{persist:mode:x}}{suffix}");
            prop_assert_eq!(
                expand_text_with(&t, &st, &p),
                format!("{prefix}{}{suffix}", format_score(value))
            );
        }
    }

    /// The kit sheet of `font` with glyph `c` replaced by `shape(x, y)`.
    fn modified(font: &BitmapFont, c: char, shape: impl Fn(u32, u32) -> bool) -> BitmapFont {
        let mut img = font_sheet(font);
        let i = c as u32 - FIRST_CHAR;
        let (cw, ch) = (font.width() + 1, font.height() + 1);
        let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * ch);
        for y in 0..font.height() {
            for x in 0..font.width() {
                img.data[((y0 + y) * img.width + x0 + x) as usize] =
                    if shape(x, y) { 255 } else { 0 };
            }
        }
        BitmapFont::from_sheet_png(font, &img.to_png().unwrap()).unwrap()
    }

    /// D32 / SPEC §4 5.3 (acceptance 1), analytic: a bundle font whose `A`
    /// differs from the built-in draws DMD text with the bundle's glyph,
    /// exactly where it is lit, and differs from the built-in frame only
    /// inside the `A` cells. Both the 5x7 and the 8x16 paths.
    #[test]
    fn d32_dmd_text_uses_the_bundle_font() {
        let st = ScoreState::default();
        let images = ImageSet::new();
        let checker = |x: u32, y: u32| (x + y).is_multiple_of(2);
        for (spec, font_name, size, base) in [
            (DMD_128X32, "5x7", 0.25, FONT_5X7),
            (DMD_192X64, "8x16", 0.25, FONT_8X16),
        ] {
            let bundle = modified(base, 'A', checker);
            let fonts = if base.height() == 7 {
                DisplayFonts::builtin().with_5x7(bundle.clone())
            } else {
                DisplayFonts::builtin().with_8x16(bundle.clone())
            };
            let scene = text_scene("BAB", size, font_name);
            let none = PersistValues::default();
            let f = DmdFrame::compose_with(&spec, &scene, 0, &st, &images, &fonts, &none);
            let builtin = DmdFrame::compose(&spec, &scene, 0, &st, &images);
            assert_eq!(
                builtin,
                DmdFrame::compose_with(
                    &spec,
                    &scene,
                    0,
                    &st,
                    &images,
                    &DisplayFonts::builtin(),
                    &none
                )
            );
            let cell = base.width() + 1;
            for y in 0..spec.height {
                for x in 0..spec.width {
                    let (i, gx) = (x / cell, x % cell);
                    let c = "BAB".chars().nth(i as usize);
                    let want = match c {
                        Some(c) if gx < base.width() && y < base.height() => {
                            bundle.glyph(c).unwrap().pixel(gx, y)
                        }
                        _ => false,
                    };
                    assert_eq!(f.get(x, y)[0] > 0, want, "{font_name} ({x},{y})");
                    let in_a = c == Some('A') && gx < base.width() && y < base.height();
                    if !in_a {
                        assert_eq!(f.get(x, y), builtin.get(x, y), "{font_name} ({x},{y})");
                    }
                }
            }
            assert_ne!(f, builtin);
            let dots = dmd_text_dots_with("BAB", DmdFont::Font5x7, 2, &fonts);
            assert_eq!(dots, dmd_text_dots("BAB", DmdFont::Font5x7, 2));
        }
    }

    /// D32: `DisplayFonts` holds the built-ins by default and shares bundle
    /// fonts; `ScoreDisplayModel` composes with its fonts.
    #[test]
    fn d32_display_fonts_and_model_fonts() {
        let d = DisplayFonts::default();
        assert_eq!(d, DisplayFonts::builtin());
        assert_eq!(d.font_5x7(), FONT_5X7);
        assert_eq!(d.font_8x16(), FONT_8X16);
        let bundle = modified(FONT_5X7, '1', |_, _| true);
        let f = DisplayFonts::builtin().with_5x7(bundle.clone());
        assert_eq!(f.font_5x7(), &bundle);
        assert_eq!(f.clone(), f);
        assert_ne!(f, d);
        let mut model = ScoreDisplayModel::new(
            ScoreDisplayConfig::Dmd(DMD_128X32),
            SceneLibrary::placeholders(),
        );
        assert_eq!(model.fonts(), &d);
        model.scores_mut().ball = 1;
        model.scores_mut().scores[0] = 1;
        let before = model.compose(0);
        model.set_fonts(f.clone());
        assert_eq!(model.fonts(), &f);
        // The status line "BALL 1  CREDITS 0" uses 5x7 and contains '1'.
        assert_ne!(model.compose(0), before);
    }

    fn apex_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/apex_circuit")
    }

    fn apex_scene(file: &str) -> (String, Scene) {
        let text = std::fs::read_to_string(apex_dir().join("display").join(file)).unwrap();
        (text.clone(), Scene::from_toml_str(&text).unwrap())
    }

    /// SPEC §4 5.3 / D32: Apex's bonus and jackpot scenes carry the persist
    /// placeholder (guard against the old `TOTAL {score}`).
    #[test]
    fn spec_5_3_apex_scenes_use_the_persist_placeholder() {
        for (file, key) in [
            ("scene_bonus.toml", "last_bonus"),
            ("scene_apex_jackpot.toml", "last_jackpot"),
        ] {
            let (text, scene) = apex_scene(file);
            assert!(!text.contains("TOTAL {score}"), "{file}");
            assert_eq!(scene.layers.len(), 3);
            assert_eq!(
                scene.layers[0].kind,
                LayerKind::Video("media/apex_circuit/award.kpv".into()),
                "{file}"
            );
            assert_eq!(
                scene.layers[2].kind,
                LayerKind::Text(format!("+{{persist:{key}}}")),
                "{file}"
            );
        }
    }

    /// SPEC §4 5.3 acceptance 3 (scripted): with Apex's persist keys, a
    /// `write_persist(last_bonus, 12000)` + `show_scene(bonus)` tick makes
    /// the composed DMD frame show "+12,000" (the built-in 5x7 dots at the
    /// layer's position, equal to a scene with that literal text), never the
    /// `{persist:` text; likewise the jackpot; a new bonus changes the frame.
    #[test]
    fn spec_5_3_apex_bonus_and_jackpot_scenes_show_the_award() {
        let manifest: pin_core::schema::table::TableManifest =
            toml::from_str(&std::fs::read_to_string(apex_dir().join("table.toml")).unwrap())
                .unwrap();
        let names = manifest.persist.unwrap().keys;
        let mut lib = SceneLibrary::new();
        let (_, bonus) = apex_scene("scene_bonus.toml");
        let (_, jackpot) = apex_scene("scene_apex_jackpot.toml");
        lib.insert(SceneId(0), "scene_bonus", bonus.clone());
        lib.insert(SceneId(1), "scene_apex_jackpot", jackpot.clone());
        let st = ScoreState::default();
        let images = ImageSet::new();
        for (scene_id, scene, key, value, literal) in [
            (SceneId(0), &bonus, "last_bonus", 12_000, "+12,000"),
            (SceneId(1), &jackpot, "last_jackpot", 47_000, "+47,000"),
        ] {
            let index = names.iter().position(|n| n == key).unwrap();
            let mut model =
                ScoreDisplayModel::new(ScoreDisplayConfig::Dmd(DMD_128X32), lib.clone());
            model.set_persist_names(names.iter().cloned());
            assert_eq!(model.persist().len(), names.len());
            let mut q = HostCommandQueue::default();
            q.write_persist(PersistKey(index as u16), value).unwrap();
            q.show_scene(scene_id).unwrap();
            model.apply_commands(&q, 1_000);
            assert_eq!(model.persist().get(key), Some(value));
            // 400 ms into the scene: both text layers are fully visible.
            let DisplayContent::Dmd(frame) = model.compose(1_400) else {
                panic!("DMD")
            };
            let mut lit_scene = scene.clone();
            lit_scene.layers[2].kind = LayerKind::Text(literal.into());
            let want = DmdFrame::compose(&DMD_128X32, &lit_scene, 400, &st, &images);
            assert_eq!(frame, want, "{key}: the frame shows {literal}");
            let mut raw_scene = scene.clone();
            raw_scene.layers[2].kind = LayerKind::Text(format!("+{{persist:{key}}}"));
            let raw = DmdFrame::compose(&DMD_128X32, &raw_scene, 400, &st, &images);
            assert_ne!(frame, raw, "{key}: not the literal placeholder");
            // Analytic: 5x7 amount at the centre of the reel's right-hand panel.
            let mut bits = Vec::new();
            let (tw, th) = render_text(FONT_5X7, literal, &mut bits);
            let left = (0.655 * 128.0 - tw as f32 / 2.0).round() as u32;
            let top = (0.68 * 32.0 - th as f32 / 2.0).round() as u32;
            for y in 0..th {
                for x in 0..tw {
                    let lit = bits[(y * tw + x) as usize] != 0;
                    assert_eq!(
                        frame.get(left + x, top + y)[0] == 255,
                        lit,
                        "{key} amount dot ({x},{y})"
                    );
                }
            }
            // A new value changes the composed frame (the renderer redraws).
            let mut q = HostCommandQueue::default();
            q.write_persist(PersistKey(index as u16), value + 1_000)
                .unwrap();
            model.apply_commands(&q, 1_400);
            let DisplayContent::Dmd(next) = model.compose(1_400) else {
                panic!("DMD")
            };
            assert_ne!(next, frame, "{key}: a new award redraws");
            // persist_mut sets values directly (host-forwarded writes).
            assert!(model.persist_mut().set(index as u16, value));
            let DisplayContent::Dmd(again) = model.compose(1_400) else {
                panic!("DMD")
            };
            assert_eq!(again, frame);
        }
        // An LCD model shows the amount in its draw list.
        let mut model =
            ScoreDisplayModel::new(ScoreDisplayConfig::Lcd(LcdSpec::default()), lib.clone());
        model.set_persist_names(names.iter().cloned());
        let mut q = HostCommandQueue::default();
        let index = names.iter().position(|n| n == "last_bonus").unwrap();
        q.write_persist(PersistKey(index as u16), 12_000).unwrap();
        q.show_scene(SceneId(0)).unwrap();
        model.apply_commands(&q, 0);
        let DisplayContent::Lcd(list) = model.compose(400) else {
            panic!("LCD")
        };
        assert!(
            list.items
                .iter()
                .any(|i| matches!(i, LcdItem::Text { text, .. } if text == "+12,000"))
        );
        let p = model.persist().clone();
        assert_eq!(
            list,
            LcdDrawList::compose_with(&LcdSpec::default(), &bonus, 400, &st, &images, &p)
        );
        assert_ne!(
            list,
            LcdDrawList::compose(&LcdSpec::default(), &bonus, 400, &st, &images)
        );
    }
}
