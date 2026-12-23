//! #535 KP-238 (Frame pacing): Independent Tester spec tests for the
//! `[display_pacing]` section of `config.toml` (brief requirement 4,
//! INTERFACE 1), written from the brief alone: keys `vsync` ("on", "off",
//! "adaptive"), `vrr`, `frame_limit_hz` (0 = off, else 30..=500) and
//! `show_fps`; defaults { On, false, 0, false } reproduce today's
//! behaviour; a default section is never written; existing files re-save
//! byte-identically; unknown keys are preserved and warned; a bad limit is
//! reset to 0 with one warning; a bad `vsync` behaves like any bad enum.
//!
//! GPU-free, no sleeping, no wall clock (R5, R6). The random-bytes run is
//! seeded (R3, R11).

use pin_app::ui::config::{DisplayPacingConfig, MAX_FRAME_LIMIT_HZ, MIN_FRAME_LIMIT_HZ, VsyncMode};
use pin_app::ui::{AppConfig, ConfigWarning};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("spec_pacing_cfg_{name}"));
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

/// Requirement 4: the defaults are { On, false, 0, false }, empty, and a
/// default config writes no `[display_pacing]` table.
#[test]
fn defaults_reproduce_todays_behaviour() {
    let d = DisplayPacingConfig::default();
    assert_eq!(d.vsync, VsyncMode::On);
    assert!(!d.vrr);
    assert_eq!(d.frame_limit_hz, 0);
    assert!(!d.show_fps);
    assert!(d.is_empty());
    assert_eq!(AppConfig::default().display_pacing, d);
    let l = AppConfig::from_toml_str("");
    assert!(l.warnings.is_empty());
    assert_eq!(l.config.display_pacing, d);
    let out = saved_text(&AppConfig::default(), "default");
    assert!(!out.contains("display_pacing"), "{out}");
    assert_eq!(out, fixture("kp211_golden_default.toml"));
}

/// Requirement 4: `vsync` serialises snake_case.
#[test]
fn vsync_values_load() {
    for (text, want) in [
        ("on", VsyncMode::On),
        ("off", VsyncMode::Off),
        ("adaptive", VsyncMode::Adaptive),
    ] {
        let l = AppConfig::from_toml_str(&format!("[display_pacing]\nvsync = \"{text}\"\n"));
        assert!(l.warnings.is_empty(), "{text}: {:?}", l.warnings);
        assert_eq!(l.config.display_pacing.vsync, want, "{text}");
    }
}

/// Sets some pacing keys.
type SetPacing = fn(&mut DisplayPacingConfig);

