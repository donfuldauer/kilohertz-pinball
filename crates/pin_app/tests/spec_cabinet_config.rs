//! #539 KP-242 Independent Tester spec tests: the `[cabinet]` section of
//! `config.toml` (requirement 6), the cabinet-mode camera default rule
//! (requirement 7) and the Cabinet menu tab (requirement 8), through the
//! public `pin_app::ui` API only.
//!
//! Check the section's bytes through TOML and its behavior through the
//! public menu, topology and camera configuration contracts.
//!
//! GPU-free, no sleeping, no wall-clock assertions (R5, R6).

use pin_app::ui::config::CabinetConfig;
use pin_app::ui::panels::{panel_for, visible_panels};
use pin_app::ui::{
    AppConfig, CameraPreset, ConfigWarning, DisplayMode, MenuController, MenuInput, MenuState,
    Panel, SettingRow,
};
use pin_core::{CabinetInput, InputEvent};
use pin_render::topology::{
    DisplayInfo, DisplayReport, Rect, RoleAssignment, RoleTransform, Rotation, SurfaceRole,
};
use proptest::prelude::*;
use std::path::Path;

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn save(c: &AppConfig) -> String {
    c.to_toml_string().expect("to_toml_string")
}

/// Every `[cabinet]` key with a valid non-default value, as TOML text.
const KEYS: [(&str, &str); 13] = [
    ("layout", "\"cabinet3_portrait\""),
    ("playfield_rotation", "90"),
    ("backglass_rotation", "180"),
    ("score_rotation", "270"),
    ("playfield_mirror", "true"),
    ("backglass_mirror", "true"),
    ("score_mirror", "true"),
    ("panel_width_mm", "951.9"),
    ("panel_height_mm", "535.4"),
    ("eye_x_m", "0.3"),
    ("eye_y_m", "-0.45"),
    ("eye_z_m", "0.8"),
    // The layout label: a preset id other than the first above.
    ("layout", "\"single\""),
];

fn section(lines: &[(&str, &str)]) -> String {
    let mut s = String::from("[cabinet]\n");
    for (k, v) in lines {
        s.push_str(&format!("{k} = {v}\n"));
    }
    s
}

/// The `[cabinet]` table of a saved file (the text from the header to the
/// next table header).
fn cabinet_table(text: &str) -> Option<String> {
    let start = text.find("[cabinet]\n")?;
    let rest = &text[start + "[cabinet]\n".len()..];
    let end = rest.find("\n[").map(|e| e + 1).unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

fn invalid_for<'a>(w: &'a [ConfigWarning], key: &str) -> Vec<&'a ConfigWarning> {
    w.iter()
        .filter(|w| matches!(w, ConfigWarning::InvalidValue { key: k, .. } if k == key))
        .collect()
}

// ---------------------------------------------------------------------------
// Requirement 6: the `[cabinet]` section
// ---------------------------------------------------------------------------

/// Requirement 6: an absent or empty `[cabinet]` loads with no warning and
/// the default config writes no `[cabinet]`; the existing golden fixtures
/// (with an empty `[cabinet]` appended, too) re-save byte-identically.
#[test]
fn req6_absent_or_empty_section_is_silent_and_unwritten() {
    let d = AppConfig::default();
    assert!(!save(&d).contains("[cabinet]"));
    let l = AppConfig::from_toml_str("[cabinet]\n");
    assert_eq!(l.warnings, []);
    assert_eq!(l.config, d);
    assert_eq!(save(&l.config), save(&d));
    for name in ["default", "populated", "messy", "dualstage"] {
        let golden = fixture(&format!("kp211_golden_{name}.toml"));
        let l = AppConfig::from_toml_str(&golden);
        assert_eq!(save(&l.config), golden, "{name}");
        let with_empty = format!("{golden}\n[cabinet]\n");
        let l2 = AppConfig::from_toml_str(&with_empty);
        assert_eq!(
            l2.warnings, l.warnings,
            "{name}: an empty [cabinet] adds no warning"
        );
        assert_eq!(save(&l2.config), golden, "{name}");
    }
    // Every key at its default value: the section stays unwritten.
    let defaults = section(&[
        ("layout", "\"custom\""),
        ("playfield_rotation", "0"),
        ("backglass_rotation", "0"),
        ("score_rotation", "0"),
        ("playfield_mirror", "false"),
        ("backglass_mirror", "false"),
        ("score_mirror", "false"),
        ("panel_width_mm", "0.0"),
        ("panel_height_mm", "0.0"),
        ("eye_x_m", "0.26"),
        ("eye_y_m", "-0.25"),
        ("eye_z_m", "0.65"),
    ]);
    let l = AppConfig::from_toml_str(&defaults);
    assert_eq!(l.warnings, [], "{defaults}");
    assert_eq!(l.config, d);
    assert!(!save(&l.config).contains("[cabinet]"));
}

