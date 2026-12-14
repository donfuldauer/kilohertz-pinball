//! #115 KP-034 spec tests (Independent Tester), GPU-free: the `show_pip`
//! setting (SPEC §7.1 REQ-VIEW-002: "The picture-in-picture layout of
//! Subphase 1.3 stays available as an option and is off by default"; issue:
//! "PiP option in the Display panel, default off in single-window mode").
//!
//! Black-box against the pinned `AppConfig::show_pip` (TOML key
//! `show_pip`, default false, round-trips, a wrong type falls back alone
//! with an `InvalidValue` warning) and `SettingRow::ShowPip` (Display
//! panel, immediately before `SettingRow::BackglassPipCorner`, toggled like
//! `SettingRow::Wireframe`, applied live), through the public paths the
//! existing config and menu suites use.

#![allow(clippy::field_reassign_with_default)]

use pin_app::ui::{
    AppConfig, ApplyTiming, ConfigWarning, DisplayMode, MenuController, MenuInput, MenuState,
    Panel, PipCorner, SettingRow, UiCommand, changed_settings,
};
use pin_core::{CabinetInput, InputEvent};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "pin_app_kp115_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn sink() -> impl FnMut(InputEvent) {
    |_| {}
}

/// The `InvalidValue` warnings naming `show_pip`.
fn show_pip_warnings(w: &[ConfigWarning]) -> usize {
    w.iter()
        .filter(
            |w| matches!(w, ConfigWarning::InvalidValue { key, .. } if key.contains("show_pip")),
        )
        .count()
}

/// REQ-VIEW-002 (deliverable 9): PiP is off by default.
#[test]
fn req_view_002_show_pip_defaults_to_off() {
    assert!(!AppConfig::default().show_pip);
    let r = AppConfig::from_toml_str("");
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    assert!(!r.config.show_pip, "a missing key takes the default");
    let r = AppConfig::from_toml_str("wireframe = true\n");
    assert!(!r.config.show_pip);
    assert!(r.config.wireframe);
}

