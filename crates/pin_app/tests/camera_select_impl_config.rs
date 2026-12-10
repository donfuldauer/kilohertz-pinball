//! #101 KP-021 Implementer tests: the camera choice in `config.toml` and
//! the menu (SPEC §7.2 REQ-CAM-002, REQ-CAM-001 names and order;
//! REQ-VIEW-006 the menu and its file are live). Fourteen preset ids round
//! trip, the old `desktop` id migrates to `standard`, per-table overrides
//! round trip, are bounded and checked entry by entry, the parser survives
//! bounded random bytes, the desktop cycle wraps, and the Display panel
//! lists and saves the presets.

use pin_app::orchestrator::CameraPreset as ViewPreset;
use pin_app::ui::{
    AppConfig, CameraPreset, ConfigWarning, MAX_CAMERA_OVERRIDES, MAX_TABLE_ID_BYTES,
    MenuController, MenuInput, MenuState, Panel, SettingChange, SettingRow, UiCommand,
};
use proptest::prelude::*;
use std::path::PathBuf;

const IDS: [&str; 14] = [
    "standard",
    "standard_low",
    "full_machine",
    "high_overhead",
    "top_down",
    "close_playfield",
    "flipper_zone",
    "follow_close",
    "follow_wide",
    "left_three_quarter",
    "right_three_quarter",
    "backbox_showcase",
    "custom",
    "cabinet",
];

const NAMES: [&str; 14] = [
    "Standard",
    "Standard Low",
    "Full Machine",
    "High Overhead",
    "Top-Down",
    "Close Playfield",
    "Flipper Zone",
    "Follow Close",
    "Follow Wide",
    "Left Three-Quarter",
    "Right Three-Quarter",
    "Backbox Showcase",
    "Custom",
    "Cabinet",
];