/// Requirement 6: each key round-trips (write, load, save, load), loads with
/// no warning, and its non-default value is written in `[cabinet]`; f32
/// values are written as the shortest round-trip decimal.
#[test]
fn req6_each_key_round_trips() {
    for (k, v) in KEYS {
        let text = section(&[(k, v)]);
        let l = AppConfig::from_toml_str(&text);
        assert_eq!(l.warnings, [], "{text}");
        assert_ne!(
            l.config,
            AppConfig::default(),
            "{k} = {v} changes the config"
        );
        let out = save(&l.config);
        let table = cabinet_table(&out).unwrap_or_else(|| panic!("{k}: no [cabinet] in {out}"));
        let line = format!("{k} = {v}\n");
        assert!(
            table.contains(&line),
            "{k}: want {line:?} in [cabinet]: {table}"
        );
        let back = AppConfig::from_toml_str(&out);
        assert_eq!(back.warnings, [], "{out}");
        assert_eq!(back.config, l.config, "{k}");
        assert_eq!(save(&back.config), out, "{k}: save is a fixed point");
    }
    // All keys together.
    let all = section(&KEYS[..12]);
    let l = AppConfig::from_toml_str(&all);
    assert_eq!(l.warnings, []);
    let out = save(&l.config);
    let table = cabinet_table(&out).expect("[cabinet]");
    for (k, v) in &KEYS[..12] {
        assert!(table.contains(&format!("{k} = {v}\n")), "{k}: {table}");
    }
    assert_eq!(AppConfig::from_toml_str(&out).config, l.config);
}

/// Requirement 6: f32 values are written as shortest round-trip decimals
/// (never as the f32's widened f64 digits such as `0.30000001192092896`).
#[test]
fn req6_floats_shortest_round_trip() {
    for (k, v) in [
        ("eye_x_m", "0.1"),
        ("eye_x_m", "-9.99"),
        ("eye_y_m", "1.7"),
        ("eye_z_m", "0.33"),
        ("eye_z_m", "10.0"),
        ("panel_width_mm", "1209.6"),
        ("panel_height_mm", "50.0"),
        ("panel_height_mm", "5000.0"),
        ("panel_width_mm", "680.4"),
    ] {
        let l = AppConfig::from_toml_str(&section(&[(k, v)]));
        assert_eq!(l.warnings, [], "{k} = {v}");
        let table = cabinet_table(&save(&l.config)).expect("[cabinet]");
        assert!(
            table.contains(&format!("{k} = {v}\n")),
            "{k} = {v}: {table}"
        );
    }
}

/// Requirement 6: every invalid value gives exactly one
/// `ConfigWarning::InvalidValue` for `cabinet.<key>`, falls back to that
/// key's default, and the other keys keep their values.
#[test]
fn req6_invalid_values_warn_once_and_fall_back_alone() {
    let cases: &[(&str, &str)] = &[
        ("playfield_rotation", "45"),
        ("playfield_rotation", "-90"),
        ("playfield_rotation", "\"90\""),
        ("playfield_rotation", "360"),
        ("backglass_rotation", "45"),
        ("backglass_rotation", "-90"),
        ("backglass_rotation", "\"180\""),
        ("score_rotation", "45"),
        ("score_rotation", "-90"),
        ("score_rotation", "\"270\""),
        ("panel_width_mm", "30.0"),
        ("panel_width_mm", "6000.0"),
        ("panel_width_mm", "nan"),
        ("panel_width_mm", "-500.0"),
        ("panel_width_mm", "inf"),
        ("panel_height_mm", "30.0"),
        ("panel_height_mm", "6000.0"),
        ("panel_height_mm", "nan"),
        ("panel_height_mm", "-500.0"),
        ("eye_z_m", "0.0"),
        ("eye_z_m", "-0.5"),
        ("eye_z_m", "nan"),
        ("eye_z_m", "0.01"),
        ("eye_z_m", "10.5"),
        ("eye_x_m", "11.0"),
        ("eye_x_m", "-11.0"),
        ("eye_x_m", "nan"),
        ("eye_y_m", "11.0"),
        ("eye_y_m", "-inf"),
        ("layout", "\"bogus\""),
        ("layout", "3"),
        ("playfield_mirror", "1"),
        ("score_mirror", "\"yes\""),
    ];
    for &(key, bad) in cases {
        // The other keys at valid non-default values.
        let others: Vec<(&str, &str)> = KEYS[..12]
            .iter()
            .copied()
            .filter(|(k, _)| *k != key)
            .collect();
        let mut lines = others.clone();
        lines.push((key, bad));
        let text = format!("wireframe = true\n{}", section(&lines));
        let l = AppConfig::from_toml_str(&text);
        let full = format!("cabinet.{key}");
        assert_eq!(
            invalid_for(&l.warnings, &full).len(),
            1,
            "{key} = {bad}: {:?}",
            l.warnings
        );
        assert_eq!(l.warnings.len(), 1, "{key} = {bad}: {:?}", l.warnings);
        // Falls back alone: the same as leaving the key out.
        let without = AppConfig::from_toml_str(&format!("wireframe = true\n{}", section(&others)));
        assert_eq!(without.warnings, []);
        assert_eq!(l.config, without.config, "{key} = {bad}");
        assert!(l.config.wireframe);
    }
}