/// Requirement 4: every key round-trips through `save` then `load`, alone
/// and together, and the saved section is a fixed point.
#[test]
fn every_key_round_trips() {
    let cases: [(&str, SetPacing); 6] = [
        ("vsync_off", |p| p.vsync = VsyncMode::Off),
        ("vsync_adaptive", |p| p.vsync = VsyncMode::Adaptive),
        ("vrr", |p| p.vrr = true),
        ("limit", |p| p.frame_limit_hz = 144),
        ("fps", |p| p.show_fps = true),
        ("all", |p| {
            p.vsync = VsyncMode::Adaptive;
            p.vrr = true;
            p.frame_limit_hz = 500;
            p.show_fps = true;
        }),
    ];
    for (name, set) in cases {
        let mut c = AppConfig::default();
        set(&mut c.display_pacing);
        assert!(!c.display_pacing.is_empty(), "{name}");
        let dir = scratch(name);
        let path = dir.join("config.toml");
        c.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[display_pacing]"), "{name}: {text}");
        let l = AppConfig::load(&path);
        assert!(l.warnings.is_empty(), "{name}: {:?}", l.warnings);
        assert_eq!(l.config.display_pacing, c.display_pacing, "{name}");
        assert_eq!(l.config, c, "{name}");
        l.config.save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{name}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Requirement 4: `frame_limit_hz` 0, 30 and 500 (and every value between)
/// are accepted without a warning.
#[test]
fn frame_limit_in_range_is_accepted() {
    for hz in [0, MIN_FRAME_LIMIT_HZ, 60, 144, 237, MAX_FRAME_LIMIT_HZ] {
        let l = AppConfig::from_toml_str(&format!("[display_pacing]\nframe_limit_hz = {hz}\n"));
        assert!(l.warnings.is_empty(), "{hz}: {:?}", l.warnings);
        assert_eq!(l.config.display_pacing.frame_limit_hz, hz);
    }
    for hz in MIN_FRAME_LIMIT_HZ..=MAX_FRAME_LIMIT_HZ {
        let l = AppConfig::from_toml_str(&format!("[display_pacing]\nframe_limit_hz = {hz}\n"));
        assert!(l.warnings.is_empty(), "{hz}");
        assert_eq!(l.config.display_pacing.frame_limit_hz, hz);
    }
}

/// Requirement 4: 29, 501 and 10000 are reset to 0 with exactly one
/// `InvalidValue` keyed `display_pacing.frame_limit_hz`; the other keys are
/// kept.
#[test]
fn frame_limit_out_of_range_resets_with_one_warning() {
    for bad in ["1", "29", "501", "10000", "4294967295"] {
        let l = AppConfig::from_toml_str(&format!(
            "[display_pacing]\nshow_fps = true\nframe_limit_hz = {bad}\nvsync = \"off\"\n"
        ));
        assert_eq!(l.config.display_pacing.frame_limit_hz, 0, "{bad}");
        assert!(l.config.display_pacing.show_fps, "{bad}");
        assert_eq!(l.config.display_pacing.vsync, VsyncMode::Off, "{bad}");
        assert_eq!(l.warnings.len(), 1, "{bad}: {:?}", l.warnings);
        assert!(
            matches!(&l.warnings[0], ConfigWarning::InvalidValue { key, .. }
                if key == "display_pacing.frame_limit_hz"),
            "{bad}: {:?}",
            l.warnings
        );
    }
}

/// The shape of the warnings a bad enum value gives elsewhere in the file
/// (the existing `display_mode`): the keys of its `InvalidValue`s, and
/// whether the value fell back to its default.
fn bad_enum_shape() -> (usize, bool) {
    let l = AppConfig::from_toml_str("display_mode = \"sideways\"\n");
    let n = l
        .warnings
        .iter()
        .filter(|w| matches!(w, ConfigWarning::InvalidValue { key, .. } if key == "display_mode"))
        .count();
    assert_eq!(n, l.warnings.len(), "{:?}", l.warnings);
    (
        n,
        l.config.display_mode == AppConfig::default().display_mode,
    )
}

/// Requirement 4: an invalid `vsync` string behaves like a bad
/// `display_mode`: the same number of `InvalidValue` warnings, keyed with
/// its dotted key, and the default value; the other keys are kept.
#[test]
fn invalid_vsync_behaves_like_any_bad_enum() {
    let (n, reset) = bad_enum_shape();
    assert_eq!((n, reset), (1, true), "the existing shape");
    for bad in ["\"sometimes\"", "\"On\"", "1", "true", "\"\""] {
        let l = AppConfig::from_toml_str(&format!(
            "[display_pacing]\nvsync = {bad}\nvrr = true\nframe_limit_hz = 60\n"
        ));
        assert_eq!(l.config.display_pacing.vsync, VsyncMode::On, "{bad}");
        assert!(l.config.display_pacing.vrr, "{bad}");
        assert_eq!(l.config.display_pacing.frame_limit_hz, 60, "{bad}");
        assert_eq!(l.warnings.len(), n, "{bad}: {:?}", l.warnings);
        assert!(
            matches!(&l.warnings[0], ConfigWarning::InvalidValue { key, .. }
                if key == "display_pacing.vsync"),
            "{bad}: {:?}",
            l.warnings
        );
    }
}

/// Requirement 4: an unknown key in `[display_pacing]` is preserved on save
/// and warned as `display_pacing.<key>`.
#[test]
fn unknown_keys_are_preserved_and_warned() {
    let l = AppConfig::from_toml_str(
        "[display_pacing]\nsmoothing = 3\nvsync = \"adaptive\"\nnote = \"x\"\n",
    );
    let mut w = l.warnings.clone();
    w.sort_by_key(|w| format!("{w:?}"));
    assert_eq!(
        w,
        vec![
            ConfigWarning::UnknownKey("display_pacing.note".to_owned()),
            ConfigWarning::UnknownKey("display_pacing.smoothing".to_owned()),
        ]
    );
    assert_eq!(l.config.display_pacing.vsync, VsyncMode::Adaptive);
    assert!(!l.config.display_pacing.is_empty());
    let out = saved_text(&l.config, "unknown");
    assert!(out.contains("[display_pacing]"), "{out}");
    assert!(out.contains("smoothing = 3"), "{out}");
    assert!(out.contains("note = \"x\""), "{out}");
    assert!(out.contains("vsync = \"adaptive\""), "{out}");
    let again = AppConfig::from_toml_str(&out);
    assert_eq!(again.config, l.config);
    assert_eq!(saved_text(&again.config, "unknown2"), out, "fixed point");
    // An unknown key alone keeps the section (it is not empty).
    let l = AppConfig::from_toml_str("[display_pacing]\nfuture = 1\n");
    assert_eq!(
        l.warnings,
        vec![ConfigWarning::UnknownKey(
            "display_pacing.future".to_owned()
        )]
    );
    assert!(saved_text(&l.config, "unknown3").contains("future = 1"));
}

/// Requirement 4: a section of defaults and an empty section load with no
/// warning and are not written back; a file without the section re-saves
/// byte-identically.
#[test]
fn default_and_empty_sections_are_not_written() {
    let l = AppConfig::from_toml_str("[display_pacing]\n");
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config, AppConfig::default());
    assert!(!saved_text(&l.config, "empty").contains("display_pacing"));
    let l = AppConfig::from_toml_str(
        "[display_pacing]\nvsync = \"on\"\nvrr = false\nframe_limit_hz = 0\nshow_fps = false\n",
    );
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config, AppConfig::default());
    assert!(!saved_text(&l.config, "explicit").contains("display_pacing"));
    // A file without the section (and with other sections) is unchanged.
    let text = "wireframe = true\n\n[game]\nresume_countdown_s = 2\n";
    let l = AppConfig::from_toml_str(text);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    let once = saved_text(&l.config, "other");
    assert!(!once.contains("display_pacing"), "{once}");
    assert_eq!(
        saved_text(&AppConfig::from_toml_str(&once).config, "other2"),
        once
    );
}