fn invalid_keys(w: &[ConfigWarning]) -> Vec<String> {
    w.iter()
        .filter_map(|w| match w {
            ConfigWarning::InvalidValue { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect()
}

fn temp_config(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "pin_app_camera_select_cfg_{tag}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.join("config.toml")
}

/// REQ-CAM-001 / REQ-CAM-002: fourteen presets in order, labels are the
/// REQ-CAM-001 names, ids round trip, the default is Standard, `DESKTOP` is
/// the first twelve and the view mapping is a bijection with equal names.
#[test]
fn req_cam_002_presets_ids_labels_and_view_mapping() {
    assert_eq!(CameraPreset::default(), CameraPreset::Standard);
    assert_eq!(AppConfig::default().camera_preset, CameraPreset::Standard);
    assert_eq!(CameraPreset::DESKTOP[..], CameraPreset::ALL[..12]);
    assert_eq!(ViewPreset::DESKTOP.len(), 12);
    for (i, p) in CameraPreset::ALL.into_iter().enumerate() {
        assert_eq!(p.label(), NAMES[i]);
        assert_eq!(p.to_view().name(), p.label());
        assert_eq!(CameraPreset::from_view(p.to_view()), p);
        if i < 12 {
            assert_eq!(p.to_view(), ViewPreset::DESKTOP[i]);
            assert_eq!(CameraPreset::from_desktop_index(i), Some(p));
        }
        let text = format!("camera_preset = \"{}\"\n", IDS[i]);
        let r = AppConfig::from_toml_str(&text);
        assert!(r.warnings.is_empty(), "{text}: {:?}", r.warnings);
        assert_eq!(r.config.camera_preset, p);
        let saved = r.config.to_toml_string().unwrap();
        assert!(saved.contains(&text.trim_end().to_string()), "{saved}");
    }
    assert_eq!(CameraPreset::from_desktop_index(12), None);
    assert_eq!(CameraPreset::from_desktop_index(usize::MAX), None);
}

/// REQ-CAM-002 migration: `desktop` loads as Standard with no warning and
/// is saved as `standard`; an unknown id warns and takes the default.
#[test]
fn req_cam_002_desktop_migrates_and_unknown_ids_warn() {
    let path = temp_config("migrate");
    std::fs::write(&path, "camera_preset = \"desktop\"\nwireframe = true\n").unwrap();
    let l = AppConfig::load(&path);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config.camera_preset, CameraPreset::Standard);
    assert!(l.config.wireframe);
    l.config.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("camera_preset = \"standard\""), "{text}");
    assert!(!text.contains("desktop"), "{text}");
    let r = AppConfig::from_toml_str("camera_preset = \"orbital\"\n");
    assert_eq!(r.config.camera_preset, CameraPreset::Standard);
    assert_eq!(invalid_keys(&r.warnings), ["camera_preset"]);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// REQ-CAM-002 per-table overrides: round trip through a file, left out
/// when empty, bad entries dropped alone with a warning each, `camera_for`.
#[test]
fn req_cam_002_overrides_round_trip_and_warn() {
    let d = AppConfig::default();
    assert!(!d.to_toml_string().unwrap().contains("camera_overrides"));
    let text = "camera_preset = \"top_down\"\n\
                [camera_overrides]\n\
                greybox = \"follow_close\"\n\
                \"my table\" = \"cabinet\"\n\
                bad = \"orbital\"\n\
                num = 3\n\
                \"\" = \"standard\"\n";
    let r = AppConfig::from_toml_str(text);
    let mut keys = invalid_keys(&r.warnings);
    keys.sort();
    assert_eq!(
        keys,
        [
            "camera_overrides.",
            "camera_overrides.bad",
            "camera_overrides.num"
        ]
    );
    assert!(
        !r.warnings
            .iter()
            .any(|w| matches!(w, ConfigWarning::UnknownKey(_))),
        "{:?}",
        r.warnings
    );
    let c = r.config;
    assert_eq!(c.camera_overrides.len(), 2);
    assert_eq!(c.camera_for("greybox"), CameraPreset::FollowClose);
    assert_eq!(c.camera_for("my table"), CameraPreset::Cabinet);
    assert_eq!(c.camera_for("unknown"), CameraPreset::TopDown);
    let path = temp_config("overrides");
    c.save(&path).unwrap();
    let back = AppConfig::load(&path);
    assert!(back.warnings.is_empty(), "{:?}", back.warnings);
    assert_eq!(back.config, c);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("[camera_overrides]"), "{saved}");
    // Not a table: dropped with one warning, the rest kept.
    let r = AppConfig::from_toml_str("camera_overrides = 5\nwireframe = true\n");
    assert_eq!(invalid_keys(&r.warnings), ["camera_overrides"]);
    assert!(r.config.wireframe && r.config.camera_overrides.is_empty());
    // A too-long id.
    let long = "x".repeat(MAX_TABLE_ID_BYTES + 1);
    let r = AppConfig::from_toml_str(&format!("[camera_overrides]\n{long} = \"custom\"\n"));
    assert!(r.config.camera_overrides.is_empty());
    assert_eq!(invalid_keys(&r.warnings).len(), 1);
    let ok = "y".repeat(MAX_TABLE_ID_BYTES);
    let r = AppConfig::from_toml_str(&format!("[camera_overrides]\n{ok} = \"custom\"\n"));
    assert_eq!(r.config.camera_for(&ok), CameraPreset::Custom);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// REQ-CAM-002 / R11: at most `MAX_CAMERA_OVERRIDES` entries are kept, the
/// rest dropped with a warning each; unknown keys are still preserved.
#[test]
fn req_cam_002_overrides_are_bounded() {
    let mut text = String::from("future_key = 1\n[camera_overrides]\n");
    let n = MAX_CAMERA_OVERRIDES + 10;
    for i in 0..n {
        text.push_str(&format!("t{i:04} = \"{}\"\n", IDS[i % 14]));
    }
    let r = AppConfig::from_toml_str(&text);
    assert_eq!(r.config.camera_overrides.len(), MAX_CAMERA_OVERRIDES);
    assert_eq!(invalid_keys(&r.warnings).len(), 10);
    assert!(r.config.camera_overrides.contains_key("t0000"));
    assert!(
        !r.config
            .camera_overrides
            .contains_key(&format!("t{:04}", n - 1))
    );
    assert_eq!(
        r.warnings
            .iter()
            .filter(|w| matches!(w, ConfigWarning::UnknownKey(k) if k == "future_key"))
            .count(),
        1
    );
    let saved = r.config.to_toml_string().unwrap();
    assert!(saved.contains("future_key = 1"), "{saved}");
    // A programmatic config over the cap is trimmed by sanitize.
    let mut c = AppConfig::default();
    for i in 0..n {
        c.camera_overrides
            .insert(format!("u{i:04}"), CameraPreset::Custom);
    }
    c.camera_overrides
        .insert(String::new(), CameraPreset::Custom);
    let mut w = Vec::new();
    c.sanitize(&mut w);
    assert_eq!(c.camera_overrides.len(), MAX_CAMERA_OVERRIDES);
    assert_eq!(invalid_keys(&w), ["camera_overrides"]);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, .. ProptestConfig::default() })]

    /// REQ-CAM-002: twelve steps of the desktop cycle return to the start,
    /// `prev(next(x)) == x` inside `DESKTOP`, and Custom / Cabinet restart
    /// at Standard (next) or Backbox Showcase (previous).
    #[test]
    fn req_cam_002_desktop_cycle_wraps(i in 0usize..14, steps in 0usize..40) {
        let p = CameraPreset::ALL[i];
        if i < 12 {
            let mut q = p;
            for _ in 0..12 { q = q.next_desktop(); }
            prop_assert_eq!(q, p);
            let mut q = p;
            for _ in 0..12 { q = q.prev_desktop(); }
            prop_assert_eq!(q, p);
            prop_assert_eq!(p.next_desktop().prev_desktop(), p);
            prop_assert_eq!(p.prev_desktop().next_desktop(), p);
            let mut q = p;
            for _ in 0..steps { q = q.next_desktop(); }
            prop_assert_eq!(q, CameraPreset::DESKTOP[(i + steps) % 12]);
        } else {
            prop_assert_eq!(p.next_desktop(), CameraPreset::Standard);
            prop_assert_eq!(p.prev_desktop(), CameraPreset::BackboxShowcase);
        }
        prop_assert!(CameraPreset::DESKTOP.contains(&p.next_desktop()));
        prop_assert!(CameraPreset::DESKTOP.contains(&p.prev_desktop()));
    }

    /// R11: `from_toml_str` / `from_toml_bytes` never panic on bounded
    /// random bytes, also behind a `[camera_overrides]` header; the result
    /// keeps the override bounds.
    #[test]
    fn req_cam_002_config_parser_survives_random_bytes(
        bytes in proptest::collection::vec(any::<u8>(), 0..512),
        prefix in 0usize..3,
    ) {
        let head: &[u8] = [&b""[..], b"[camera_overrides]\n", b"camera_overrides = { a = "][prefix];
        let mut all = head.to_vec();
        all.extend_from_slice(&bytes);
        let r = AppConfig::from_toml_bytes(&all);
        prop_assert!(r.config.camera_overrides.len() <= MAX_CAMERA_OVERRIDES);
        if let Ok(text) = std::str::from_utf8(&all) {
            let _ = AppConfig::from_toml_str(text);
        }
    }

    /// R11: random entry names and values in `[camera_overrides]` never
    /// panic; kept entries are valid and round trip.
    #[test]
    fn req_cam_002_override_entries_fuzz(
        entries in proptest::collection::vec(("[a-z \\-_.]{0,12}", 0usize..16), 0..20),
    ) {
        let mut text = String::from("[camera_overrides]\n");
        let mut seen = std::collections::BTreeSet::new();
        for (k, v) in &entries {
            if !seen.insert(k.clone()) { continue; }
            let value = IDS.get(*v).copied().unwrap_or("nope");
            text.push_str(&format!("{:?} = \"{value}\"\n", k));
        }
        let r = AppConfig::from_toml_str(&text);
        for (k, p) in &r.config.camera_overrides {
            prop_assert!(!k.is_empty() && k.len() <= MAX_TABLE_ID_BYTES);
            prop_assert_eq!(r.config.camera_for(k), *p);
        }
        let back = AppConfig::from_toml_str(&r.config.to_toml_string().unwrap());
        prop_assert_eq!(back.config.camera_overrides, r.config.camera_overrides);
    }
}