/// Requirement 6: an unknown `[cabinet]` key is reported and preserved on
/// save (with or without known keys beside it).
#[test]
fn req6_unknown_key_preserved_and_reported() {
    for text in [
        "[cabinet]\ncolour = 1\n".to_owned(),
        section(&[("colour", "1"), ("score_mirror", "true")]),
    ] {
        let l = AppConfig::from_toml_str(&text);
        assert_eq!(
            l.warnings
                .iter()
                .filter(|w| matches!(w, ConfigWarning::UnknownKey(k) if k == "cabinet.colour"))
                .count(),
            1,
            "{:?}",
            l.warnings
        );
        assert_eq!(l.warnings.len(), 1, "{:?}", l.warnings);
        let out = save(&l.config);
        let table = cabinet_table(&out).unwrap_or_else(|| panic!("{out}"));
        assert!(table.contains("colour = 1\n"), "{out}");
        let back = AppConfig::from_toml_str(&out);
        assert_eq!(save(&back.config), out);
    }
}

/// Requirement 6: the monitors stay in the top-level keys: `display_mode`,
/// `playfield_display`, `backglass_display`, `score_display_monitor` keep
/// their meaning and are not moved into `[cabinet]`.
#[test]
fn req6_monitors_stay_top_level() {
    let text = "display_mode = \"multi\"\nplayfield_display = 0\nbackglass_display = 1\n\
                score_display_monitor = 2\n[cabinet]\nbackglass_rotation = 180\n";
    let l = AppConfig::from_toml_str(text);
    assert_eq!(l.warnings, []);
    assert_eq!(l.config.display_mode, DisplayMode::Multi);
    let out = save(&l.config);
    let table = cabinet_table(&out).expect("[cabinet]");
    for k in [
        "display_mode",
        "playfield_display",
        "backglass_display",
        "score_display_monitor",
    ] {
        assert!(!table.contains(k), "{k} in [cabinet]: {table}");
        let top = &out[..out.find("[cabinet]").unwrap()];
        assert!(top.contains(&format!("{k} = ")), "{k} top-level: {out}");
    }
}

/// A small seeded generator (SplitMix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Requirement 6 (R11): bounded random bytes after a `[cabinet]` header and
/// a valid `[cabinet]` table with random byte flips never panic, and what
/// loads re-saves to a fixed point.
#[test]
fn req6_random_bytes_never_panic() {
    let valid = section(&KEYS[..12]).into_bytes();
    for seed in 0..96u64 {
        let mut rng = Rng(0x0539_0000 + seed);
        let len = (rng.next() % 4_096) as usize;
        let mut bytes = b"[cabinet]\n".to_vec();
        bytes.extend(
            (0..len).map(|_| b" =[]\".\n-+eanifulsotr_0123456789\n"[(rng.next() % 32) as usize]),
        );
        let l = AppConfig::from_toml_bytes(&bytes);
        let out = save(&l.config);
        assert_eq!(save(&AppConfig::from_toml_str(&out).config), out);
        let raw: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = AppConfig::from_toml_bytes(&raw);
        let mut b = valid.clone();
        for _ in 0..6 {
            let at = (rng.next() as usize) % b.len();
            b[at] = rng.next() as u8;
        }
        let l = AppConfig::from_toml_bytes(&b);
        let out = save(&l.config);
        assert_eq!(save(&AppConfig::from_toml_str(&out).config), out);
    }
}

fn arb_value() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i64>().prop_map(|v| v.to_string()),
        any::<f64>().prop_map(|v| {
            if v.is_nan() {
                "nan".to_owned()
            } else if v.is_infinite() {
                if v > 0.0 {
                    "inf".to_owned()
                } else {
                    "-inf".to_owned()
                }
            } else {
                format!("{v:?}")
            }
        }),
        (-20.0f64..20.0).prop_map(|v| format!("{v:?}")),
        any::<bool>().prop_map(|v| v.to_string()),
        "[a-z0-9_ ]{0,12}".prop_map(|s| format!("\"{s}\"")),
        Just("[1, 2]".to_owned()),
        Just("{ a = 1 }".to_owned()),
        Just("1979-05-27T07:32:00Z".to_owned()),
    ]
}

