//! Independent spec tests (KP-237, #534): the `[graphics.trails]` section of `config.toml`
//! and the Graphics panel. GPU-free, no sleeping, no wall-clock assertions (R6).
//!
//! Written from the brief's API contract alone.

use pin_app::ui::config::{AppConfig, ConfigWarning, TrailsColor, TrailsConfig};
use pin_app::ui::panels::{ALL_PANELS, visible_panels};
use pin_render::trails::{TrailColor, TrailParams};
use proptest::prelude::*;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("kp237_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn saved_text(c: &AppConfig, name: &str) -> String {
    let dir = scratch(name);
    let path = dir.join("config.toml");
    c.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
    text
}

fn warning_lines(w: &[ConfigWarning]) -> String {
    w.iter().map(|w| format!("{w}\n")).collect()
}

fn load_trails(body: &str) -> (TrailsConfig, Vec<String>) {
    let l = AppConfig::from_toml_str(&format!("[graphics.trails]\n{body}\n"));
    (
        l.config.graphics.trails,
        l.warnings.iter().map(ToString::to_string).collect(),
    )
}

fn non_default() -> TrailsConfig {
    TrailsConfig {
        enabled: true,
        length_ms: 400,
        opacity: 0.35,
        color: TrailsColor::Custom([255, 136, 0]),
        fade: 0.25,
        ..TrailsConfig::default()
    }
}

// ---- 18. defaults -----------------------------------------------------------

/// Test 18: the defaults are off / 250 ms / 0.6 / ball / 1.0, and `to_params` of the default
/// equals `TrailParams::default()`.
#[test]
fn t18_defaults() {
    let d = TrailsConfig::default();
    assert!(!d.enabled);
    assert_eq!(d.length_ms, 250);
    assert_eq!(d.opacity, 0.6);
    assert_eq!(d.color, TrailsColor::Ball);
    assert_eq!(d.fade, 1.0);
    assert_eq!(AppConfig::default().graphics.trails, d);
    assert_eq!(d.to_params(), TrailParams::default());
}

// ---- 19. round trip ---------------------------------------------------------

/// Test 19: each key loads.
#[test]
fn t19_each_key_loads() {
    let (t, w) = load_trails(
        "enabled = true\nlength_ms = 400\nopacity = 0.35\ncolor = \"#ff8800\"\nfade = 0.25",
    );
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(t, non_default());
    type Check = fn(&TrailsConfig) -> bool;
    let cases: [(&str, Check); 8] = [
        ("enabled = true", |t: &TrailsConfig| t.enabled),
        ("length_ms = 1000", |t: &TrailsConfig| t.length_ms == 1000),
        ("length_ms = 50", |t: &TrailsConfig| t.length_ms == 50),
        ("opacity = 0.0", |t: &TrailsConfig| t.opacity == 0.0),
        ("opacity = 1", |t: &TrailsConfig| t.opacity == 1.0),
        ("fade = 0.5", |t: &TrailsConfig| t.fade == 0.5),
        ("fade = 0", |t: &TrailsConfig| t.fade == 0.0),
        ("color = \"ball\"", |t: &TrailsConfig| {
            t.color == TrailsColor::Ball
        }),
    ];
    for (body, check) in cases {
        let (t, w) = load_trails(body);
        assert!(w.is_empty(), "{body}: {w:?}");
        assert!(check(&t), "{body}: {t:?}");
    }
}

/// Test 19: a non-default config saves, loads equal, and re-saves to the same bytes;
/// `opacity = 0.35` is written as `0.35`.
#[test]
fn t19_round_trip_and_stable_bytes() {
    let mut c = AppConfig::default();
    c.graphics.trails = non_default();
    let once = saved_text(&c, "rt1");
    assert!(once.contains("trails"), "{once}");
    assert!(
        once.lines().any(|l| l.trim() == "opacity = 0.35"),
        "shortest round-trip decimal:\n{once}"
    );
    assert!(
        once.lines().any(|l| l.trim() == "fade = 0.25"),
        "shortest round-trip decimal:\n{once}"
    );
    let l = AppConfig::from_toml_str(&once);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config.graphics.trails, c.graphics.trails);
    assert_eq!(l.config, c);
    let twice = saved_text(&l.config, "rt2");
    assert_eq!(twice, once, "save, load, save is byte-stable");
}