/// Requirement 4: every config fixture already in `tests/fixtures` re-saves
/// byte-identically (the canonical goldens) or to its recorded golden (the
/// inputs), with no `[display_pacing]` table added.
#[test]
fn existing_fixtures_resave_byte_identically() {
    for name in ["default", "populated", "messy", "dualstage"] {
        let text = fixture(&format!("kp211_golden_{name}.toml"));
        let l = AppConfig::from_toml_str(&text);
        let out = saved_text(&l.config, &format!("golden_{name}"));
        assert_eq!(out, text, "{name}");
        assert!(!out.contains("display_pacing"), "{name}");
        assert_eq!(l.config.display_pacing, DisplayPacingConfig::default());
    }
    for name in ["populated", "messy", "dualstage"] {
        let l = AppConfig::from_toml_str(&fixture(&format!("kp211_input_{name}.toml")));
        assert_eq!(
            saved_text(&l.config, &format!("input_{name}")),
            fixture(&format!("kp211_golden_{name}.toml")),
            "{name}"
        );
    }
}

/// Requirement 4: the section is accepted in any key order (all 24 orders of
/// the four keys).
#[test]
fn any_key_order() {
    let lines = [
        "vsync = \"off\"",
        "vrr = true",
        "frame_limit_hz = 165",
        "show_fps = true",
    ];
    let mut want: Option<AppConfig> = None;
    let mut count = 0;
    for a in 0..4 {
        for b in 0..4 {
            for c in 0..4 {
                for d in 0..4 {
                    let idx = [a, b, c, d];
                    let mut seen = [false; 4];
                    if idx.iter().any(|&i| std::mem::replace(&mut seen[i], true)) {
                        continue;
                    }
                    count += 1;
                    let body: String = idx.iter().map(|&i| format!("{}\n", lines[i])).collect();
                    let l = AppConfig::from_toml_str(&format!("[display_pacing]\n{body}"));
                    assert!(l.warnings.is_empty(), "{idx:?}: {:?}", l.warnings);
                    let p = &l.config.display_pacing;
                    assert_eq!(p.vsync, VsyncMode::Off);
                    assert!(p.vrr && p.show_fps);
                    assert_eq!(p.frame_limit_hz, 165);
                    match &want {
                        None => want = Some(l.config),
                        Some(w) => assert_eq!(&l.config, w, "{idx:?}"),
                    }
                }
            }
        }
    }
    assert_eq!(count, 24);
    // Also with the section between other sections and in inline form.
    let l = AppConfig::from_toml_str(
        "[game]\npause_on_menu = false\n\n[display_pacing]\nshow_fps = true\n\n[audio]\n",
    );
    assert!(l.config.display_pacing.show_fps);
    assert!(!l.config.game.pause_on_menu);
    let l = AppConfig::from_toml_str("display_pacing = { vrr = true, vsync = \"adaptive\" }\n");
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert!(l.config.display_pacing.vrr);
    assert_eq!(l.config.display_pacing.vsync, VsyncMode::Adaptive);
}