const KNOWN: [&str; 12] = [
    "layout",
    "playfield_rotation",
    "backglass_rotation",
    "score_rotation",
    "playfield_mirror",
    "backglass_mirror",
    "score_mirror",
    "panel_width_mm",
    "panel_height_mm",
    "eye_x_m",
    "eye_y_m",
    "eye_z_m",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Requirement 6 (R11 property): random TOML tables under `[cabinet]`
    /// (known and unknown keys, any value type) never panic; each known key
    /// gives at most one warning; the result re-saves to a fixed point.
    #[test]
    fn req6_random_cabinet_tables(
        entries in prop::collection::vec(
            (prop_oneof![
                prop::sample::select(KNOWN.to_vec()).prop_map(str::to_owned),
                "[a-z][a-z0-9_]{0,10}",
            ], arb_value()),
            0..10,
        ),
    ) {
        let mut seen = std::collections::BTreeSet::new();
        let mut text = String::from("[cabinet]\n");
        for (k, v) in &entries {
            if seen.insert(k.clone()) {
                text.push_str(&format!("{k} = {v}\n"));
            }
        }
        let l = AppConfig::from_toml_str(&text);
        for k in KNOWN {
            let full = format!("cabinet.{k}");
            prop_assert!(invalid_for(&l.warnings, &full).len() <= 1, "{}: {:?}", full, l.warnings);
        }
        let out = save(&l.config);
        let back = AppConfig::from_toml_str(&out);
        prop_assert_eq!(save(&back.config), out.clone());
        prop_assert!(
            back.warnings.iter().all(|w| matches!(w, ConfigWarning::UnknownKey(_))),
            "{:?} after re-save of {}", back.warnings, out
        );
    }

    /// Requirement 6 (property): any integer rotation loads with a warning
    /// exactly when it is not 0, 90, 180 or 270.
    #[test]
    fn req6_any_rotation(v in -1_000i64..1_000) {
        let l = AppConfig::from_toml_str(&format!("[cabinet]\nscore_rotation = {v}\n"));
        let ok = [0, 90, 180, 270].contains(&v);
        prop_assert_eq!(l.warnings.is_empty(), ok, "{}: {:?}", v, l.warnings);
        prop_assert_eq!(l.config == AppConfig::default(), v == 0 || !ok);
    }

    /// Requirement 6 (property): a panel size loads with a warning exactly
    /// when it is neither 0 nor within 50..=5000 mm.
    #[test]
    fn req6_any_panel_size(v in -100.0f64..7000.0) {
        let v = (v * 10.0).round() / 10.0;
        let l = AppConfig::from_toml_str(&format!("[cabinet]\npanel_width_mm = {v:?}\n"));
        let ok = v == 0.0 || (50.0..=5000.0).contains(&v);
        prop_assert_eq!(l.warnings.is_empty(), ok, "{}: {:?}", v, l.warnings);
    }

    /// Requirement 6 (property): the eye height loads with a warning exactly
    /// when it is outside 0.05..=10 m.
    #[test]
    fn req6_any_eye_z(v in -1.0f64..12.0) {
        let v = (v * 100.0).round() / 100.0;
        let l = AppConfig::from_toml_str(&format!("[cabinet]\neye_z_m = {v:?}\n"));
        let ok = (0.05..=10.0).contains(&v);
        prop_assert_eq!(l.warnings.is_empty(), ok, "{}: {:?}", v, l.warnings);
    }
}

// ---------------------------------------------------------------------------
// Requirement 7: the camera default rule
// ---------------------------------------------------------------------------