/// Test 21: colours are saved as `#RRGGBB`, or `ball`.
#[test]
fn t19_colour_is_saved_as_hex() {
    let mut c = AppConfig::default();
    c.graphics.trails = non_default();
    let text = saved_text(&c, "hex");
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("color"))
        .expect("color line");
    assert!(line.to_ascii_lowercase().contains("\"#ff8800\""), "{line}");
    c.graphics.trails.color = TrailsColor::Ball;
    c.graphics.trails.enabled = true;
    let text = saved_text(&c, "ball");
    assert!(
        text.contains("trails"),
        "a non-default enabled flag is written:\n{text}"
    );
    assert_eq!(
        AppConfig::from_toml_str(&text).config.graphics.trails.color,
        TrailsColor::Ball
    );
}

// ---- 20. defaults never written ---------------------------------------------

/// Test 20: a default config writes no `[graphics` table and no `trails`, and equals the
/// golden file byte for byte; the other goldens still hold.
#[test]
fn t20_defaults_are_never_written() {
    let text = saved_text(&AppConfig::default(), "golden_default");
    assert!(!text.contains("trails"), "{text}");
    assert!(!text.contains("[graphics"), "{text}");
    assert_eq!(text, fixture("kp211_golden_default.toml"));
    let t = AppConfig::default()
        .to_toml_string()
        .expect("the default config serializes");
    assert!(!t.contains("trails") && !t.contains("[graphics"), "{t}");
    for name in ["populated", "messy", "dualstage"] {
        let load = AppConfig::from_toml_str(&fixture(&format!("kp211_input_{name}.toml")));
        assert_eq!(
            saved_text(&load.config, &format!("golden_{name}")),
            fixture(&format!("kp211_golden_{name}.toml")),
            "{name}: saved bytes"
        );
        assert_eq!(
            warning_lines(&load.warnings),
            fixture(&format!("kp211_golden_{name}_warnings.txt")),
            "{name}: warnings"
        );
    }
}

/// Test 20: explicit default values in a file load to the default and are not written back.
#[test]
fn t20_explicit_defaults_are_not_written_back() {
    let l = AppConfig::from_toml_str(
        "[graphics.trails]\nenabled = false\nlength_ms = 250\nopacity = 0.6\ncolor = \"ball\"\nfade = 1.0\n",
    );
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config.graphics.trails, TrailsConfig::default());
    let text = saved_text(&l.config, "explicit_defaults");
    assert!(!text.contains("trails"), "{text}");
}

// ---- 21. validation ---------------------------------------------------------

/// Test 21: an out-of-range or wrongly typed value resets only that value to its default
/// with exactly one warning naming `graphics.trails.<key>`; the other keys keep their values.
#[test]
fn t21_invalid_values_reset_only_that_key() {
    let good = [
        ("enabled", "true"),
        ("length_ms", "400"),
        ("opacity", "0.35"),
        ("color", "\"#112233\""),
        ("fade", "0.25"),
    ];
    let bad: &[(&str, &[&str])] = &[
        ("length_ms", &["10", "5000", "-1", "\"x\""]),
        ("opacity", &["-0.1", "1.5", "\"x\""]),
        ("fade", &["2.0", "-0.5", "\"x\""]),
        ("enabled", &["3", "\"yes\""]),
        ("color", &["\"red\"", "\"#FFF\"", "\"#GGGGGG\"", "5"]),
    ];
    for (key, values) in bad {
        for v in *values {
            let mut body = String::new();
            for (k, g) in good {
                if k != *key {
                    body.push_str(&format!("{k} = {g}\n"));
                }
            }
            body.push_str(&format!("{key} = {v}\n"));
            let (t, w) = load_trails(&body);
            let ctx = format!("{key} = {v}");
            assert_eq!(w.len(), 1, "{ctx}: exactly one warning, got {w:?}");
            assert!(
                w[0].contains(&format!("graphics.trails.{key}")),
                "{ctx}: {}",
                w[0]
            );
            let d = TrailsConfig::default();
            let expect = TrailsConfig {
                enabled: if *key == "enabled" { d.enabled } else { true },
                length_ms: if *key == "length_ms" {
                    d.length_ms
                } else {
                    400
                },
                opacity: if *key == "opacity" { d.opacity } else { 0.35 },
                color: if *key == "color" {
                    d.color
                } else {
                    TrailsColor::Custom([0x11, 0x22, 0x33])
                },
                fade: if *key == "fade" { d.fade } else { 0.25 },
                ..TrailsConfig::default()
            };
            assert_eq!(t, expect, "{ctx}");
        }
    }
}