/// REQ-VIEW-002 (deliverable 9): `show_pip = true` and `false` round-trip
/// through the TOML writer and reader (string and file, `save` / `load`),
/// written under the key `show_pip`.
#[test]
fn req_view_002_show_pip_round_trips() {
    let dir = scratch("roundtrip");
    let path = dir.join("config.toml");
    for v in [true, false] {
        let mut c = AppConfig::default();
        c.show_pip = v;
        let text = c.to_toml_string().unwrap();
        let doc: toml::Table = text.parse().unwrap();
        assert_eq!(
            doc.get("show_pip").and_then(|x| x.as_bool()),
            Some(v),
            "{text}"
        );
        let back = AppConfig::from_toml_str(&text);
        assert!(back.warnings.is_empty(), "{:?}", back.warnings);
        assert_eq!(back.config, c);
        c.save(&path).unwrap();
        let loaded = AppConfig::load(&path);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.config.show_pip, v);
        assert_eq!(loaded.config, c);
        // Hand-written spelling.
        let r = AppConfig::from_toml_str(&format!("show_pip = {v}\n"));
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(r.config.show_pip, v);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// REQ-VIEW-002 (deliverable 9): a wrong type (`"yes"`, `1`, `1.5`, a
/// table) falls back to false with exactly one `InvalidValue` warning
/// naming `show_pip`, and the other keys of the file still apply.
#[test]
fn req_view_002_show_pip_wrong_type_falls_back_alone() {
    for bad in ["\"yes\"", "1", "1.5", "[1]", "{ a = 1 }"] {
        let text = format!(
            "wireframe = true\ncamera_preset = \"top_down\"\nshow_pip = {bad}\n\
             [score_pip]\ncorner = \"bottom_left\"\n"
        );
        let r = AppConfig::from_toml_str(&text);
        assert!(!r.config.show_pip, "{bad}: fell back to false");
        assert_eq!(
            show_pip_warnings(&r.warnings),
            1,
            "{bad}: one InvalidValue for show_pip: {:?}",
            r.warnings
        );
        assert_eq!(
            r.warnings.len(),
            1,
            "{bad}: only that warning: {:?}",
            r.warnings
        );
        assert!(r.config.wireframe, "{bad}: wireframe kept");
        assert_eq!(
            r.config.camera_preset,
            pin_app::ui::CameraPreset::TopDown,
            "{bad}: camera kept"
        );
        assert_eq!(r.config.score_pip.corner, PipCorner::BottomLeft, "{bad}");
    }
}

/// REQ-VIEW-002 (deliverable 9): unknown keys are kept next to `show_pip`
/// (in memory and through a save), and `[backglass_pip]` / `[score_pip]`
/// read the same with and without `show_pip`.
#[test]
fn req_view_002_show_pip_keeps_unknown_keys_and_pip_tables() {
    let pip = "[backglass_pip]\ncorner = \"top_left\"\nwidth_fraction = 0.3\n\
               [score_pip]\ncorner = \"bottom_left\"\nwidth_fraction = 0.2\n";
    let with = AppConfig::from_toml_str(&format!("show_pip = true\nfuture_setting = 7\n{pip}"));
    let without = AppConfig::from_toml_str(&format!("future_setting = 7\n{pip}"));
    assert!(with.config.show_pip);
    assert!(!without.config.show_pip);
    assert_eq!(with.config.backglass_pip, without.config.backglass_pip);
    assert_eq!(with.config.score_pip, without.config.score_pip);
    assert_eq!(with.config.backglass_pip.corner, PipCorner::TopLeft);
    assert_eq!(with.config.score_pip.corner, PipCorner::BottomLeft);
    assert_eq!(with.config.topology_mode(), without.config.topology_mode());
    assert!(
        with.warnings
            .iter()
            .all(|w| matches!(w, ConfigWarning::UnknownKey(k) if k.contains("future_setting"))),
        "{:?}",
        with.warnings
    );
    assert_eq!(
        with.config
            .extra
            .get("future_setting")
            .and_then(|v| v.as_integer()),
        Some(7)
    );
    let dir = scratch("unknown");
    let path = dir.join("config.toml");
    with.config.save(&path).unwrap();
    let doc: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
    assert_eq!(doc["future_setting"].as_integer(), Some(7));
    assert_eq!(doc["show_pip"].as_bool(), Some(true));
    let again = AppConfig::load(&path);
    assert_eq!(again.config, with.config);
    let _ = std::fs::remove_dir_all(dir);
}

/// The Display panel's index of `row`.
fn display_index(row: SettingRow) -> Option<usize> {
    SettingRow::DISPLAY.iter().position(|r| *r == row)
}

/// A menu opened on the Display panel with `SettingRow::ShowPip` focused
/// (one `Down` per row, as the existing menu tests reach a row).
fn focused_on_show_pip(cfg: AppConfig) -> MenuState {
    let mut m = MenuState::new(cfg);
    m.apply(MenuInput::Toggle);
    m.apply(MenuInput::ShowPanel(Panel::Display));
    let i = display_index(SettingRow::ShowPip).expect("ShowPip is a Display row");
    for _ in 0..=i {
        m.apply(MenuInput::Down);
    }
    assert_eq!(m.focused_setting(), Some(SettingRow::ShowPip));
    m.drain_commands();
    m
}

/// REQ-VIEW-002 (deliverable 10): `SettingRow::ShowPip` is a Display-panel
/// row immediately before `SettingRow::BackglassPipCorner`, and only there
/// (not on the input panel).
#[test]
fn req_view_002_show_pip_row_sits_before_backglass_pip_corner() {
    let sp = display_index(SettingRow::ShowPip).expect("ShowPip in SettingRow::DISPLAY");
    let bp = display_index(SettingRow::BackglassPipCorner).expect("BackglassPipCorner");
    assert_eq!(sp + 1, bp, "DISPLAY = {:?}", SettingRow::DISPLAY);
    assert_eq!(
        SettingRow::DISPLAY
            .iter()
            .filter(|r| **r == SettingRow::ShowPip)
            .count(),
        1
    );
    assert!(!SettingRow::INPUT.contains(&SettingRow::ShowPip));
    assert!(
        SettingRow::ShowPip.range().is_none(),
        "a toggle, not a number"
    );
    assert!(
        !SettingRow::ShowPip
            .value_text(&AppConfig::default())
            .is_empty()
    );
}

/// REQ-VIEW-002 (deliverable 10): Select on `SettingRow::ShowPip` flips
/// `AppConfig::show_pip` (like `Wireframe`; the cabinet Start button too),
/// each flip is one `ConfigChanged` carrying the new config, and the app
/// applies the change live (`changed_settings` lists it, every listed
/// setting `ApplyTiming::Live`).
#[test]
fn req_view_002_show_pip_row_toggles_and_applies_live() {
    for start in [false, true] {
        let mut cfg = AppConfig::default();
        cfg.show_pip = start;
        let mut m = focused_on_show_pip(cfg);
        let before_text = SettingRow::ShowPip.value_text(m.config());
        let old = m.config().clone();
        m.apply(MenuInput::Select);
        assert_eq!(m.config().show_pip, !start);
        assert_ne!(SettingRow::ShowPip.value_text(m.config()), before_text);
        let cmds = m.drain_commands();
        assert_eq!(cmds.len(), 1, "{cmds:?}");
        match &cmds[0] {
            UiCommand::ConfigChanged(c) => {
                assert_eq!(c.show_pip, !start);
                let mut expect = old.clone();
                expect.show_pip = !start;
                assert_eq!(**c, expect, "only show_pip changed");
            }
            c => panic!("unexpected {c:?}"),
        }
        let changed = changed_settings(&old, m.config());
        assert!(!changed.is_empty(), "the app does not see show_pip change");
        for s in &changed {
            assert_eq!(
                s.timing(),
                ApplyTiming::Live,
                "{s:?} ({}) is not applied live",
                s.label()
            );
        }
        // The cabinet Start button selects too; the other way back.
        m.route_cabinet(CabinetInput::Start, true);
        assert_eq!(m.config().show_pip, start);
        assert_eq!(m.focused_setting(), Some(SettingRow::ShowPip));
    }
}

/// REQ-VIEW-002 (deliverable 10): toggling the row through the
/// `MenuController` saves `show_pip` to config.toml, and a new controller
/// loads it; the display mode is untouched (single-window by default).
#[test]
fn req_view_002_show_pip_row_persists() {
    let dir = scratch("menu_persist");
    let path = dir.join("config.toml");
    let (mut c, w) = MenuController::load(&path);
    assert!(w.is_empty(), "{w:?}");
    assert!(!c.config().show_pip);
    assert_eq!(c.config().display_mode, DisplayMode::Single);
    c.toggle(1, &mut sink());
    c.apply(MenuInput::ShowPanel(Panel::Display), 2, &mut sink());
    let i = display_index(SettingRow::ShowPip).expect("ShowPip row");
    for k in 0..=i {
        c.apply(MenuInput::Down, 3 + k as u64, &mut sink());
    }
    assert_eq!(c.menu().focused_setting(), Some(SettingRow::ShowPip));
    c.apply(MenuInput::Select, 100, &mut sink());
    assert!(c.config().show_pip);
    assert!(c.saves() >= 1, "the change was saved");
    let loaded = AppConfig::load(&path);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert!(loaded.config.show_pip);
    assert_eq!(loaded.config.display_mode, DisplayMode::Single);
    let (c2, _) = MenuController::load(&path);
    assert!(c2.config().show_pip);
    let _ = std::fs::remove_dir_all(dir);
}