/// Requirement 7: cabinet mode with the default camera gives Cabinet as the
/// effective preset (whether the loader already stores Cabinet for an absent
/// `camera_preset` in multi mode, as KP-175 does, or keeps Standard); an
/// explicit `standard` in cabinet mode also gives Cabinet; any other chosen
/// preset is kept; single-monitor mode keeps the chosen preset.
#[test]
fn req7_effective_camera_preset() {
    let effective =
        |c: &AppConfig| CabinetConfig::effective_camera_preset(c.display_mode, c.camera_preset);
    for text in [
        "display_mode = \"multi\"\n",
        "display_mode = \"multi\"\ncamera_preset = \"standard\"\n",
    ] {
        let l = AppConfig::from_toml_str(text);
        assert_eq!(l.warnings, [], "{text}");
        assert_eq!(l.config.display_mode, DisplayMode::Multi);
        assert_eq!(effective(&l.config), CameraPreset::Cabinet, "{text}");
    }
    let top = AppConfig::from_toml_str("display_mode = \"multi\"\ncamera_preset = \"top_down\"\n");
    assert_eq!(top.warnings, []);
    assert_eq!(effective(&top.config), CameraPreset::TopDown);
    let single = AppConfig::default();
    assert_eq!(single.display_mode, DisplayMode::Single);
    assert_eq!(effective(&single), CameraPreset::Standard);
    let single_top = AppConfig::from_toml_str("camera_preset = \"top_down\"\n");
    assert_eq!(effective(&single_top.config), CameraPreset::TopDown);
    for chosen in CameraPreset::ALL {
        assert_eq!(
            CabinetConfig::effective_camera_preset(DisplayMode::Single, chosen),
            chosen,
            "single {chosen:?}"
        );
        let want = if chosen == CameraPreset::Standard {
            CameraPreset::Cabinet
        } else {
            chosen
        };
        assert_eq!(
            CabinetConfig::effective_camera_preset(DisplayMode::Multi, chosen),
            want,
            "multi {chosen:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Requirement 8: the Cabinet menu tab
// ---------------------------------------------------------------------------

fn open_on(cfg: AppConfig, label: &str) -> MenuState {
    let mut m = MenuState::new(cfg);
    m.apply(MenuInput::Toggle);
    for _ in 0..16 {
        if m.panel().label() == label {
            return m;
        }
        m.apply(MenuInput::Right);
    }
    panic!("no tab {label} reachable with Right");
}

/// Game stays fourth, followed by Frame pacing and Graphics before Cabinet.
#[test]
fn req8_cabinet_tab_after_game() {
    let shown: Vec<&str> = visible_panels().map(|p| p.title()).collect();
    assert_eq!(
        shown,
        [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics",
            "Cabinet"
        ]
    );
    assert_eq!(Panel::COUNT, 7);
    assert_eq!(Panel::ALL[6], Panel::Cabinet);
    assert_eq!(shown.iter().filter(|t| **t == "Cabinet").count(), 1);
    assert!(Panel::ALL.contains(&Panel::Cabinet));
    assert_eq!(Panel::Cabinet.label(), "Cabinet");
    assert_eq!(panel_for(Panel::Cabinet).title(), "Cabinet");
    assert!(panel_for(Panel::Cabinet).visible());
    assert_eq!(Panel::Game.next(), Panel::Pacing);
    assert_eq!(Panel::Pacing.next(), Panel::Graphics);
    assert_eq!(Panel::Graphics.next(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.prev(), Panel::Graphics);
    assert_eq!(Panel::Cabinet.next(), Panel::Tables);
    assert_eq!(Panel::Tables.prev(), Panel::Cabinet);
    let m = open_on(AppConfig::default(), "Cabinet");
    assert_eq!(m.panel(), Panel::Cabinet);
    assert_eq!(m.focus(), 0, "the tab bar has the focus after a switch");
}

const CABINET_ROWS: [SettingRow; 17] = [
    SettingRow::CabinetSuggest,
    SettingRow::CabinetLayout,
    SettingRow::DisplayMode,
    SettingRow::PlayfieldDisplay,
    SettingRow::CabinetPlayfieldRotation,
    SettingRow::CabinetPlayfieldMirror,
    SettingRow::BackglassDisplay,
    SettingRow::CabinetBackglassRotation,
    SettingRow::CabinetBackglassMirror,
    SettingRow::ScoreDisplayMonitor,
    SettingRow::CabinetScoreRotation,
    SettingRow::CabinetScoreMirror,
    SettingRow::CabinetPanelWidth,
    SettingRow::CabinetPanelHeight,
    SettingRow::CabinetEyeX,
    SettingRow::CabinetEyeY,
    SettingRow::CabinetEyeZ,
];

// #542 B. Keep the display-only sequence for the per-setting edit oracle.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const FEEDBACK_ROWS: [SettingRow; 9] = [
    SettingRow::FeedbackEnabled,
    SettingRow::FeedbackOutput(1),
    SettingRow::FeedbackOutput(2),
    SettingRow::FeedbackOutput(3),
    SettingRow::FeedbackOutput(4),
    SettingRow::FeedbackOutput(5),
    SettingRow::FeedbackOutput(6),
    SettingRow::FeedbackOutput(7),
    SettingRow::FeedbackOutput(8),
];
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const FEEDBACK_ROWS: [SettingRow; 0] = [];

/// Gamepad walk: Down through the open panel, the distinct focused setting
/// rows in order.
fn walk(m: &mut MenuState, expected_rows: &[SettingRow]) -> Vec<SettingRow> {
    let mut rows = Vec::new();
    for step in 1..=m.row_count() + 3 {
        m.apply(MenuInput::Down);
        let expected = step.min(expected_rows.len());
        assert_eq!(m.focus(), expected);
        assert_eq!(m.focused_setting(), Some(expected_rows[expected - 1]));
        match m.focused_setting() {
            Some(r) if rows.last() != Some(&r) => rows.push(r),
            _ => {}
        }
    }
    rows
}

/// Requirement 8: the Cabinet panel's `nav_rows` are non-empty, stable
/// across calls, distinct, and every row is reached in that order by
/// repeated `MenuInput::Down` (default and cabinet-mode configs).
#[test]
fn req8_cabinet_rows_reachable_by_gamepad_in_order() {
    let multi = AppConfig::from_toml_str(
        "display_mode = \"multi\"\nplayfield_display = 0\nbackglass_display = 1\n\
         score_display_monitor = 2\n[cabinet]\nplayfield_rotation = 90\nscore_mirror = true\n",
    );
    assert_eq!(multi.warnings, []);
    let expected_rows = [CABINET_ROWS.as_slice(), FEEDBACK_ROWS.as_slice()].concat();
    let (panel_count, menu_count) = if cfg!(any(target_os = "linux", target_os = "macos")) {
        (26, 27)
    } else {
        (17, 18)
    };
    for cfg in [AppConfig::default(), multi.config] {
        let state = MenuState::new(cfg.clone());
        let p = panel_for(Panel::Cabinet);
        let rows = p.nav_rows(&state).to_vec();
        assert!(!rows.is_empty(), "the Cabinet panel has rows");
        assert_eq!(rows, expected_rows);
        assert_eq!(rows[..17], CABINET_ROWS);
        assert_eq!(p.row_count(&state), panel_count);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            assert_eq!(rows[17].label(), "USB feedback");
            for channel in 1..=8 {
                assert_eq!(rows[17 + channel].label(), format!("Output {channel}"));
            }
        }
        assert_eq!(rows[0].label(), "Suggest layout");
        assert_eq!(rows[1].label(), "Layout preset");
        assert_eq!(p.nav_rows(&state).to_vec(), rows, "stable across calls");
        let mut sorted = rows.clone();
        sorted.sort_by_key(|r| format!("{r:?}"));
        sorted.dedup();
        assert_eq!(sorted.len(), rows.len(), "distinct rows: {rows:?}");
        let mut m = open_on(cfg, "Cabinet");
        assert_eq!(m.row_count(), menu_count);
        assert_eq!(walk(&mut m, &expected_rows), rows);
        assert_eq!(m.focus(), rows.len(), "focus stops at the last row");
        for focus in (0usize..panel_count).rev() {
            m.apply(MenuInput::Up);
            assert_eq!(m.focus(), focus);
            assert_eq!(
                m.focused_setting(),
                focus.checked_sub(1).map(|i| expected_rows[i])
            );
        }
        m.apply(MenuInput::Up);
        assert_eq!(m.focus(), 0);
        for r in &rows {
            assert!(!r.label().is_empty(), "{r:?}");
        }
    }
}

fn report(index: usize, bounds: Rect, physical_mm: [f32; 2]) -> DisplayReport {
    DisplayReport {
        info: DisplayInfo {
            index,
            bounds,
            refresh_hz: 60.0,
            content_scale: 1.0,
        },
        physical_mm: Some(physical_mm),
    }
}

fn monitors(bg_x: i32, bg_y: i32) -> Vec<DisplayReport> {
    vec![
        report(
            3,
            Rect {
                x: bg_x,
                y: bg_y,
                w: 1920,
                h: 1080,
            },
            [500.0, 280.0],
        ),
        report(
            1,
            Rect {
                x: 0,
                y: 2160,
                w: 1280,
                h: 320,
            },
            [300.0, 75.0],
        ),
        report(
            5,
            Rect {
                x: 0,
                y: 0,
                w: 3840,
                h: 2160,
            },
            [951.9, 535.4],
        ),
    ]
}

/// Width and height stay fixed as the backglass moves from left to above.
/// The preset follows the playfield orientation. The windows follow the
/// desktop offsets of the actual assigned displays, including negative ones.
#[test]
fn req8_connected_displays_suggestion_and_placement() {
    use SurfaceRole::{Backglass, Playfield, Score};
    let mut menu = open_on(AppConfig::default(), "Cabinet");
    assert!(menu.suggested_layout().is_none());
    for (x, y) in [(-1920, 0), (0, -1080)] {
        let reports = monitors(x, y);
        let infos: Vec<_> = reports.iter().map(|r| r.info).collect();
        menu.set_display_reports(reports);
        assert_eq!(menu.display_reports().len(), 3);
        assert_eq!(
            *menu.config(),
            AppConfig::default(),
            "suggestion is optional"
        );
        let proposal = menu.suggested_layout().expect("connected displays");
        assert_eq!(proposal.preset.id, "cabinet3_landscape");
        let mut config = menu.config().clone();
        CabinetConfig::apply_suggestion(&mut config, &proposal);
        assert_eq!(config.display_mode, DisplayMode::Multi);
        assert_eq!(config.cabinet.layout, "cabinet3_landscape");
        assert_eq!(config.playfield_display, 5);
        assert_eq!(config.backglass_display, Some(3));
        assert_eq!(config.score_display_monitor, Some(1));
        let assignments = CabinetConfig::assignments(&config);
        let plan = CabinetConfig::plan(&config, &infos).unwrap();
        assert_eq!(assignments.len(), 3);
        assert_eq!(plan.windows.len(), 3);
        for (role, display, rotation, bounds) in [
            (
                Playfield,
                5,
                Rotation::Deg90,
                Rect {
                    x: 0,
                    y: 0,
                    w: 3840,
                    h: 2160,
                },
            ),
            (
                Backglass,
                3,
                Rotation::Deg0,
                Rect {
                    x,
                    y,
                    w: 1920,
                    h: 1080,
                },
            ),
            (
                Score,
                1,
                Rotation::Deg0,
                Rect {
                    x: 0,
                    y: 2160,
                    w: 1280,
                    h: 320,
                },
            ),
        ] {
            assert_eq!(proposal.display_of(role), Some(display));
            let transform = RoleTransform {
                rotation,
                mirror: false,
            };
            assert!(assignments.contains(&RoleAssignment {
                role,
                display,
                transform
            }));
            let window = plan
                .windows
                .iter()
                .find(|w| w.primary_role() == Some(role))
                .unwrap();
            assert_eq!(window.display, display);
            assert_eq!(window.bounds, bounds);
            assert_eq!(window.transform, transform);
            assert_eq!(window.viewports.len(), 1);
        }
    }
}

/// The physical size belongs to the selected display. Entered calibration
/// takes priority only when both sides are present and valid.
#[test]
fn req8_panel_calibration_precedence() {
    let loaded = AppConfig::from_toml_str(
        "display_mode = \"multi\"\nplayfield_display = 3\n[cabinet]\npanel_width_mm = 720.0\n",
    );
    assert_eq!(loaded.warnings, []);
    let mut menu = open_on(loaded.config, "Cabinet");
    let cabinet = menu.config().cabinet.clone();
    assert_eq!(cabinet.panel_mm(None), None);
    assert_eq!(cabinet.panel_mm(Some([f32::NAN, 450.0])), None);
    menu.set_display_reports(monitors(0, -1080));
    let reported = menu.reported_playfield_mm();
    assert_eq!(reported, Some([500.0, 280.0]));
    assert_eq!(cabinet.panel_mm(reported), Some([500.0, 280.0]));
    let entered =
        AppConfig::from_toml_str("[cabinet]\npanel_width_mm = 720.0\npanel_height_mm = 405.0\n");
    assert_eq!(entered.warnings, []);
    for size in [None, reported] {
        assert_eq!(entered.config.cabinet.panel_mm(size), Some([720.0, 405.0]));
    }
    menu.set_display_reports(Vec::new());
    assert_eq!(menu.reported_playfield_mm(), None);
    assert_eq!(menu.config().cabinet, cabinet);
}

fn no_sim_input(_: InputEvent) {
    panic!("an open menu leaked an event to simulation");
}

fn cabinet_press(controller: &mut MenuController, button: CabinetInput, time: &mut u64) {
    *time += 1;
    controller.route(InputEvent::button(*time, button, true), &mut no_sim_input);
    let panel = controller.menu().panel();
    let focus = controller.menu().focus();
    let config = controller.config().clone();
    let saves = controller.saves();
    *time += 1;
    controller.route(InputEvent::button(*time, button, false), &mut no_sim_input);
    assert!(controller.menu().is_open());
    assert_eq!(controller.menu().panel(), panel);
    assert_eq!(controller.menu().focus(), focus);
    assert_eq!(controller.config(), &config);
    assert_eq!(controller.saves(), saves);
}

fn check_saved(controller: &mut MenuController, path: &Path, before: u64) {
    assert!(controller.saves() > before);
    assert_eq!(controller.last_save_error(), None);
    let saved = AppConfig::load(path);
    assert_eq!(saved.warnings, []);
    assert_eq!(&saved.config, controller.config());
    assert_eq!(controller.take_config_change(), Some(saved.config));
    assert_eq!(controller.take_config_change(), None);
}

/// Six Right presses on the tab bar, then Down twice. The first control
/// accepts the connected layout. The second edits only the named preset.
#[test]
fn req8_cabinet_events_reach_and_persist_the_two_layout_controls() {
    use CabinetInput::{RightFlipper, RightUpper, Start};
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("kp242_route.toml");
    let initial = AppConfig::from_toml_str(
        "camera_preset = \"top_down\"\nwireframe = true\n[cabinet]\nplayfield_rotation = 180\n\
         playfield_mirror = true\nbackglass_rotation = 270\nbackglass_mirror = true\n\
         score_rotation = 90\nscore_mirror = true\n",
    );
    assert_eq!(initial.warnings, []);
    let mut original = initial.config;
    original
        .camera_overrides
        .insert("example".to_owned(), CameraPreset::TopDown);
    original.save(&path).unwrap();
    let (mut controller, warnings) = MenuController::load(&path);
    assert_eq!(warnings, []);
    controller.set_display_reports(monitors(-1920, 0));
    let mut time = 1;
    controller.toggle(time, &mut no_sim_input);
    assert_eq!(controller.menu().panel(), Panel::Tables);
    assert_eq!(controller.menu().focus(), 0);
    for expected in [
        Panel::Display,
        Panel::Input,
        Panel::Game,
        Panel::Pacing,
        Panel::Graphics,
        Panel::Cabinet,
    ] {
        cabinet_press(&mut controller, RightUpper, &mut time);
        assert_eq!(controller.menu().panel(), expected);
        assert_eq!(controller.menu().focus(), 0);
    }
    cabinet_press(&mut controller, RightFlipper, &mut time);
    assert_eq!(controller.menu().focus(), 1);
    assert_eq!(
        controller.menu().focused_setting(),
        Some(SettingRow::CabinetSuggest)
    );
    assert_eq!(controller.config(), &original);
    assert_eq!(controller.saves(), 0);
    cabinet_press(&mut controller, Start, &mut time);
    let mut expected = original;
    expected.display_mode = DisplayMode::Multi;
    expected.playfield_display = 5;
    expected.backglass_display = Some(3);
    expected.score_display_monitor = Some(1);
    expected.cabinet = CabinetConfig::default();
    expected.cabinet.layout = "cabinet3_landscape".to_owned();
    expected.cabinet.playfield_rotation = 90;
    assert_eq!(controller.config(), &expected);
    assert_eq!(
        controller.menu().reported_playfield_mm(),
        Some([951.9, 535.4])
    );
    check_saved(&mut controller, &path, 0);

    cabinet_press(&mut controller, RightFlipper, &mut time);
    assert_eq!(controller.menu().focus(), 2);
    assert_eq!(
        controller.menu().focused_setting(),
        Some(SettingRow::CabinetLayout)
    );
    let saves = controller.saves();
    cabinet_press(&mut controller, RightUpper, &mut time);
    expected.cabinet.layout = "cabinet3_portrait".to_owned();
    expected.cabinet.playfield_rotation = 0;
    assert_eq!(controller.config(), &expected);
    check_saved(&mut controller, &path, saves);

    // Moving the backglass or losing the displays must not reapply the
    // landscape suggestion over the player's explicit portrait choice.
    let saves = controller.saves();
    for reports in [monitors(0, -1080), Vec::new()] {
        controller.set_display_reports(reports);
        assert_eq!(controller.config(), &expected);
        assert_eq!(controller.saves(), saves);
    }
    let (reopened, warnings) = MenuController::load(&path);
    assert_eq!(warnings, []);
    assert_eq!(reopened.config(), &expected);
    std::fs::remove_file(path).unwrap();
}

/// Start with distinct monitor choices and a custom layout. The offsets in
/// this script are row ordinals, independent of the registry and nav_rows.
#[test]
fn req8_gamepad_edits_and_saves_each_individual_setting() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("kp242_custom.toml");
    let initial = AppConfig::from_toml_str(
        "camera_preset = \"top_down\"\nplayfield_display = 0\nbackglass_display = 2\n\
         score_display_monitor = 4\n[cabinet]\npanel_width_mm = 800.0\npanel_height_mm = 450.0\n",
    );
    assert_eq!(initial.warnings, []);
    initial.config.save(&path).unwrap();
    let (mut controller, warnings) = MenuController::load(&path);
    assert_eq!(warnings, []);
    let displays = (0..6)
        .map(|index| {
            report(
                index,
                Rect {
                    x: 1920 * index as i32,
                    y: 0,
                    w: 1920,
                    h: 1080,
                },
                [500.0, 280.0],
            )
        })
        .collect();
    controller.set_display_reports(displays);
    controller.toggle(1, &mut no_sim_input);
    controller.apply(MenuInput::Left, 2, &mut no_sim_input);
    assert_eq!(controller.menu().panel(), Panel::Cabinet);
    controller.apply(MenuInput::Down, 3, &mut no_sim_input);
    controller.apply(MenuInput::Down, 4, &mut no_sim_input);
    let mut expected = initial.config;
    for (index, &row) in CABINET_ROWS.iter().enumerate().skip(2) {
        let time = 5 + 2 * index as u64;
        controller.apply(MenuInput::Down, time, &mut no_sim_input);
        assert_eq!(controller.menu().focus(), index + 1);
        assert_eq!(controller.menu().focused_setting(), Some(row));
        let saves = controller.saves();
        let input = match row {
            SettingRow::CabinetPlayfieldMirror
            | SettingRow::CabinetBackglassMirror
            | SettingRow::CabinetScoreMirror => MenuInput::Select,
            _ => MenuInput::Right,
        };
        controller.apply(input, time + 1, &mut no_sim_input);
        // The contract fixes the angle steps. For continuous settings check
        // direction, bounds and isolation without imposing a step size.
        let actual = &controller.config().cabinet;
        let want = &mut expected.cabinet;
        match row {
            SettingRow::DisplayMode => expected.display_mode = DisplayMode::Multi,
            SettingRow::PlayfieldDisplay => expected.playfield_display = 1,
            SettingRow::CabinetPlayfieldRotation => want.playfield_rotation = 90,
            SettingRow::CabinetPlayfieldMirror => want.playfield_mirror = true,
            SettingRow::BackglassDisplay => expected.backglass_display = Some(3),
            SettingRow::CabinetBackglassRotation => want.backglass_rotation = 90,
            SettingRow::CabinetBackglassMirror => want.backglass_mirror = true,
            SettingRow::ScoreDisplayMonitor => expected.score_display_monitor = Some(5),
            SettingRow::CabinetScoreRotation => want.score_rotation = 90,
            SettingRow::CabinetScoreMirror => want.score_mirror = true,
            SettingRow::CabinetPanelWidth => {
                assert!(actual.panel_width_mm > 800.0 && actual.panel_width_mm <= 5000.0);
                want.panel_width_mm = actual.panel_width_mm;
            }
            SettingRow::CabinetPanelHeight => {
                assert!(actual.panel_height_mm > 450.0 && actual.panel_height_mm <= 5000.0);
                want.panel_height_mm = actual.panel_height_mm;
            }
            SettingRow::CabinetEyeX => {
                assert!(actual.eye_x_m > 0.26 && actual.eye_x_m <= 10.0);
                want.eye_x_m = actual.eye_x_m;
            }
            SettingRow::CabinetEyeY => {
                assert!(actual.eye_y_m > -0.25 && actual.eye_y_m <= 10.0);
                want.eye_y_m = actual.eye_y_m;
            }
            SettingRow::CabinetEyeZ => {
                assert!(actual.eye_z_m > 0.65 && actual.eye_z_m <= 10.0);
                want.eye_z_m = actual.eye_z_m;
            }
            _ => panic!("unexpected individual setting {row:?}"),
        }
        assert_eq!(controller.config(), &expected, "{row:?}");
        check_saved(&mut controller, &path, saves);
    }
    assert_eq!(expected.cabinet.layout, "custom");
    let (reopened, warnings) = MenuController::load(&path);
    assert_eq!(warnings, []);
    assert_eq!(reopened.config(), &expected);
    std::fs::remove_file(path).unwrap();
}