fn display_menu() -> MenuState {
    let mut m = MenuState::default();
    m.apply(MenuInput::Toggle);
    m.apply(MenuInput::ShowPanel(Panel::Display));
    m.drain_commands();
    m
}

fn focus(m: &mut MenuState, row: SettingRow) {
    let r = SettingRow::DISPLAY.iter().position(|x| *x == row).unwrap() + 1;
    m.apply(MenuInput::FocusRow(r));
    assert_eq!(m.focused_setting(), Some(row));
}

/// REQ-CAM-002: the Display panel's Camera row cycles all fourteen presets
/// by name in the REQ-CAM-001 order (Right / Select), Left goes back.
#[test]
fn req_cam_002_display_panel_lists_the_presets_in_order() {
    let mut m = display_menu();
    focus(&mut m, SettingRow::CameraPreset);
    assert_eq!(SettingRow::CameraPreset.label(), "Camera");
    let mut seen = vec![m.setting_text(SettingRow::CameraPreset)];
    for _ in 0..13 {
        m.apply(MenuInput::Right);
        seen.push(m.setting_text(SettingRow::CameraPreset));
    }
    assert_eq!(seen, NAMES);
    m.apply(MenuInput::Select);
    assert_eq!(m.config().camera_preset, CameraPreset::Standard);
    m.apply(MenuInput::Left);
    assert_eq!(m.config().camera_preset, CameraPreset::Cabinet);
    assert!(matches!(
        m.drain_commands().last(),
        Some(UiCommand::ConfigChanged(c)) if c.camera_preset == CameraPreset::Cabinet
    ));
}

