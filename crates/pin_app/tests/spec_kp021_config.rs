//! KP-021 (#101) independent spec tests, preset type, config and menu:
//! REQ-CAM-002 (SPEC §7.2), REQ-CAM-001 order, REQ-CAM-004 (Cabinet is not
//! in the desktop cycle). GPU-free, no SDL init, no sleeping (R5, R6).

use pin_app::orchestrator::{CameraPreset as ViewPreset, CameraShare};
use pin_app::ui::{
    AppConfig, CameraPreset, ConfigWarning, MenuController, MenuInput, Panel, SettingChange,
    SettingRow,
};
use proptest::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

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
const LABELS: [&str; 14] = [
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

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn fresh_dir(tag: &str) -> Dir {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "kp021_cfg_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn invalid_keys(w: &[ConfigWarning]) -> Vec<String> {
    w.iter()
        .filter_map(|w| match w {
            ConfigWarning::InvalidValue { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect()
}

/// REQ-CAM-002 / REQ-CAM-001: order, labels, default, desktop set.
#[test]
fn req_cam_002_preset_order_labels_and_cycle() {
    assert_eq!(CameraPreset::default(), CameraPreset::Standard);
    assert_eq!(CameraPreset::ALL.len(), 14);
    assert_eq!(CameraPreset::DESKTOP.len(), 12);
    assert_eq!(CameraPreset::DESKTOP[..], CameraPreset::ALL[..12]);
    for (i, p) in CameraPreset::ALL.iter().enumerate() {
        assert_eq!(p.label(), LABELS[i]);
    }
    for i in 0..12 {
        assert_eq!(
            CameraPreset::from_desktop_index(i),
            Some(CameraPreset::ALL[i])
        );
    }
    for i in 12..64 {
        assert_eq!(CameraPreset::from_desktop_index(i), None);
    }
    assert!(
        !CameraPreset::DESKTOP.contains(&CameraPreset::Cabinet),
        "REQ-CAM-004"
    );
    assert_eq!(CameraPreset::Custom.next_desktop(), CameraPreset::Standard);
    assert_eq!(CameraPreset::Cabinet.next_desktop(), CameraPreset::Standard);
    assert_eq!(
        CameraPreset::Custom.prev_desktop(),
        CameraPreset::BackboxShowcase
    );
    assert_eq!(
        CameraPreset::Cabinet.prev_desktop(),
        CameraPreset::BackboxShowcase
    );
    assert_eq!(
        CameraPreset::Standard.prev_desktop(),
        CameraPreset::BackboxShowcase
    );
    assert_eq!(
        CameraPreset::BackboxShowcase.next_desktop(),
        CameraPreset::Standard
    );
}

/// REQ-CAM-002: `to_view`/`from_view` is a bijection with matching names.
#[test]
fn req_cam_002_view_preset_bijection() {
    let mut seen = Vec::new();
    for p in CameraPreset::ALL {
        let v = p.to_view();
        assert_eq!(v.name(), p.label());
        assert_eq!(CameraPreset::from_view(v), p);
        assert!(!seen.contains(&v), "{p:?} collides");
        seen.push(v);
    }
    for (i, p) in CameraPreset::DESKTOP.iter().enumerate() {
        assert_eq!(ViewPreset::DESKTOP[i], p.to_view());
    }
}

/// REQ-CAM-002: `CameraShare` is a latest-wins shared slot.
#[test]
fn req_cam_002_camera_share_latest_wins() {
    let s = CameraShare::new();
    assert_eq!(s.take(), None);
    assert_eq!(CameraShare::default().take(), None);
    let c = s.clone();
    s.select(ViewPreset::DESKTOP[2]);
    s.select(ViewPreset::DESKTOP[5]);
    assert_eq!(
        c.take(),
        Some(ViewPreset::DESKTOP[5]),
        "clones share one slot"
    );
    assert_eq!(s.take(), None, "take empties");
    c.select(ViewPreset::DESKTOP[1]);
    assert_eq!(s.take(), Some(ViewPreset::DESKTOP[1]));
    assert_eq!(c.take(), None);
}

/// REQ-CAM-002: every id round-trips through save and load, spelled as documented.
#[test]
fn req_cam_002_all_ids_round_trip() {
    let d = fresh_dir("ids");
    let path = d.0.join("config.toml");
    assert_eq!(AppConfig::default().camera_preset, CameraPreset::Standard);
    for (i, p) in CameraPreset::ALL.iter().enumerate() {
        let c = AppConfig {
            camera_preset: *p,
            ..AppConfig::default()
        };
        c.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(&format!("camera_preset = \"{}\"", IDS[i])),
            "{text}"
        );
        let l = AppConfig::load(&path);
        assert!(l.warnings.is_empty(), "{:?}", l.warnings);
        assert_eq!(l.config.camera_preset, *p);
        let l = AppConfig::from_toml_str(&format!("camera_preset = \"{}\"\n", IDS[i]));
        assert!(l.warnings.is_empty());
        assert_eq!(l.config.camera_preset, *p);
    }
}

/// REQ-CAM-002: legacy "desktop" migrates to Standard silently and saves as "standard".
#[test]
fn req_cam_002_legacy_desktop_migrates() {
    let l = AppConfig::from_toml_str("camera_preset = \"desktop\"\n");
    assert_eq!(l.config.camera_preset, CameraPreset::Standard);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    let text = l.config.to_toml_string().unwrap();
    assert!(text.contains("camera_preset = \"standard\""), "{text}");
    assert!(!text.contains("desktop"), "{text}");
    for (src, want) in [
        ("top_down", CameraPreset::TopDown),
        ("cabinet", CameraPreset::Cabinet),
    ] {
        let l = AppConfig::from_toml_str(&format!("camera_preset = \"{src}\"\n"));
        assert_eq!(l.config.camera_preset, want);
        assert!(l.warnings.is_empty());
    }
}

/// REQ-CAM-002: an unknown id warns and defaults.
#[test]
fn req_cam_002_unknown_id_warns_and_defaults() {
    let l = AppConfig::from_toml_str("camera_preset = \"sideways\"\n");
    assert_eq!(l.config.camera_preset, CameraPreset::Standard);
    assert_eq!(invalid_keys(&l.warnings), ["camera_preset"]);
    let l = AppConfig::from_toml_str("camera_preset = 3\n");
    assert_eq!(l.config.camera_preset, CameraPreset::Standard);
    assert_eq!(invalid_keys(&l.warnings), ["camera_preset"]);
}

/// REQ-CAM-002: per-table overrides round trip, are omitted when empty,
/// bad values are dropped with a named warning, and at most 256 are kept.
#[test]
fn req_cam_002_camera_overrides_config() {
    let d = AppConfig::default();
    assert!(d.camera_overrides.is_empty());
    let text = d.to_toml_string().unwrap();
    assert!(
        !text.contains("camera_overrides"),
        "omitted when empty: {text}"
    );

    let mut c = AppConfig {
        camera_preset: CameraPreset::TopDown,
        ..AppConfig::default()
    };
    c.camera_overrides
        .insert("alpha".into(), CameraPreset::FlipperZone);
    c.camera_overrides
        .insert("beta".into(), CameraPreset::Cabinet);
    let text = c.to_toml_string().unwrap();
    assert!(text.contains("[camera_overrides]"), "{text}");
    let l = AppConfig::from_toml_str(&text);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert_eq!(l.config, c);
    assert_eq!(c.camera_for("alpha"), CameraPreset::FlipperZone);
    assert_eq!(c.camera_for("beta"), CameraPreset::Cabinet);
    assert_eq!(c.camera_for("gamma"), CameraPreset::TopDown);

    let l = AppConfig::from_toml_str(
        "[camera_overrides]\ngood = \"follow_wide\"\nbad = \"nope\"\nnum = 4\n",
    );
    assert_eq!(l.config.camera_overrides.len(), 1);
    assert_eq!(l.config.camera_overrides["good"], CameraPreset::FollowWide);
    let keys = invalid_keys(&l.warnings);
    assert!(
        keys.contains(&"camera_overrides.bad".to_string()),
        "{keys:?}"
    );
    assert!(
        keys.contains(&"camera_overrides.num".to_string()),
        "{keys:?}"
    );

    let mut big = String::from("[camera_overrides]\n");
    for i in 0..300 {
        big.push_str(&format!("t{i:04} = \"top_down\"\n"));
    }
    let l = AppConfig::from_toml_str(&big);
    assert_eq!(l.config.camera_overrides.len(), 256);
}

/// REQ-CAM-002: unknown keys still survive a save.
#[test]
fn req_cam_002_unknown_keys_survive() {
    let l = AppConfig::from_toml_str("future_key = 42\ncamera_preset = \"desktop\"\n");
    let text = l.config.to_toml_string().unwrap();
    assert!(text.contains("future_key"), "{text}");
}

fn desktop() -> impl Strategy<Value = CameraPreset> {
    (0usize..12).prop_map(|i| CameraPreset::DESKTOP[i])
}

proptest! {
    /// REQ-CAM-002: twelve `next_desktop` steps return to the start.
    #[test]
    fn req_cam_002_next_x12_is_identity(p in desktop()) {
        let mut q = p;
        for _ in 0..12 { q = q.next_desktop(); }
        prop_assert_eq!(q, p);
        prop_assert_eq!(p.next_desktop().prev_desktop(), p);
        prop_assert_eq!(p.prev_desktop().next_desktop(), p);
        prop_assert!(CameraPreset::DESKTOP.contains(&p.next_desktop()));
    }

    /// REQ-CAM-002: index lookups agree with DESKTOP.
    #[test]
    fn req_cam_002_indices_agree(idx in proptest::collection::vec(0usize..40, 0..32)) {
        for i in idx {
            prop_assert_eq!(CameraPreset::from_desktop_index(i), CameraPreset::DESKTOP.get(i).copied());
        }
    }

    /// REQ-CAM-002 / R11: the config parser survives random bytes and random camera values.
    #[test]
    fn req_cam_002_parser_survives_random_input(
        bytes in proptest::collection::vec(any::<u8>(), 0..512),
        v in "[ -~]{0,24}",
        k in "[a-z0-9_.]{0,12}",
    ) {
        let _ = AppConfig::from_toml_str(&String::from_utf8_lossy(&bytes));
        let _ = AppConfig::from_toml_str(&format!("camera_preset = \"{}\"\n", v.replace(['"', '\\'], "")));
        let _ = AppConfig::from_toml_str(&format!(
            "[camera_overrides]\n\"{}\" = \"{}\"\n", k, v.replace(['"', '\\'], "")));
        let l = AppConfig::from_toml_str(&format!("camera_preset = {v}\n"));
        prop_assert!(CameraPreset::ALL.contains(&l.config.camera_preset));
    }
}

// ---- menu -------------------------------------------------------------------

fn camera_row_menu(path: &Path) -> MenuController {
    let (mut c, w) = MenuController::load(path);
    assert!(w.is_empty(), "{w:?}");
    c.apply(MenuInput::Toggle, 1, &mut |_| {});
    c.apply(MenuInput::ShowPanel(Panel::Display), 2, &mut |_| {});
    c
}

fn focus_row(c: &mut MenuController, row: SettingRow, ts: u64) {
    let pos = SettingRow::DISPLAY
        .iter()
        .position(|r| *r == row)
        .expect("row in Display");
    for k in 0..pos + 1 {
        c.apply(MenuInput::Down, ts + k as u64, &mut |_| {});
    }
    assert_eq!(c.menu().focused_setting(), Some(row));
}

/// REQ-CAM-002: the Display panel has a Camera row that visits all 14
/// presets in order, valued by label, and a last per-table row.
#[test]
fn req_cam_002_menu_camera_row_cycles_in_order() {
    let d = fresh_dir("menu_row");
    let mut c = camera_row_menu(&d.0.join("config.toml"));
    assert_eq!(
        SettingRow::DISPLAY.last(),
        Some(&SettingRow::TableCameraPreset)
    );
    assert!(SettingRow::DISPLAY.contains(&SettingRow::CameraPreset));
    assert_eq!(SettingRow::CameraPreset.label(), "Camera");
    assert_eq!(SettingRow::TableCameraPreset.label(), "Camera (this table)");
    focus_row(&mut c, SettingRow::CameraPreset, 10);
    assert_eq!(SettingRow::CameraPreset.value_text(c.config()), "Standard");
    #[allow(clippy::needless_range_loop)]
    for i in 1..14 {
        c.apply(MenuInput::Right, 100 + i as u64, &mut |_| {});
        assert_eq!(c.config().camera_preset, CameraPreset::ALL[i], "step {i}");
        assert_eq!(SettingRow::CameraPreset.value_text(c.config()), LABELS[i]);
    }
    for p in CameraPreset::ALL {
        assert_eq!(
            p.label(),
            LABELS[CameraPreset::ALL.iter().position(|q| *q == p).unwrap()]
        );
    }
}

/// REQ-CAM-002: a menu change saves `config.toml` and is returned once.
#[test]
fn req_cam_002_menu_change_persists_and_is_returned_once() {
    let d = fresh_dir("menu_save");
    let path = d.0.join("config.toml");
    let (mut c, _) = MenuController::load(&path);
    for (n, p) in CameraPreset::ALL.iter().enumerate() {
        if *p == CameraPreset::Standard {
            continue;
        }
        c.apply(
            MenuInput::Set(SettingChange::CameraPreset(*p)),
            10 + n as u64,
            &mut |_| {},
        );
        assert_eq!(c.config().camera_preset, *p);
        assert_eq!(AppConfig::load(&path).config.camera_preset, *p, "saved");
        assert_eq!(c.take_config_change().map(|c| c.camera_preset), Some(*p));
        assert!(c.take_config_change().is_none(), "returned once");
    }
    let (c2, w) = MenuController::load(&path);
    assert!(w.is_empty());
    assert_eq!(c2.config().camera_preset, CameraPreset::Cabinet);
}

/// REQ-CAM-002: the per-table row sets and clears an override for the
/// current table only, and does nothing without one.
#[test]
fn req_cam_002_menu_per_table_override() {
    let d = fresh_dir("menu_table");
    let path = d.0.join("config.toml");
    let (mut c, _) = MenuController::load(&path);
    let set = |c: &mut MenuController, v: Option<CameraPreset>, ts: u64| {
        c.apply(
            MenuInput::Set(SettingChange::TableCameraPreset(v)),
            ts,
            &mut |_| {},
        );
    };
    // No current table: no-op.
    set(&mut c, Some(CameraPreset::TopDown), 1);
    assert!(c.config().camera_overrides.is_empty());
    assert_eq!(c.config().camera_preset, CameraPreset::Standard);

    c.set_current_table(Some("one".to_string()));
    set(&mut c, Some(CameraPreset::TopDown), 2);
    assert_eq!(c.config().camera_for("one"), CameraPreset::TopDown);
    assert_eq!(c.config().camera_for("two"), CameraPreset::Standard);
    assert_eq!(c.config().camera_preset, CameraPreset::Standard);
    assert_eq!(
        AppConfig::load(&path).config.camera_overrides.get("one"),
        Some(&CameraPreset::TopDown)
    );
    assert!(c.take_config_change().is_some());

    c.set_current_table(Some("two".to_string()));
    set(&mut c, Some(CameraPreset::Cabinet), 3);
    assert_eq!(c.config().camera_overrides.len(), 2);
    set(&mut c, None, 4);
    assert_eq!(c.config().camera_overrides.len(), 1);
    assert_eq!(c.config().camera_for("one"), CameraPreset::TopDown);
    assert_eq!(c.config().camera_for("two"), CameraPreset::Standard);
    c.set_current_table(None);
    set(&mut c, None, 5);
    assert_eq!(
        c.config().camera_overrides.len(),
        1,
        "no table: clear is a no-op"
    );
    let on_disk = AppConfig::load(&path).config;
    assert_eq!(&on_disk, c.config());
}

/// REQ-CAM-002: the per-table row's choices walk "Global" then the presets,
/// applied through the focused row.
#[test]
fn req_cam_002_menu_table_row_walks_choices() {
    let d = fresh_dir("menu_table_row");
    let mut c = camera_row_menu(&d.0.join("config.toml"));
    c.set_current_table(Some("tbl".to_string()));
    focus_row(&mut c, SettingRow::TableCameraPreset, 10);
    assert!(c.config().camera_overrides.is_empty());
    for i in 0..14 {
        c.apply(MenuInput::Right, 100 + i as u64, &mut |_| {});
        assert_eq!(
            c.config().camera_for("tbl"),
            CameraPreset::ALL[i as usize],
            "choice {i}"
        );
        assert_eq!(
            c.config().camera_preset,
            CameraPreset::Standard,
            "global untouched"
        );
    }
    c.apply(MenuInput::Right, 200, &mut |_| {});
    assert!(
        c.config().camera_overrides.is_empty(),
        "wraps back to Global"
    );
}