/// Test 21: both letter cases of a hex colour load; `ball` loads as `Ball`.
#[test]
fn t21_colour_forms() {
    for s in ["#ff8800", "#FF8800", "#Ff8800"] {
        let (t, w) = load_trails(&format!("color = \"{s}\""));
        assert!(w.is_empty(), "{s}: {w:?}");
        assert_eq!(t.color, TrailsColor::Custom([255, 136, 0]), "{s}");
    }
    let (t, w) = load_trails("color = \"ball\"");
    assert!(w.is_empty());
    assert_eq!(t.color, TrailsColor::Ball);
}

// ---- 22. unknown keys and a non-table ---------------------------------------

/// Test 22: an unknown key in `[graphics.trails]` is preserved, written back and warned about.
#[test]
fn t22_unknown_key_is_preserved() {
    let l = AppConfig::from_toml_str("[graphics.trails]\nenabled = true\nbogus = 1\n");
    let w: Vec<String> = l.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("graphics.trails.bogus"), "{}", w[0]);
    let t = &l.config.graphics.trails;
    assert!(t.enabled);
    assert!(t.extra.contains_key("bogus"), "{:?}", t.extra);
    let text = saved_text(&l.config, "unknown");
    assert!(
        text.lines().any(|l| l.trim() == "bogus = 1"),
        "written back:\n{text}"
    );
    let again = AppConfig::from_toml_str(&text);
    assert!(again.config.graphics.trails.extra.contains_key("bogus"));
    assert_eq!(saved_text(&again.config, "unknown2"), text, "stable");
}

/// Test 22: `graphics.trails` that is not a table does not panic and yields defaults with a
/// warning.
#[test]
fn t22_non_table_trails_gives_defaults_and_a_warning() {
    for body in [
        "trails = 3",
        "trails = \"on\"",
        "trails = [1, 2]",
        "trails = true",
    ] {
        let l = AppConfig::from_toml_str(&format!("[graphics]\n{body}\n"));
        assert_eq!(l.config.graphics.trails, TrailsConfig::default(), "{body}");
        assert!(!l.warnings.is_empty(), "{body}: a warning is expected");
        let text = l
            .warnings
            .iter()
            .map(ToString::to_string)
            .collect::<String>();
        assert!(text.contains("graphics.trails"), "{body}: {text}");
    }
}

// ---- 23. to_params ----------------------------------------------------------

/// Test 23: `to_params` maps every field.
#[test]
fn t23_to_params() {
    let p = non_default().to_params();
    assert!(p.enabled);
    assert_eq!(p.length_ms, 400);
    assert_eq!(p.opacity, 0.35);
    assert_eq!(p.fade, 0.25);
    match p.color {
        TrailColor::Fixed(c) => {
            assert!((c[0] - 1.0).abs() < 1e-6);
            assert!((c[1] - 136.0 / 255.0).abs() < 1e-6);
            assert!(c[2].abs() < 1e-6);
        }
        other => panic!("Custom must map to Fixed, got {other:?}"),
    }
    let ball = TrailsConfig {
        color: TrailsColor::Ball,
        ..non_default()
    }
    .to_params();
    assert_eq!(ball.color, TrailColor::BallTint);
    let red = TrailsConfig {
        color: TrailsColor::Custom([255, 0, 0]),
        ..non_default()
    }
    .to_params();
    assert_eq!(red.color, TrailColor::Fixed([1.0, 0.0, 0.0]));
}

// ---- 24. bounded random input -----------------------------------------------