/// REQ-CAM-002: the per-table row is the last Display row, reads "Global"
/// or the override's name, cycles Global + fourteen presets, sets and
/// clears the current table's override, and is a no-op without a table.
#[test]
fn req_cam_002_per_table_row_sets_and_clears_the_override() {
    assert_eq!(
        SettingRow::DISPLAY.last(),
        Some(&SettingRow::TableCameraPreset)
    );
    assert_eq!(SettingRow::TableCameraPreset.label(), "Camera (this table)");
    let mut m = display_menu();
    focus(&mut m, SettingRow::TableCameraPreset);
    m.apply(MenuInput::Right);
    assert!(m.config().camera_overrides.is_empty(), "no table: no-op");
    assert!(m.drain_commands().is_empty());
    m.set_current_table(Some("greybox".into()));
    assert_eq!(m.current_table(), Some("greybox"));
    assert_eq!(m.setting_text(SettingRow::TableCameraPreset), "Global");
    let mut seen = Vec::new();
    for _ in 0..15 {
        m.apply(MenuInput::Right);
        seen.push(m.setting_text(SettingRow::TableCameraPreset));
    }
    let mut want: Vec<String> = NAMES.iter().map(|s| s.to_string()).collect();
    want.push("Global".into());
    assert_eq!(seen, want);
    assert!(m.config().camera_overrides.is_empty());
    m.apply(MenuInput::Left);
    assert_eq!(
        m.config().camera_overrides.get("greybox"),
        Some(&CameraPreset::Cabinet)
    );
    assert_eq!(m.effective_camera(), CameraPreset::Cabinet);
    assert_eq!(
        SettingRow::TableCameraPreset.value_text_for(m.config(), Some("greybox")),
        "Cabinet"
    );
    assert_eq!(
        SettingRow::TableCameraPreset.value_text(m.config()),
        "Global"
    );
    m.apply(MenuInput::Set(SettingChange::TableCameraPreset(None)));
    assert!(m.config().camera_overrides.is_empty());
    assert_eq!(m.effective_camera(), m.config().camera_preset);
}