/// R11 (requirement 4): a bounded, seeded random-bytes run (3000 inputs, each
/// beginning with `[display_pacing]\n`) never panics `AppConfig::load`, and
/// every loaded limit is 0 or in range.
#[test]
fn random_bytes_after_a_display_pacing_header_never_panic() {
    let dir = scratch("fuzz");
    let path = dir.join("config.toml");
    let mut state: u64 = 0x5EED_0535_0238_0001;
    let mut next = move || {
        // SplitMix64.
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let keys: [&[u8]; 5] = [
        b"vsync = ",
        b"vrr = ",
        b"frame_limit_hz = ",
        b"show_fps = ",
        b"[display_pacing.x]\n",
    ];
    for i in 0..3000 {
        let len = (next() % 2049) as usize;
        let mut bytes = b"[display_pacing]\n".to_vec();
        match i % 4 {
            0 => bytes.extend((0..len).map(|_| (next() >> 24) as u8)),
            1 => bytes.extend((0..len).map(|_| {
                let a = b" =\n\"[]._-0123456789aefnorstuv{},";
                a[(next() % a.len() as u64) as usize]
            })),
            2 => {
                for _ in 0..(len % 8) {
                    bytes.extend_from_slice(keys[(next() % 5) as usize]);
                    bytes.extend((0..(next() % 24)).map(|_| {
                        let a = b"0123456789-+e. \"onfadptiverulsx";
                        a[(next() % a.len() as u64) as usize]
                    }));
                    bytes.push(b'\n');
                }
            }
            _ => {
                bytes.extend_from_slice(b"frame_limit_hz = ");
                bytes.extend((0..len.min(40)).map(|_| b"0123456789-+e._x"[(next() % 16) as usize]));
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        let l = AppConfig::from_toml_str(&text);
        let hz = l.config.display_pacing.frame_limit_hz;
        assert!(hz == 0 || (30..=500).contains(&hz), "case {i}: {hz}");
        std::fs::write(&path, &bytes).unwrap();
        let l2 = AppConfig::load(&path);
        let hz = l2.config.display_pacing.frame_limit_hz;
        assert!(hz == 0 || (30..=500).contains(&hz), "case {i}: {hz}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