fn value_literal() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i64>().prop_map(|v| v.to_string()),
        (-10.0f64..10.0).prop_map(|v| format!("{v:?}")),
        Just("nan".to_string()),
        Just("inf".to_string()),
        Just("-inf".to_string()),
        any::<bool>().prop_map(|b| b.to_string()),
        "[ -~]{0,12}".prop_map(|s| format!("{s:?}")),
        "#[0-9a-fA-F]{0,8}".prop_map(|s| format!("\"{s}\"")),
        Just("[1, 2]".to_string()),
        Just("{ a = 1 }".to_string()),
        Just("2024-01-01T00:00:00Z".to_string()),
    ]
}

fn assert_sane(c: &AppConfig) -> Result<(), TestCaseError> {
    let t = &c.graphics.trails;
    prop_assert!(
        (50..=1000).contains(&t.length_ms),
        "length_ms {}",
        t.length_ms
    );
    prop_assert!(
        t.opacity.is_finite() && (0.0..=1.0).contains(&t.opacity),
        "opacity {}",
        t.opacity
    );
    prop_assert!(
        t.fade.is_finite() && (0.0..=1.0).contains(&t.fade),
        "fade {}",
        t.fade
    );
    let p = t.to_params();
    prop_assert!((50..=1000).contains(&p.length_ms));
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Test 24: random TOML values for each key never panic; whatever loads is in range.
    #[test]
    fn t24_random_values_never_panic(
        enabled in value_literal(),
        length in value_literal(),
        opacity in value_literal(),
        color in value_literal(),
        fade in value_literal(),
        extra in value_literal(),
    ) {
        let text = format!(
            "[graphics.trails]\nenabled = {enabled}\nlength_ms = {length}\nopacity = {opacity}\ncolor = {color}\nfade = {fade}\nzzz = {extra}\n"
        );
        let l = AppConfig::from_toml_str(&text);
        assert_sane(&l.config)?;
        let saved = saved_text(&l.config, "prop_values");
        let again = AppConfig::from_toml_str(&saved);
        assert_sane(&again.config)?;
        prop_assert_eq!(&again.config.graphics.trails, &l.config.graphics.trails);
    }

    /// Test 24: random bytes, with and without a valid `[graphics.trails]` header, never
    /// panic.
    #[test]
    fn t24_random_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..400),
        header in any::<bool>(),
    ) {
        let body = String::from_utf8_lossy(&bytes);
        let text = if header { format!("[graphics.trails]\n{body}") } else { body.into_owned() };
        let l = AppConfig::from_toml_str(&text);
        assert_sane(&l.config)?;
    }

    /// Test 24: printable random lines under the header (more likely to parse).
    #[test]
    fn t24_random_lines_never_panic(lines in prop::collection::vec("[a-z_]{1,10} = [ -~]{0,20}", 0..12)) {
        let text = format!("[graphics.trails]\n{}\n", lines.join("\n"));
        let l = AppConfig::from_toml_str(&text);
        assert_sane(&l.config)?;
    }
}

// ---- 25. panels -------------------------------------------------------------

/// Test 25: Graphics and Cabinet are visible, with all three empty panels hidden.
#[test]
fn t25_graphics_panel_is_visible() {
    let g = ALL_PANELS
        .iter()
        .find(|p| p.title() == "Graphics")
        .expect("Graphics panel");
    assert!(g.visible());
    assert_eq!(ALL_PANELS.len(), 10);
    let cabinet = ALL_PANELS
        .iter()
        .find(|p| p.title() == "Cabinet")
        .expect("Cabinet panel");
    assert!(cabinet.visible());
    let hidden: Vec<_> = ALL_PANELS
        .iter()
        .filter(|p| !p.visible())
        .map(|p| p.title())
        .collect();
    assert_eq!(hidden, ["Physics", "Audio", "Controls"]);
    for name in ["Physics", "Audio", "Controls"] {
        let p = ALL_PANELS
            .iter()
            .find(|p| p.title() == name)
            .unwrap_or_else(|| panic!("{name}"));
        assert!(!p.visible(), "{name} stays hidden");
    }
    assert!(visible_panels().any(|p| p.title() == "Graphics"));
    let shown: Vec<_> = visible_panels().map(|p| p.title()).collect();
    // KP-238 shows the Frame pacing tab after Game, before Graphics.
    assert_eq!(
        shown,
        [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics",
            "Cabinet",
        ]
    );
}
