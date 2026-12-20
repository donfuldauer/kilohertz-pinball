//! #534 KP-237: the `[graphics.trails]` settings of `config.toml` (GPU-free,
//! no sleeping, no wall-clock assertions). Each test names the requirement
//! it checks.

use pin_app::ui::config::{
    AppConfig, ConfigWarning, TRAIL_LENGTH_DEFAULT_MS, TRAIL_LENGTH_MAX_MS, TRAIL_LENGTH_MIN_MS,
    TrailsColor, TrailsConfig,
};
use pin_render::trails::{TrailColor, TrailParams};
use proptest::prelude::*;
use std::path::Path;

fn invalid_keys(w: &[ConfigWarning]) -> Vec<String> {
    w.iter()
        .filter_map(|w| match w {
            ConfigWarning::InvalidValue { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect()
}

/// Requirement "off by default" and the settings' defaults.
#[test]
fn kp237_default_trails_config() {
    let d = TrailsConfig::default();
    assert!(!d.enabled);
    assert_eq!(d.length_ms, 250);
    assert_eq!(d.opacity, 0.6);
    assert_eq!(d.color, TrailsColor::Ball);
    assert_eq!(d.fade, 1.0);
    assert!(d.extra.is_empty() && d.is_empty() && d.values_are_default());
    assert_eq!(
        (
            TRAIL_LENGTH_MIN_MS,
            TRAIL_LENGTH_MAX_MS,
            TRAIL_LENGTH_DEFAULT_MS
        ),
        (50, 1000, 250)
    );
    assert_eq!(AppConfig::default().graphics.trails, d);
    assert_eq!(d.to_params(), TrailParams::default());
}

/// Requirement "settings persist in config.toml": every key loads.
#[test]
fn kp237_every_key_loads() {
    let l = AppConfig::from_toml_str(
        "[graphics.trails]\nenabled = true\nlength_ms = 400\nopacity = 0.75\n\
         color = \"#ff8000\"\nfade = 0.5\n",
    );
    assert_eq!(l.warnings, []);
    let t = &l.config.graphics.trails;
    assert!(t.enabled);
    assert_eq!(t.length_ms, 400);
    assert_eq!(t.opacity, 0.75);
    assert_eq!(t.color, TrailsColor::Custom([0xFF, 0x80, 0x00]));
    assert_eq!(t.fade, 0.5);
    // Integers are accepted for the fractions; the bounds are inclusive.
    let l = AppConfig::from_toml_str(
        "[graphics.trails]\nlength_ms = 50\nopacity = 1\nfade = 0\ncolor = \"ball\"\n",
    );
    assert_eq!(l.warnings, []);
    assert_eq!(l.config.graphics.trails.length_ms, 50);
    assert_eq!(l.config.graphics.trails.opacity, 1.0);
    let l = AppConfig::from_toml_str("[graphics.trails]\nlength_ms = 1000\n");
    assert_eq!(l.warnings, []);
    assert_eq!(l.config.graphics.trails.length_ms, 1000);
}

/// Out-of-range and mistyped values reset that value to its default with
/// exactly one warning naming `graphics.trails.<key>`; the other values of
/// the sub-section are kept.
#[test]
fn kp237_bad_values_reset_with_one_warning() {
    let cases: &[(&str, &str)] = &[
        ("length_ms", "49"),
        ("length_ms", "1001"),
        ("length_ms", "-5"),
        ("length_ms", "1.5"),
        ("length_ms", "\"long\""),
        ("length_ms", "99999999999"),
        ("opacity", "1.01"),
        ("opacity", "-0.1"),
        ("opacity", "nan"),
        ("opacity", "inf"),
        ("opacity", "\"half\""),
        ("fade", "2"),
        ("fade", "-inf"),
        ("fade", "[1]"),
        ("enabled", "1"),
        ("enabled", "\"yes\""),
        ("color", "\"#FFF\""),
        ("color", "\"red\""),
        ("color", "\"#GGGGGG\""),
        ("color", "\"Ball\""),
        ("color", "\"#12345678\""),
        ("color", "\"#é12345\""),
        ("color", "3"),
    ];
    for (key, value) in cases {
        let other = if *key == "fade" { "opacity" } else { "fade" };
        let text = format!("[graphics.trails]\n{key} = {value}\n{other} = 0.25\n");
        let l = AppConfig::from_toml_str(&text);
        assert_eq!(
            invalid_keys(&l.warnings),
            [format!("graphics.trails.{key}")],
            "{text}: {:?}",
            l.warnings
        );
        assert_eq!(l.warnings.len(), 1, "{text}");
        assert!(
            l.warnings[0]
                .to_string()
                .contains(&format!("graphics.trails.{key}"))
        );
        let mut expect = TrailsConfig::default();
        if *key == "fade" {
            expect.opacity = 0.25;
        } else {
            expect.fade = 0.25;
        }
        assert_eq!(l.config.graphics.trails, expect, "{text}");
    }
    // A non-table `trails` is dropped with one warning.
    let l = AppConfig::from_toml_str("[graphics]\ntrails = 3\n");
    assert_eq!(invalid_keys(&l.warnings), ["graphics.trails"]);
    assert_eq!(l.config, AppConfig::default());
}

/// `color`: "ball" and "#RRGGBB" in either case; written upper-case.
#[test]
fn kp237_color_parse_and_text() {
    assert_eq!(TrailsColor::parse("ball"), Some(TrailsColor::Ball));
    assert_eq!(
        TrailsColor::parse("#A0b1C2"),
        Some(TrailsColor::Custom([0xA0, 0xB1, 0xC2]))
    );
    assert_eq!(
        TrailsColor::parse("#ffffff"),
        Some(TrailsColor::Custom([255; 3]))
    );
    for bad in [
        "#FFF", "red", "#GGGGGG", "", "#", "BALL", " ball", "#1234567", "#+12345",
    ] {
        assert_eq!(TrailsColor::parse(bad), None, "{bad}");
    }
    assert_eq!(TrailsColor::Ball.to_config_string(), "ball");
    assert_eq!(
        TrailsColor::Custom([1, 0xAB, 255]).to_config_string(),
        "#01ABFF"
    );
}

/// Unknown keys inside `[graphics.trails]` are preserved in
/// `TrailsConfig::extra`, warned as `graphics.trails.<key>` and written
/// back.
#[test]
fn kp237_unknown_key_preserved_and_warned() {
    let l = AppConfig::from_toml_str("[graphics.trails]\nenabled = true\nsparkle = 3\n");
    assert_eq!(
        l.warnings,
        [ConfigWarning::UnknownKey("graphics.trails.sparkle".into())]
    );
    let t = &l.config.graphics.trails;
    assert!(t.enabled);
    assert_eq!(t.extra.get("sparkle"), Some(&toml::Value::Integer(3)));
    assert!(!l.config.graphics.extra.contains_key("trails"));
    let text = l.config.to_toml_string().unwrap();
    assert!(text.contains("sparkle = 3"), "{text}");
    let back = AppConfig::from_toml_str(&text);
    assert_eq!(back.config, l.config);
    assert_eq!(back.config.to_toml_string().unwrap(), text);
    // Only an unknown key, every value at its default: still written back.
    let l = AppConfig::from_toml_str("[graphics.trails]\nfuture = \"x\"\n");
    assert!(!l.config.graphics.is_empty());
    let text = l.config.to_toml_string().unwrap();
    assert!(text.contains("future = \"x\""), "{text}");
    assert_eq!(
        AppConfig::from_toml_str(&text).config.graphics.trails.extra,
        l.config.graphics.trails.extra
    );
}

/// Requirement "unknown key preserved" (regression of the spec test t24,
/// minimal input `zzz = nan`): a preserved unknown NaN float leaves
/// `TrailsConfig` equality reflexive, so a saved and reloaded config equals
/// the loaded one; other differences in `extra` still compare unequal.
#[test]
fn kp237_unknown_nan_key_keeps_equality_reflexive() {
    let l = AppConfig::from_toml_str(
        "[graphics.trails]
zzz = nan
nested = [nan, 1.5]
",
    );
    let t = &l.config.graphics.trails;
    assert!(matches!(t.extra.get("zzz"), Some(toml::Value::Float(x)) if x.is_nan()));
    assert_eq!(t, &t.clone());
    let text = l.config.to_toml_string().unwrap();
    let back = AppConfig::from_toml_str(&text);
    assert_eq!(back.config.graphics.trails, l.config.graphics.trails);
    let mut other = t.clone();
    other.extra.insert("zzz".into(), toml::Value::Float(1.0));
    assert_ne!(&other, t);
    let mut other = t.clone();
    other.extra.remove("nested");
    assert_ne!(&other, t);
    let mut other = t.clone();
    other.enabled = !other.enabled;
    assert_ne!(&other, t);
}

/// Requirement "no regressions": a default config writes no new bytes (no
/// `[graphics]` table), equal to the KP-211 golden; an explicitly default
/// sub-section loads to an empty `[graphics]`.
#[test]
fn kp237_default_save_has_no_new_bytes() {
    let text = AppConfig::default().to_toml_string().unwrap();
    let golden = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kp211_golden_default.toml"),
    )
    .unwrap();
    assert_eq!(text, golden);
    assert!(!text.contains("graphics"));
    let l = AppConfig::from_toml_str(
        "[graphics.trails]\nenabled = false\nlength_ms = 250\nopacity = 0.6\ncolor = \"ball\"\nfade = 1.0\n",
    );
    assert_eq!(l.warnings, []);
    assert!(l.config.graphics.is_empty());
    assert!(!l.config.to_toml_string().unwrap().contains("graphics"));
}

/// A non-default config round-trips byte-identically (the fractions as
/// shortest decimals).
#[test]
fn kp237_non_default_round_trip_is_byte_identical() {
    let mut c = AppConfig::default();
    c.graphics.trails = TrailsConfig {
        enabled: true,
        length_ms: 650,
        opacity: 0.35,
        color: TrailsColor::Custom([0x40, 0xE0, 0xFF]),
        fade: 0.7,
        extra: toml::Table::new(),
    };
    let text = c.to_toml_string().unwrap();
    assert!(text.contains("[graphics.trails]"), "{text}");
    assert!(text.contains("opacity = 0.35\n"), "{text}");
    assert!(text.contains("fade = 0.7\n"), "{text}");
    assert!(text.contains("color = \"#40E0FF\""), "{text}");
    let back = AppConfig::from_toml_str(&text);
    assert_eq!(back.warnings, []);
    assert_eq!(back.config, c);
    assert_eq!(back.config.to_toml_string().unwrap(), text);
}

/// `to_params`: the settings map to the renderer's parameters; a custom
/// colour's bytes become `v / 255` (no gamma).
#[test]
fn kp237_to_params_mapping() {
    let t = TrailsConfig {
        enabled: true,
        length_ms: 500,
        opacity: 0.25,
        color: TrailsColor::Custom([255, 51, 0]),
        fade: 0.5,
        extra: toml::Table::new(),
    };
    let p = t.to_params();
    assert!(p.enabled);
    assert_eq!(p.length_ms, 500);
    assert_eq!(p.opacity, 0.25);
    assert_eq!(p.fade, 0.5);
    assert_eq!(p.color, TrailColor::Fixed([1.0, 0.2, 0.0]));
    let ball = TrailsConfig {
        color: TrailsColor::Ball,
        length_ms: 5,
        ..t
    };
    assert_eq!(ball.to_params().color, TrailColor::BallTint);
    assert_eq!(ball.to_params().length_ms, 50, "sanitized");
}

proptest! {
    /// R11: random bytes as `config.toml` never panic, and whatever loads
    /// has trail values in range.
    #[test]
    fn kp237_random_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut text = b"[graphics.trails]\n".to_vec();
        text.extend_from_slice(&bytes);
        let l = AppConfig::from_toml_bytes(&text);
        let t = &l.config.graphics.trails;
        prop_assert!((50..=1000).contains(&t.length_ms));
        prop_assert!((0.0..=1.0).contains(&t.opacity) && (0.0..=1.0).contains(&t.fade));
    }

    /// R11: random TOML values for every `[graphics.trails]` key never
    /// panic; each bad value gives one warning for its key and the default,
    /// and what loads saves and reloads unchanged.
    #[test]
    fn kp237_random_values_never_panic(
        values in prop::collection::vec(
            (
                prop::sample::select(vec!["enabled", "length_ms", "opacity", "color", "fade", "zz"]),
                prop_oneof![
                    any::<i64>().prop_map(|v| v.to_string()),
                    any::<f64>().prop_map(|v| format!("{v:?}")),
                    any::<bool>().prop_map(|v| v.to_string()),
                    "[#a-zA-Z0-9]{0,9}".prop_map(|s| format!("{s:?}")),
                    Just("nan".to_owned()),
                    Just("[1, 2]".to_owned()),
                    Just("{ a = 1 }".to_owned()),
                    Just("1979-05-27".to_owned()),
                ],
            ),
            0..6,
        ),
    ) {
        let mut text = String::from("[graphics.trails]\n");
        let mut seen = Vec::new();
        for (k, v) in values {
            if !seen.contains(&k) {
                seen.push(k);
                text.push_str(&format!("{k} = {v}\n"));
            }
        }
        let l = AppConfig::from_toml_str(&text);
        let t = &l.config.graphics.trails;
        prop_assert!((50..=1000).contains(&t.length_ms));
        prop_assert!((0.0..=1.0).contains(&t.opacity) && (0.0..=1.0).contains(&t.fade));
        for w in &l.warnings {
            if let ConfigWarning::InvalidValue { key, .. } = w {
                prop_assert!(key.starts_with("graphics.trails."), "{}", key);
            }
        }
        // Saving and reloading keeps the values and the text (preserved
        // unknown values may be NaN, never equal: compare the text).
        let saved = l.config.to_toml_string().unwrap();
        let back = AppConfig::from_toml_str(&saved);
        let b = &back.config.graphics.trails;
        prop_assert_eq!(
            (b.enabled, b.length_ms, b.opacity, b.color, b.fade),
            (t.enabled, t.length_ms, t.opacity, t.color, t.fade)
        );
        prop_assert_eq!(back.config.to_toml_string().unwrap(), saved);
    }
}
