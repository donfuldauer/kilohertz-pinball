//! KP-211 (#508): the menu and `config.toml` model were split into one module
//! per panel and per section. These tests pin down that nothing a player
//! sees or saves changed (golden bytes and the gamepad row order were recorded
//! from the commit before the split), that the empty M3 panels and sections
//! stay invisible and unwritten, and that the generic per-table override
//! helper keeps the camera override's limits and warning texts.
//!
//! GPU-free, no sleeping, no wall-clock assertions (R6).

use pin_app::ui::config::overrides::{self, OverrideSpec};
use pin_app::ui::panels::{ALL_PANELS, Panel as PanelTrait, panel_for, visible_panels};
use pin_app::ui::{
    AppConfig, CameraPreset, ConfigWarning, MAX_CAMERA_OVERRIDES, MAX_TABLE_ID_BYTES, MenuInput,
    MenuState, Panel, SettingRow, is_override_table_id,
};
use proptest::prelude::*;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("kp211_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Saves `c` through `AppConfig::save` into a fresh directory and returns the
/// bytes written.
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

// ---- T1 (acceptance 1): byte-identical round trip -------------------------

/// Acceptance 1: the default config, a fully populated one (every section
/// non-default, camera overrides, unknown top-level and nested keys, a
/// datetime) and two non-canonical files save to exactly the bytes (and give
/// exactly the warnings) the pre-split build produced; the golden files were
/// generated from the base commit.
#[test]
fn acc1_saved_bytes_and_warnings_match_the_pre_split_goldens() {
    let default = saved_text(&AppConfig::default(), "golden_default");
    assert_eq!(default, fixture("kp211_golden_default.toml"));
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

/// Acceptance 1: every golden file is canonical output, so loading it and
/// saving again gives the same bytes without a warning, and a second round
/// is a fixed point.
#[test]
fn acc1_canonical_files_resave_byte_identically() {
    for name in ["default", "populated", "messy", "dualstage"] {
        let text = fixture(&format!("kp211_golden_{name}.toml"));
        let l = AppConfig::from_toml_str(&text);
        let expected_unknown = matches!(name, "populated" | "messy" | "dualstage");
        // Preserved unknown keys are still reported on every load.
        assert!(
            l.warnings
                .iter()
                .all(|w| matches!(w, ConfigWarning::UnknownKey(_))),
            "{name}: {:?}",
            l.warnings
        );
        assert_eq!(l.warnings.is_empty(), !expected_unknown, "{name}");
        let once = saved_text(&l.config, &format!("canon_{name}"));
        assert_eq!(once, text, "{name}: re-save is byte-identical");
        let twice = saved_text(
            &AppConfig::from_toml_str(&once).config,
            &format!("canon2_{name}"),
        );
        assert_eq!(twice, once, "{name}: fixed point");
    }
}

/// Acceptance 1: the populated fixture really has every section set away
/// from its defaults (so the golden covers each section file).
#[test]
fn acc1_populated_fixture_covers_every_section() {
    let c = AppConfig::from_toml_str(&fixture("kp211_input_populated.toml")).config;
    let d = AppConfig::default();
    assert_ne!(c.display_mode, d.display_mode);
    assert_ne!(c.backglass_pip, d.backglass_pip);
    assert_ne!(c.score_display, d.score_display);
    assert_ne!(c.camera_preset, d.camera_preset);
    assert_eq!(c.camera_overrides.len(), 3);
    assert_ne!(c.calibration, d.calibration);
    assert_ne!(c.audio, d.audio);
    assert_ne!(c.telemetry, d.telemetry);
    assert_ne!(c.dof, d.dof);
    assert_ne!(c.staging_mode, d.staging_mode);
    assert!(c.extra.contains_key("future_top"));
    assert!(c.extra.contains_key("future_section"));
}

// ---- T2 (acceptance 1): empty M3 sections ---------------------------------

const EMPTY_SECTIONS: [&str; 5] = ["game", "physics", "graphics", "controls", "cabinet"];

/// Deliverable 3: empty `[game]`, `[physics]`, `[graphics]`, `[controls]` and
/// `[cabinet]` tables load without a warning and are not written back.
#[test]
fn acc1_empty_m3_sections_load_clean_and_are_never_written() {
    let text: String = EMPTY_SECTIONS.iter().map(|s| format!("[{s}]\n")).collect();
    let l = AppConfig::from_toml_str(&text);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config, AppConfig::default());
    let out = saved_text(&l.config, "empty_sections");
    assert_eq!(out, fixture("kp211_golden_default.toml"));
    for s in EMPTY_SECTIONS {
        assert!(!out.contains(&format!("[{s}]")), "{s} written: {out}");
    }
    assert!(!saved_text(&AppConfig::default(), "default_sections").contains("[game]"));
    assert!(l.config.game.is_empty() && l.config.cabinet.is_empty());
}

/// Deliverable 3: an unknown key inside an M3 section is reported as
/// `<section>.<key>`, kept in the section's own extra table and written back
/// byte-identically, whatever its value type (nested table, datetime, array).
#[test]
fn acc1_unknown_keys_in_m3_sections_warn_and_round_trip() {
    for s in EMPTY_SECTIONS {
        let text = format!(
            "[{s}]\nfuture_knob = 3\nwhen = 1979-05-27T07:32:00Z\nlist = [1, 2]\n\n[{s}.nested]\nx = \"y\"\n"
        );
        let l = AppConfig::from_toml_str(&text);
        let unknown: Vec<_> = l
            .warnings
            .iter()
            .filter_map(|w| match w {
                ConfigWarning::UnknownKey(k) => Some(k.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            unknown,
            [
                format!("{s}.future_knob"),
                format!("{s}.list"),
                format!("{s}.nested"),
                format!("{s}.when")
            ]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
            "{s}"
        );
        assert_eq!(l.warnings.len(), 4, "{s}: {:?}", l.warnings);
        assert!(!l.config.extra.contains_key(s), "{s}: own extra table");
        let out = saved_text(&l.config, &format!("m3_{s}"));
        assert!(out.contains(&format!("[{s}]\n")), "{out}");
        assert!(out.contains("future_knob = 3"), "{out}");
        assert!(out.contains("when = 1979-05-27T07:32:00Z"), "{out}");
        // Written back, reloaded and written again: identical.
        assert_eq!(
            saved_text(&AppConfig::from_toml_str(&out).config, "m3_2"),
            out
        );
    }
}

/// Deliverable 3: a single-key `[game]` file gives exactly one warning naming
/// `game.<key>`.
#[test]
fn acc1_game_unknown_key_gives_one_named_warning() {
    let l = AppConfig::from_toml_str("[game]\nballs = 5\n");
    assert_eq!(
        l.warnings,
        vec![ConfigWarning::UnknownKey("game.balls".to_owned())]
    );
    assert!(saved_text(&l.config, "game_balls").contains("[game]\nballs = 5\n"));
}

/// A known M3 section name holding a non-table is dropped with one warning,
/// like every other known table.
#[test]
fn acc1_m3_section_that_is_not_a_table_is_dropped_with_a_warning() {
    let l = AppConfig::from_toml_str("game = 5\n");
    assert_eq!(l.warnings.len(), 1, "{:?}", l.warnings);
    assert!(matches!(&l.warnings[0], ConfigWarning::InvalidValue { key, .. } if key == "game"));
    assert_eq!(l.config, AppConfig::default());
}

// ---- T3 (acceptance 1): [audio] ------------------------------------------

/// `[audio] decoded_budget_mib` still accepts 64..=8192 and resets anything
/// else (or a wrong type) to 512 with one warning for `audio.decoded_budget_mib`.
#[test]
fn acc1_audio_budget_range_check_unchanged() {
    for ok in ["64", "512", "8192"] {
        let l = AppConfig::from_toml_str(&format!("[audio]\ndecoded_budget_mib = {ok}\n"));
        assert!(l.warnings.is_empty(), "{ok}: {:?}", l.warnings);
        assert_eq!(l.config.audio.decoded_budget_mib.to_string(), ok);
    }
    for bad in ["63", "8193", "0", "-1", "\"big\"", "1.5", "99999999999"] {
        let l = AppConfig::from_toml_str(&format!("[audio]\ndecoded_budget_mib = {bad}\n"));
        assert_eq!(l.config.audio.decoded_budget_mib, 512, "{bad}");
        assert_eq!(l.warnings.len(), 1, "{bad}: {:?}", l.warnings);
        assert!(
            matches!(&l.warnings[0], ConfigWarning::InvalidValue { key, .. } if key == "audio.decoded_budget_mib"),
            "{bad}"
        );
    }
}

// ---- T4 (acceptance 2): panels -------------------------------------------

/// Acceptance 2: Tables, Display, Input, Game, Frame pacing, Graphics and
/// Cabinet are the seven tabs, in the same order as the visible registry.
#[test]
fn acc2_shown_panels_are_tables_display_input() {
    assert_eq!(
        Panel::ALL,
        [
            Panel::Tables,
            Panel::Display,
            Panel::Input,
            Panel::Game,
            Panel::Pacing,
            Panel::Graphics,
            Panel::Cabinet
        ]
    );
    let labels: Vec<_> = Panel::ALL.iter().map(|p| p.label()).collect();
    assert_eq!(
        labels,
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
    let shown: Vec<_> = visible_panels().map(|p| p.title()).collect();
    assert_eq!(shown, labels);
    for p in Panel::ALL {
        assert_eq!(panel_for(p).title(), p.label());
        assert!(panel_for(p).visible());
    }
    assert_eq!(Panel::Input.next(), Panel::Game);
    // KP-238: the Frame pacing tab follows Game; KP-237 (#534) Graphics
    // follows it, then KP-242 Cabinet wraps to Tables.
    assert_eq!(Panel::Game.next(), Panel::Pacing);
    assert_eq!(Panel::Pacing.next(), Panel::Graphics);
    assert_eq!(Panel::Graphics.next(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.next(), Panel::Tables);
    assert_eq!(Panel::Tables.prev(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.prev(), Panel::Graphics);
    assert_eq!(Panel::Graphics.prev(), Panel::Pacing);
    assert_eq!(Panel::Pacing.prev(), Panel::Game);
}

/// Deliverable 3: Physics, Audio and Controls stay registered, hidden,
/// empty and absent from the tab bar.
#[test]
fn acc2_m3_panels_are_registered_but_hidden_and_empty() {
    // KP-238 added the shown Frame pacing panel.
    assert_eq!(ALL_PANELS.len(), 10);
    assert_eq!(
        ALL_PANELS.map(|p| p.title()),
        [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Physics",
            "Graphics",
            "Audio",
            "Controls",
            "Cabinet"
        ]
    );
    let hidden: Vec<&dyn PanelTrait> = ALL_PANELS
        .iter()
        .copied()
        .filter(|p| !p.visible())
        .collect();
    let titles: Vec<_> = hidden.iter().map(|p| p.title()).collect();
    assert_eq!(titles, ["Physics", "Audio", "Controls"]);
    let state = MenuState::new(AppConfig::default());
    for p in hidden {
        assert!(p.nav_rows(&state).is_empty(), "{}", p.title());
        assert_eq!(p.row_count(&state), 0);
    }
    for p in Panel::ALL {
        assert!(!["Physics", "Audio", "Controls"].contains(&p.label()));
    }
}

// ---- T5 (acceptance 3): gamepad navigation order --------------------------

/// Focused rows while pressing Down through a panel, recorded from the commit
/// before the split.
const DISPLAY_ORDER: [SettingRow; 15] = [
    SettingRow::DisplayMode,
    SettingRow::PlayfieldDisplay,
    SettingRow::BackglassDisplay,
    SettingRow::ScoreDisplayMonitor,
    SettingRow::ShowPip,
    SettingRow::BackglassPipCorner,
    SettingRow::BackglassPipWidth,
    SettingRow::ScorePipCorner,
    SettingRow::ScorePipWidth,
    SettingRow::CameraPreset,
    SettingRow::RenderQuality,
    SettingRow::ScoreDisplay,
    SettingRow::UiScale,
    SettingRow::DecodedAudioBudget,
    SettingRow::TableCameraPreset,
];
const INPUT_ORDER: [SettingRow; 14] = [
    SettingRow::InputProfile,
    SettingRow::StagingMode,
    SettingRow::DualStageLower,
    SettingRow::DualStageUpper,
    SettingRow::PlungerDeadzone,
    SettingRow::PlungerRestTracking,
    SettingRow::PlungerReleaseMinSpeed,
    SettingRow::PlungerReleaseWindow,
    SettingRow::NudgeHighPass,
    SettingRow::NudgeGain,
    SettingRow::NudgeCurve,
    SettingRow::NudgeDeadzone,
    SettingRow::NudgeMax,
    SettingRow::Wireframe,
];
const CUSTOM_CAMERA_ROWS: [SettingRow; 5] = [
    SettingRow::CameraDistance,
    SettingRow::CameraHeight,
    SettingRow::CameraPitch,
    SettingRow::CameraFov,
    SettingRow::CameraLateral,
];

/// Opens a menu on the tab bar of `panel` by gamepad inputs only (Right at
/// row 0 switches panels), then presses Down until the focus stops, returning
/// the focused row after each press.
fn walk(cfg: AppConfig, panel: Panel) -> (Vec<SettingRow>, Vec<usize>) {
    let mut m = MenuState::new(cfg);
    m.apply(MenuInput::Toggle);
    assert_eq!(m.panel(), Panel::Tables);
    assert_eq!(m.focus(), 0);
    while m.panel() != panel {
        m.apply(MenuInput::Right);
    }
    assert_eq!(m.focus(), 0, "the tab bar has the focus after a switch");
    let (mut rows, mut focus) = (Vec::new(), Vec::new());
    for _ in 0..m.row_count() + 3 {
        m.apply(MenuInput::Down);
        focus.push(m.focus());
        match m.focused_setting() {
            Some(r) if rows.last() != Some(&r) => rows.push(r),
            _ => {}
        }
    }
    (rows, focus)
}

/// Acceptance 3: pressing Down through the Display and Input panels reaches
/// every control in the order recorded before the split; the focus index
/// grows by one per press and stops at the last row.
#[test]
fn acc3_gamepad_walk_matches_the_pre_split_order() {
    let (rows, focus) = walk(AppConfig::default(), Panel::Display);
    assert_eq!(rows, DISPLAY_ORDER);
    assert_eq!(&focus[..15], &(1..=15).collect::<Vec<_>>()[..]);
    assert!(focus[15..].iter().all(|&f| f == 15));

    let (rows, focus) = walk(AppConfig::default(), Panel::Input);
    assert_eq!(rows, INPUT_ORDER);
    assert_eq!(&focus[..14], &(1..=14).collect::<Vec<_>>()[..]);
    assert!(focus[14..].iter().all(|&f| f == 14));
}

/// Acceptance 3: with the custom camera the Display walk continues through
/// the five camera tuning rows, after the table override row, as before.
#[test]
fn acc3_custom_camera_rows_follow_the_preset_rows() {
    let cfg = AppConfig {
        camera_preset: CameraPreset::Custom,
        ..AppConfig::default()
    };
    let (rows, _) = walk(cfg, Panel::Display);
    let mut expected = DISPLAY_ORDER.to_vec();
    expected.extend(CUSTOM_CAMERA_ROWS);
    assert_eq!(rows, expected);
}

/// Acceptance 3: every `SettingRow` of the existing panels is reachable by
/// the gamepad, and the Tables panel exposes no setting row.
#[test]
fn acc3_every_setting_row_is_reachable() {
    let mut reached = Vec::new();
    for cam in [CameraPreset::Standard, CameraPreset::Custom] {
        for p in [Panel::Display, Panel::Input] {
            let cfg = AppConfig {
                camera_preset: cam,
                ..AppConfig::default()
            };
            reached.extend(walk(cfg, p).0);
        }
    }
    let all: Vec<SettingRow> = SettingRow::DISPLAY
        .iter()
        .chain(SettingRow::INPUT.iter())
        .chain(CUSTOM_CAMERA_ROWS.iter())
        .copied()
        .collect();
    for r in &all {
        assert!(reached.contains(r), "{r:?} unreachable");
    }
    let (rows, focus) = walk(AppConfig::default(), Panel::Tables);
    assert!(rows.is_empty());
    assert!(
        focus.iter().all(|&f| f == 0),
        "no tables: focus stays on the tab bar"
    );
}

/// Row 0 of every panel is the tab bar: Left/Right there switches panels and
/// Back there closes the menu; Back on a row returns to the tab bar.
#[test]
fn acc3_tab_bar_semantics_unchanged() {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    m.apply(MenuInput::Right);
    assert_eq!(m.panel(), Panel::Display);
    m.apply(MenuInput::Down);
    assert_eq!(m.focus(), 1);
    m.apply(MenuInput::Back);
    assert_eq!(
        (m.panel(), m.focus(), m.is_open()),
        (Panel::Display, 0, true)
    );
    m.apply(MenuInput::Left);
    assert_eq!(m.panel(), Panel::Tables);
    m.apply(MenuInput::Back);
    assert!(!m.is_open());
}

// ---- T6 (deliverable 4): per-table override helper ------------------------

const SPEC: OverrideSpec = OverrideSpec {
    section: "test_overrides",
    value_name: "a camera preset id",
    plural: "test overrides",
    cap: 3,
};

/// Deliverable 4: `get_or` falls back to the global value without an entry;
/// `set` replaces, `clear` removes.
#[test]
fn overrides_get_falls_back_to_global() {
    let mut map = std::collections::BTreeMap::new();
    assert_eq!(overrides::get_or(&map, "t", 7), 7);
    assert!(overrides::set(&mut map, "t", 9, 3));
    assert_eq!(overrides::get_or(&map, "t", 7), 9);
    assert_eq!(overrides::get_or(&map, "other", 7), 7);
    assert!(overrides::set(&mut map, "t", 10, 3), "replace");
    assert!(overrides::clear(&mut map, "t"));
    assert!(!overrides::clear(&mut map, "t"));
    assert_eq!(overrides::get_or(&map, "t", 7), 7);
}

/// Deliverable 4: the default cap is 256 entries; a 257th is refused, an
/// existing entry can still be replaced, and clearing makes room.
#[test]
fn overrides_cap_is_256_and_refuses_the_257th() {
    assert_eq!(overrides::DEFAULT_MAX_TABLE_OVERRIDES, 256);
    assert_eq!(MAX_CAMERA_OVERRIDES, 256);
    let mut map = std::collections::BTreeMap::new();
    for i in 0..256 {
        assert!(overrides::set(&mut map, &format!("t{i}"), i, 256), "{i}");
    }
    assert!(!overrides::set(&mut map, "t256", 0, 256));
    assert_eq!(map.len(), 256);
    assert!(
        overrides::set(&mut map, "t0", 99, 256),
        "replace at the cap"
    );
    assert_eq!(map["t0"], 99);
    assert!(overrides::clear(&mut map, "t1"));
    assert!(overrides::set(&mut map, "t256", 0, 256));
}

/// Deliverable 4: ids must be 1..=128 bytes.
#[test]
fn overrides_key_validation() {
    let mut map = std::collections::BTreeMap::new();
    assert!(!overrides::set(&mut map, "", 1, 256), "empty id");
    let long = "x".repeat(MAX_TABLE_ID_BYTES + 1);
    assert!(!overrides::set(&mut map, &long, 1, 256), "129 bytes");
    assert!(overrides::set(
        &mut map,
        &"x".repeat(MAX_TABLE_ID_BYTES),
        1,
        256
    ));
    assert!(map.len() == 1);
    assert!(is_override_table_id("a") && !is_override_table_id(""));
    assert_eq!(MAX_TABLE_ID_BYTES, 128);
}

/// Deliverable 4: one bad entry is dropped alone with a warning keyed
/// `<section>.<id>`, the others are kept; entries past the cap are dropped
/// with the "more than" warning; a non-table value warns once.
#[test]
fn overrides_bad_entry_is_dropped_alone() {
    let mut raw: toml::Table = toml::from_str(
        "[test_overrides]\na = \"top_down\"\nb = \"nonsense\"\nc = \"cabinet\"\nd = \"standard\"\ne = \"standard\"\n\"\" = \"standard\"\n",
    )
    .unwrap();
    let mut w = Vec::new();
    let got: std::collections::BTreeMap<String, CameraPreset> =
        overrides::take_table(&mut toml::Table::new(), &SPEC, &mut w);
    assert!(got.is_empty() && w.is_empty(), "absent section: nothing");

    let mut doc = toml::Table::new();
    doc.insert(
        "test_overrides".into(),
        raw.remove("test_overrides").unwrap(),
    );
    let got: std::collections::BTreeMap<String, CameraPreset> =
        overrides::take_table(&mut doc, &SPEC, &mut w);
    assert!(
        !doc.contains_key("test_overrides"),
        "section removed from raw"
    );
    assert_eq!(
        got.keys().map(String::as_str).collect::<Vec<_>>(),
        ["a", "c", "d"]
    );
    let keys: Vec<_> = w
        .iter()
        .map(|w| match w {
            ConfigWarning::InvalidValue { key, message } => (key.as_str(), message.clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(keys.len(), 3, "{keys:?}");
    assert!(
        keys.iter()
            .any(|(k, m)| *k == "test_overrides." && m.contains("1..=128"))
    );
    assert!(
        keys.iter()
            .any(|(k, m)| *k == "test_overrides.b" && m.contains("is not a camera preset id"))
    );
    assert!(
        keys.iter()
            .any(|(k, m)| *k == "test_overrides.e" && m == "more than 3 test overrides")
    );

    let mut not_table: toml::Table = toml::from_str("test_overrides = 5\n").unwrap();
    let mut w = Vec::new();
    let got: std::collections::BTreeMap<String, CameraPreset> =
        overrides::take_table(&mut not_table, &SPEC, &mut w);
    assert!(got.is_empty());
    assert_eq!(w.len(), 1);
}

/// Deliverable 4: `retain_valid` drops bad ids and entries past the cap with
/// one summary warning.
#[test]
fn overrides_retain_valid_summarises() {
    let mut map = std::collections::BTreeMap::new();
    for k in ["a", "b", "c", "d", ""] {
        map.insert(k.to_owned(), 1);
    }
    let mut w = Vec::new();
    overrides::retain_valid(&mut map, &SPEC, &mut w);
    assert_eq!(
        map.keys().map(String::as_str).collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert_eq!(w.len(), 1);
    let mut w2 = Vec::new();
    overrides::retain_valid(&mut map, &SPEC, &mut w2);
    assert!(w2.is_empty());
}

/// Deliverable 4: the camera override is expressed on the helper without a
/// visible change: `camera_for` falls back to the global preset, an override
/// wins, and the load warnings keep the `camera_overrides.<id>` texts.
#[test]
fn camera_override_behaviour_unchanged() {
    let l = AppConfig::from_toml_str(
        "camera_preset = \"top_down\"\n[camera_overrides]\nt1 = \"cabinet\"\nbad = \"nope\"\n\"\" = \"standard\"\n",
    );
    assert_eq!(l.config.camera_for("t1"), CameraPreset::Cabinet);
    assert_eq!(l.config.camera_for("t2"), CameraPreset::TopDown);
    let lines = warning_lines(&l.warnings);
    assert_eq!(
        lines,
        "config.toml: camera_overrides.: a table id must be 1..=128 bytes; using the default\n\
         config.toml: camera_overrides.bad: \"nope\" is not a camera preset id; using the default\n"
    );
    let many: String = std::iter::once("[camera_overrides]\n".to_owned())
        .chain((0..260).map(|i| format!("t{i:04} = \"standard\"\n")))
        .collect();
    let l = AppConfig::from_toml_str(&many);
    assert_eq!(l.config.camera_overrides.len(), 256);
    assert_eq!(l.warnings.len(), 4);
    assert!(
        warning_lines(&l.warnings).contains("more than 256 camera overrides"),
        "{:?}",
        l.warnings
    );
}

// ---- T6: parsers survive random bytes -------------------------------------

/// A small seeded generator (SplitMix64) so the random-bytes runs are
/// reproducible without wall-clock or OS randomness.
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

/// R11: `AppConfig::from_toml_bytes` never panics on bounded random bytes
/// (up to 64 KiB, fixed seeds), on random bytes spliced into a valid file,
/// or on a valid file cut at every offset.
#[test]
fn config_parser_survives_random_bytes() {
    for seed in 0..24u64 {
        let mut rng = Rng(seed);
        let len = (rng.next() % 65_536) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = AppConfig::from_toml_bytes(&bytes);
        // Printable noise reaches deeper into the TOML parser.
        let text: Vec<u8> = bytes
            .iter()
            .map(|b| b" =[]\".\nabcdefg_0123456789\n"[(*b as usize) % 23])
            .collect();
        let _ = AppConfig::from_toml_bytes(&text);
    }
    let valid = fixture("kp211_input_populated.toml").into_bytes();
    for seed in 0..32u64 {
        let mut rng = Rng(1000 + seed);
        let mut b = valid.clone();
        for _ in 0..8 {
            let at = (rng.next() as usize) % b.len();
            b[at] = rng.next() as u8;
        }
        let _ = AppConfig::from_toml_bytes(&b);
    }
    for cut in (0..valid.len()).step_by(7) {
        let _ = AppConfig::from_toml_bytes(&valid[..cut]);
    }
}

proptest! {
    /// R11: arbitrary bytes never panic, and whatever loads saves to text that
    /// loads back to the same settings (a fixed point of save/load).
    #[test]
    fn config_load_never_panics_and_resave_is_stable(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let l = AppConfig::from_toml_bytes(&bytes);
        let text = l.config.to_toml_string().unwrap();
        let again = AppConfig::from_toml_str(&text);
        prop_assert_eq!(again.config.to_toml_string().unwrap(), text);
    }

    /// Structured noise: random keys and scalar values in the registered
    /// sections never panic and never lose an unknown key on the round trip.
    #[test]
    fn m3_section_unknown_keys_round_trip(
        section in prop::sample::select(vec!["game", "physics", "graphics", "controls", "cabinet", "audio", "dof"]),
        key in "[a-z][a-z0-9_]{0,12}",
        value in -1000i64..1000,
    ) {
        let text = format!("[{section}]\nzz_{key} = {value}\n");
        let l = AppConfig::from_toml_str(&text);
        let out = l.config.to_toml_string().unwrap();
        let needle = format!("zz_{key} = {value}");
        prop_assert!(out.contains(&needle), "{out}");
        let want = format!("{section}.zz_{key}");
        prop_assert!(l.warnings.iter().any(|w| matches!(w, ConfigWarning::UnknownKey(k) if *k == want)));
    }

    /// The override cap and key rules hold for any insert sequence.
    #[test]
    fn overrides_never_exceed_the_cap(ids in proptest::collection::vec("[a-z]{0,3}", 0..40), cap in 0usize..8) {
        let mut map = std::collections::BTreeMap::new();
        for id in &ids {
            let ok = overrides::set(&mut map, id, 1u8, cap);
            prop_assert!(map.len() <= cap);
            if id.is_empty() {
                prop_assert!(!ok);
            }
        }
    }
}

// ---- T4 (acceptance 2): the drawn tab bar ---------------------------------

/// Every text of one egui output.
fn drawn_texts(out: &pin_render::ui::egui::FullOutput) -> Vec<String> {
    use pin_render::ui::egui;
    fn walk(s: &egui::Shape, v: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => v.push(t.galley.text().to_owned()),
            egui::Shape::Vec(xs) => xs.iter().for_each(|x| walk(x, v)),
            _ => {}
        }
    }
    let mut v = Vec::new();
    for c in &out.shapes {
        walk(&c.shape, &mut v);
    }
    v
}

/// Acceptance 2 (analytic): the drawn tab bar of every panel shows exactly
/// Tables, Display, Input, Game, Frame pacing, Graphics and Cabinet in
/// that order. No hidden panel title appears in the frame. Each body draws
/// through the `Panel` trait (its first row label or filter box is present).
#[test]
fn acc2_drawn_tab_bar_shows_exactly_the_three_tabs() {
    use pin_app::ui::MenuView;
    use pin_render::ui::{egui, overlay_style, raw_input};
    for panel in Panel::ALL {
        let mut m = MenuState::default();
        m.apply(MenuInput::Toggle);
        m.apply(MenuInput::ShowPanel(panel));
        let ctx = egui::Context::default();
        overlay_style(&ctx);
        let mut view = MenuView::new();
        let mut last = None;
        for f in 0..3 {
            let raw = raw_input([1024, 768], 1.0, Vec::new(), Some(f as f64 / 60.0));
            let out = view.run_frame(&ctx, raw, &mut m).0;
            if let Some(prev) = last.replace(out) {
                let prev: egui::FullOutput = prev;
                prev.drop_without_applying_deltas();
            }
        }
        let last = last.unwrap();
        let texts = drawn_texts(&last);
        last.drop_without_applying_deltas();
        let tabs: Vec<_> = texts
            .iter()
            .filter(|t| {
                [
                    "Tables",
                    "Display",
                    "Input",
                    "Game",
                    "Frame pacing",
                    "Graphics",
                    "Cabinet",
                ]
                .contains(&t.as_str())
            })
            .map(String::as_str)
            .collect();
        // KP-242 adds Cabinet after the existing six tabs.
        assert_eq!(
            tabs,
            [
                "Tables",
                "Display",
                "Input",
                "Game",
                "Frame pacing",
                "Graphics",
                "Cabinet"
            ],
            "{panel:?}"
        );
        for hidden in ["Physics", "Audio", "Controls"] {
            assert!(!texts.iter().any(|t| t == hidden), "{panel:?}: {hidden}");
        }
        let body = match panel {
            Panel::Tables => "Filter:",
            Panel::Display => "Monitors",
            Panel::Input => "Input profile",
            Panel::Game => "Pause when the menu opens",
            Panel::Pacing => "VSync",
            Panel::Graphics => "Trail length (ms)",
            Panel::Cabinet => "Suggest layout",
        };
        assert!(
            texts.iter().any(|t| t == body),
            "{panel:?}: {body} in {texts:?}"
        );
    }
}
