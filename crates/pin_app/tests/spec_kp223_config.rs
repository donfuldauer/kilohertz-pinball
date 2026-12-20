//! #520 KP-223 (Pause): Independent Tester spec tests for the three pause
//! settings under `[game]` (brief item 6), written from the brief's API
//! contract alone: `pause_on_menu` (default true), `pause_on_focus_loss`
//! (default true) and `resume_countdown_s` (0..=3, default 0).
//!
//! GPU-free, no sleeping, no wall-clock assertions (R6).

use pin_app::ui::{AppConfig, ConfigWarning};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("kp223_{name}"));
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

/// Defaults: pause on menu, pause on focus loss, no countdown.
#[test]
fn defaults_are_true_true_zero() {
    let g = AppConfig::default().game;
    assert!(g.pause_on_menu);
    assert!(g.pause_on_focus_loss);
    assert_eq!(g.resume_countdown_s, 0);
    let l = AppConfig::from_toml_str("");
    assert!(l.warnings.is_empty());
    assert!(l.config.game.pause_on_menu && l.config.game.pause_on_focus_loss);
    assert_eq!(l.config.game.resume_countdown_s, 0);
}

/// Each key loads from `[game]` and round-trips through save and load.
#[test]
fn each_key_round_trips_in_the_game_table() {
    let l = AppConfig::from_toml_str("[game]\npause_on_menu = false\n");
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert!(!l.config.game.pause_on_menu);
    assert!(l.config.game.pause_on_focus_loss);
    let out = saved_text(&l.config, "menu");
    assert!(
        out.contains("[game]\n") && out.contains("pause_on_menu = false"),
        "{out}"
    );
    assert_eq!(AppConfig::from_toml_str(&out).config, l.config);

    let l = AppConfig::from_toml_str("[game]\npause_on_focus_loss = false\n");
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert!(l.config.game.pause_on_menu && !l.config.game.pause_on_focus_loss);
    let out = saved_text(&l.config, "focus");
    assert!(out.contains("pause_on_focus_loss = false"), "{out}");
    assert_eq!(AppConfig::from_toml_str(&out).config, l.config);

    for n in 1..=3u8 {
        let l = AppConfig::from_toml_str(&format!("[game]\nresume_countdown_s = {n}\n"));
        assert!(l.warnings.is_empty(), "{n}: {:?}", l.warnings);
        assert_eq!(l.config.game.resume_countdown_s, n);
        let out = saved_text(&l.config, "countdown");
        assert!(out.contains(&format!("resume_countdown_s = {n}")), "{out}");
        assert_eq!(AppConfig::from_toml_str(&out).config, l.config);
    }
    let l = AppConfig::from_toml_str("[game]\nresume_countdown_s = 0\n");
    assert!(l.warnings.is_empty());
    assert_eq!(l.config.game.resume_countdown_s, 0);

    // All three set together.
    let all =
        "[game]\npause_on_menu = false\npause_on_focus_loss = false\nresume_countdown_s = 3\n";
    let l = AppConfig::from_toml_str(all);
    assert!(l.warnings.is_empty());
    let out = saved_text(&l.config, "all");
    let again = AppConfig::from_toml_str(&out);
    assert_eq!(again.config, l.config);
    assert!(again.warnings.is_empty());
}

/// Out-of-range countdowns give one `InvalidValue` warning each and reset to
/// the default (0), leaving the other keys alone.
#[test]
fn out_of_range_countdown_warns_once_and_resets() {
    for bad in ["4", "255", "256", "-1", "100000", "\"2\"", "1.5"] {
        let l = AppConfig::from_toml_str(&format!(
            "[game]\npause_on_menu = false\nresume_countdown_s = {bad}\n"
        ));
        assert_eq!(l.config.game.resume_countdown_s, 0, "{bad}");
        assert!(!l.config.game.pause_on_menu, "{bad}: the other key is kept");
        assert_eq!(l.warnings.len(), 1, "{bad}: {:?}", l.warnings);
        assert!(
            matches!(&l.warnings[0], ConfigWarning::InvalidValue { key, .. } if key == "game.resume_countdown_s"),
            "{bad}: {:?}",
            l.warnings
        );
    }
}

/// A default config writes no `[game]` table; existing fixture files re-save
/// byte-identically; a `[game]` table of defaults is not written back.
#[test]
fn default_game_section_is_not_written_and_fixtures_resave_identically() {
    let out = saved_text(&AppConfig::default(), "default");
    assert!(
        !out.contains("[game]") && !out.contains("pause_on"),
        "{out}"
    );
    assert_eq!(out, fixture("kp211_golden_default.toml"));
    for name in ["default", "populated", "messy", "dualstage"] {
        let text = fixture(&format!("kp211_golden_{name}.toml"));
        let l = AppConfig::from_toml_str(&text);
        assert_eq!(saved_text(&l.config, &format!("fx_{name}")), text, "{name}");
    }
    let l = AppConfig::from_toml_str(
        "[game]\npause_on_menu = true\npause_on_focus_loss = true\nresume_countdown_s = 0\n",
    );
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config, AppConfig::default());
    assert!(!saved_text(&l.config, "explicit_defaults").contains("[game]"));
}

/// Unknown `[game]` keys are reported as `game.<key>` and preserved next to
/// the pause keys.
#[test]
fn unknown_game_keys_are_preserved_and_named() {
    let l = AppConfig::from_toml_str(
        "[game]\nballs = 5\nresume_countdown_s = 2\npause_on_menu = false\n",
    );
    assert_eq!(
        l.warnings,
        vec![ConfigWarning::UnknownKey("game.balls".to_owned())]
    );
    assert_eq!(l.config.game.resume_countdown_s, 2);
    let out = saved_text(&l.config, "unknown");
    assert!(out.contains("balls = 5"), "{out}");
    assert!(out.contains("resume_countdown_s = 2"), "{out}");
    assert!(out.contains("pause_on_menu = false"), "{out}");
    let again = AppConfig::from_toml_str(&out);
    assert_eq!(again.config, l.config);
    assert_eq!(saved_text(&again.config, "unknown2"), out, "fixed point");
}

/// R11: at least 2000 bounded random byte strings (fixed seed) after a
/// `[game]` header never panic the loader, and the loaded values are in range.
#[test]
fn random_bytes_after_a_game_header_never_panic() {
    let dir = scratch("fuzz");
    let path = dir.join("config.toml");
    let mut state: u64 = 0x5EED_0223_0520_0001;
    let mut next = move || {
        // SplitMix64.
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    for i in 0..2200 {
        let len = (next() % 4097) as usize;
        let mut bytes = b"[game]\n".to_vec();
        match i % 3 {
            0 => bytes.extend((0..len).map(|_| (next() >> 24) as u8)),
            // Printable noise with TOML-ish punctuation reaches deeper.
            1 => bytes
                .extend((0..len).map(|_| b" =\n\"[]._-0123456789abcdefg"[(next() % 26) as usize])),
            _ => {
                bytes.extend_from_slice(b"resume_countdown_s = ");
                bytes.extend((0..len.min(40)).map(|_| b"0123456789-+e. x"[(next() % 16) as usize]));
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        let l = AppConfig::from_toml_str(&text);
        assert!(l.config.game.resume_countdown_s <= 3, "case {i}");
        std::fs::write(&path, &bytes).unwrap();
        let l2 = AppConfig::load(&path);
        assert!(l2.config.game.resume_countdown_s <= 3, "case {i}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