/// REQ-CAM-002 / R11: the menu refuses a new table's override at the cap
/// (never evicting another), and ignores an over-long table id.
#[test]
fn req_cam_002_menu_override_bounds() {
    let mut c = AppConfig::default();
    for i in 0..MAX_CAMERA_OVERRIDES {
        c.camera_overrides
            .insert(format!("t{i:04}"), CameraPreset::Custom);
    }
    let mut m = MenuState::new(c);
    m.apply(MenuInput::Toggle);
    m.set_current_table(Some("new".into()));
    m.apply(MenuInput::Set(SettingChange::TableCameraPreset(Some(
        CameraPreset::TopDown,
    ))));
    assert_eq!(m.config().camera_overrides.len(), MAX_CAMERA_OVERRIDES);
    assert!(!m.config().camera_overrides.contains_key("new"));
    assert!(m.notice().is_some());
    // An existing entry can still change.
    m.set_current_table(Some("t0007".into()));
    m.apply(MenuInput::Set(SettingChange::TableCameraPreset(Some(
        CameraPreset::TopDown,
    ))));
    assert_eq!(m.effective_camera(), CameraPreset::TopDown);
    let mut m = MenuState::default();
    m.apply(MenuInput::Toggle);
    m.set_current_table(Some("z".repeat(MAX_TABLE_ID_BYTES + 1)));
    m.apply(MenuInput::Set(SettingChange::TableCameraPreset(Some(
        CameraPreset::TopDown,
    ))));
    assert!(m.config().camera_overrides.is_empty());
}

/// REQ-CAM-002 / REQ-VIEW-006: a menu change of the camera is saved to
/// `config.toml` (round trip through a temp file), appears in
/// `take_config_change`, and the per-table row saves an override.
#[test]
fn req_cam_002_menu_change_is_saved() {
    let path = temp_config("menu");
    let (mut c, warnings) = MenuController::load(path.clone());
    assert!(warnings.is_empty());
    c.set_current_table(Some("greybox".into()));
    c.toggle(1, &mut |_| {});
    c.apply(MenuInput::ShowPanel(Panel::Display), 2, &mut |_| {});
    let row = SettingRow::DISPLAY
        .iter()
        .position(|r| *r == SettingRow::CameraPreset)
        .unwrap()
        + 1;
    c.apply(MenuInput::FocusRow(row), 3, &mut |_| {});
    c.apply(MenuInput::Right, 4, &mut |_| {});
    assert_eq!(
        c.take_config_change().map(|c| c.camera_preset),
        Some(CameraPreset::StandardLow)
    );
    assert_eq!(c.saves(), 1);
    assert_eq!(
        AppConfig::load(&path).config.camera_preset,
        CameraPreset::StandardLow
    );
    c.apply(
        MenuInput::FocusRow(SettingRow::DISPLAY.len()),
        5,
        &mut |_| {},
    );
    c.apply(MenuInput::Select, 6, &mut |_| {});
    assert_eq!(c.effective_camera(), CameraPreset::Standard);
    let back = AppConfig::load(&path).config;
    assert_eq!(back.camera_for("greybox"), CameraPreset::Standard);
    assert_eq!(back.camera_preset, CameraPreset::StandardLow);
    assert_eq!(c.current_table(), Some("greybox"));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
