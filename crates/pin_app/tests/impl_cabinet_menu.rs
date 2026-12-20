//! #539 KP-242 Implementer tests of the Cabinet menu tab (requirement 8):
//! the tab is shown after Game, the gamepad reaches every row in a fixed
//! order, "Suggest layout" writes the expected keys for mocked displays,
//! every row edits its key, edits persist through the atomic save, and the
//! read-only text. GPU-free; no sleeping (R6).

use pin_app::orchestrator::CameraShare;
use pin_app::platform::DisplayTopologyManager;
use pin_app::ui::config::{CabinetConfig, DisplayMode};
use pin_app::ui::panels::{
    CabinetPanel, Panel as PanelTrait, REFERENCE_PLAYFIELD_M, cabinet_info_lines, panel_for,
    visible_panels,
};
use pin_app::ui::{
    AppConfig, MenuController, MenuInput, MenuState, Panel, SettingChange, SettingRow, UiCommand,
};
use pin_core::input::CabinetInput;
use pin_render::topology::{Rotation, SurfaceRole};
use std::path::{Path, PathBuf};

/// Three mocked displays: a 4K portrait playfield with its size, a
/// backglass and a score strip (`PIN_MOCK_DISPLAYS` format).
const MOCK: &str = "1080x1920+0+0/530x940,1280x1024+1080+0@60,1280x320+2360+0";

fn reports() -> Vec<pin_render::topology::DisplayReport> {
    DisplayTopologyManager::from_mock(MOCK).unwrap().reports()
}

fn cabinet_menu() -> MenuState {
    let mut m = MenuState::new(AppConfig::default());
    m.set_display_reports(reports());
    m.apply(MenuInput::Toggle);
    m.apply(MenuInput::ShowPanel(Panel::Cabinet));
    m.drain_commands();
    m
}

fn last_config(m: &mut MenuState) -> Option<AppConfig> {
    m.drain_commands().into_iter().rev().find_map(|c| match c {
        UiCommand::ConfigChanged(c) => Some(*c),
        _ => None,
    })
}

fn focus_row(m: &mut MenuState, row: SettingRow) {
    let k = SettingRow::CABINET.iter().position(|r| *r == row).unwrap();
    m.apply(MenuInput::FocusRow(k + 1));
    assert_eq!(m.focused_setting(), Some(row));
}

/// Requirement 8: the Cabinet tab is shown after Game, its panel is
/// visible and titled, and the cabinet flipper buttons reach it.
#[test]
fn impl_cabinet_tab_is_visible_after_game() {
    assert_eq!(Panel::ALL[4], Panel::Cabinet);
    assert_eq!(Panel::Game.next(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.next(), Panel::Tables);
    assert_eq!(Panel::Cabinet.label(), "Cabinet");
    assert!(CabinetPanel.visible());
    assert_eq!(panel_for(Panel::Cabinet).title(), "Cabinet");
    assert!(visible_panels().any(|p| p.title() == "Cabinet"));
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    for _ in 0..4 {
        m.route_cabinet(CabinetInput::RightUpper, true);
    }
    assert_eq!(m.panel(), Panel::Cabinet);
}

/// Requirement 8: pressing Down (right flipper) from the tab bar reaches
/// every row in `SettingRow::CABINET` order and stops at the last.
#[test]
fn impl_cabinet_gamepad_reaches_every_row_in_order() {
    let mut m = cabinet_menu();
    assert_eq!(m.row_count(), 1 + SettingRow::CABINET.len());
    assert_eq!(
        panel_for(Panel::Cabinet).nav_rows(&m),
        &SettingRow::CABINET[..]
    );
    let mut seen = Vec::new();
    for _ in 0..SettingRow::CABINET.len() + 3 {
        m.route_cabinet(CabinetInput::RightFlipper, true);
        seen.push(m.focused_setting().unwrap());
    }
    assert_eq!(&seen[..SettingRow::CABINET.len()], &SettingRow::CABINET[..]);
    assert!(
        seen[SettingRow::CABINET.len()..]
            .iter()
            .all(|r| *r == SettingRow::CabinetEyeZ)
    );
    assert_eq!(
        SettingRow::CABINET[..4],
        [
            SettingRow::CabinetSuggest,
            SettingRow::CabinetLayout,
            SettingRow::DisplayMode,
            SettingRow::PlayfieldDisplay
        ]
    );
    for r in SettingRow::CABINET {
        assert!(!r.label().is_empty());
    }
}

/// Requirement 8: "Suggest layout" (Select with the gamepad) writes the
/// mode, the monitor keys, the layout and the default transforms.
#[test]
fn impl_cabinet_suggest_layout_writes_keys() {
    let mut m = cabinet_menu();
    m.route_cabinet(CabinetInput::RightFlipper, true);
    assert_eq!(m.focused_setting(), Some(SettingRow::CabinetSuggest));
    m.route_cabinet(CabinetInput::Start, true);
    let c = last_config(&mut m).expect("config changed");
    assert_eq!(c.display_mode, DisplayMode::Multi);
    assert_eq!(c.playfield_display, 0);
    assert_eq!(c.backglass_display, Some(1));
    assert_eq!(c.score_display_monitor, Some(2));
    assert_eq!(c.cabinet.layout, "cabinet3_portrait");
    assert_eq!(c.cabinet.playfield_rotation, 0);
    assert!(
        m.notice()
            .unwrap()
            .contains("3 screens, portrait playfield")
    );
    // Without displays: a notice and no change.
    let mut empty = MenuState::new(AppConfig::default());
    empty.apply(MenuInput::Toggle);
    empty.apply(MenuInput::Set(SettingChange::CabinetSuggest));
    assert_eq!(last_config(&mut empty), None);
    assert_eq!(empty.notice(), Some("no displays reported"));
}

/// Requirement 8: each choice row cycles its key both ways; mirrors
/// toggle; the layout preset sets the transforms.
#[test]
fn impl_cabinet_choice_rows_edit_their_keys() {
    let mut m = cabinet_menu();
    for (row, role) in [
        (SettingRow::CabinetPlayfieldRotation, SurfaceRole::Playfield),
        (SettingRow::CabinetBackglassRotation, SurfaceRole::Backglass),
        (SettingRow::CabinetScoreRotation, SurfaceRole::Score),
    ] {
        focus_row(&mut m, row);
        let mut got = Vec::new();
        for _ in 0..4 {
            m.apply(MenuInput::Select);
            got.push(m.config().cabinet.rotation(role).degrees());
        }
        assert_eq!(got, [90, 180, 270, 0], "{row:?}");
        m.apply(MenuInput::Left);
        assert_eq!(m.config().cabinet.rotation(role), Rotation::Deg270);
        assert_eq!(m.setting_text(row), "270°");
    }
    for (row, role) in [
        (SettingRow::CabinetPlayfieldMirror, SurfaceRole::Playfield),
        (SettingRow::CabinetBackglassMirror, SurfaceRole::Backglass),
        (SettingRow::CabinetScoreMirror, SurfaceRole::Score),
    ] {
        focus_row(&mut m, row);
        m.apply(MenuInput::Select);
        assert!(m.config().cabinet.mirror(role));
        assert_eq!(m.setting_text(row), "On");
        m.apply(MenuInput::Right);
        assert!(!m.config().cabinet.mirror(role));
    }
    focus_row(&mut m, SettingRow::CabinetLayout);
    let mut ids = Vec::new();
    for _ in 0..6 {
        m.apply(MenuInput::Right);
        ids.push(m.config().cabinet.layout.clone());
    }
    assert_eq!(
        ids,
        [
            "single",
            "cabinet2_landscape",
            "cabinet2_portrait",
            "cabinet3_landscape",
            "cabinet3_portrait",
            "custom"
        ]
    );
    m.apply(MenuInput::Left);
    assert_eq!(m.config().cabinet.layout, "cabinet3_portrait");
    assert_eq!(
        m.setting_text(SettingRow::CabinetLayout),
        "3 screens, portrait playfield"
    );
    // The preset reset the transforms; invalid direct edits are ignored.
    assert_eq!(m.config().cabinet.score_rotation, 0);
    m.apply(MenuInput::Set(SettingChange::CabinetRotation(
        SurfaceRole::Score,
        270,
    )));
    m.apply(MenuInput::Set(SettingChange::CabinetRotation(
        SurfaceRole::Score,
        45,
    )));
    assert_eq!(m.config().cabinet.score_rotation, 270);
}

/// Requirement 8: the panel size rows step from "reported / auto-fit" to
/// the reported size and back; the eye rows step 0.01 m and clamp.
#[test]
fn impl_cabinet_numeric_rows() {
    let mut m = cabinet_menu();
    assert_eq!(m.reported_playfield_mm(), Some([530.0, 940.0]));
    focus_row(&mut m, SettingRow::CabinetPanelWidth);
    assert_eq!(
        m.setting_text(SettingRow::CabinetPanelWidth),
        "Reported / auto-fit"
    );
    m.apply(MenuInput::Right);
    assert_eq!(m.config().cabinet.panel_width_mm, 530.0);
    m.apply(MenuInput::Right);
    assert_eq!(m.config().cabinet.panel_width_mm, 535.0);
    assert_eq!(m.setting_text(SettingRow::CabinetPanelWidth), "535 mm");
    focus_row(&mut m, SettingRow::CabinetPanelHeight);
    m.apply(MenuInput::Right);
    assert_eq!(m.config().cabinet.panel_height_mm, 940.0);
    m.apply(MenuInput::Set(SettingChange::CabinetPanelHeight(50.0)));
    m.apply(MenuInput::Left);
    assert_eq!(m.config().cabinet.panel_height_mm, 0.0, "below 50 mm is 0");
    m.apply(MenuInput::Set(SettingChange::CabinetPanelWidth(9999.0)));
    assert_eq!(m.config().cabinet.panel_width_mm, 5000.0);
    m.apply(MenuInput::Set(SettingChange::CabinetPanelWidth(f32::NAN)));
    assert_eq!(m.config().cabinet.panel_width_mm, 0.0);
    // Without a reported size, up from 0 goes to the smallest size.
    let mut bare = MenuState::new(AppConfig::default());
    bare.apply(MenuInput::Toggle);
    bare.apply(MenuInput::ShowPanel(Panel::Cabinet));
    focus_row(&mut bare, SettingRow::CabinetPanelWidth);
    bare.apply(MenuInput::Right);
    assert_eq!(bare.config().cabinet.panel_width_mm, 50.0);

    for (row, get) in [
        (SettingRow::CabinetEyeX, 0usize),
        (SettingRow::CabinetEyeY, 1),
        (SettingRow::CabinetEyeZ, 2),
    ] {
        focus_row(&mut m, row);
        let eye = |m: &MenuState| {
            let c = &m.config().cabinet;
            [c.eye_x_m, c.eye_y_m, c.eye_z_m][get]
        };
        let before = eye(&m);
        m.apply(MenuInput::Right);
        assert!((eye(&m) - before - 0.01).abs() < 1e-5, "{row:?}");
        m.apply(MenuInput::Left);
        assert!((eye(&m) - before).abs() < 1e-5, "{row:?}");
        assert!(m.setting_text(row).ends_with(" m"));
    }
    m.apply(MenuInput::Set(SettingChange::CabinetEyeZ(0.0)));
    assert_eq!(m.config().cabinet.eye_z_m, 0.05);
    m.apply(MenuInput::Set(SettingChange::CabinetEyeX(-50.0)));
    assert_eq!(m.config().cabinet.eye_x_m, -10.0);
    m.apply(MenuInput::Set(SettingChange::CabinetEyeY(f32::INFINITY)));
    assert_eq!(m.config().cabinet.eye_y_m, CabinetConfig::default().eye_y_m);
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("impl_cabinet_menu_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Requirement 8: edits persist through the controller's atomic save and
/// are handed on live (the change is kept for the app, which passes it to
/// the render thread's camera share).
#[test]
fn impl_cabinet_edits_persist_and_apply_live() {
    let dir = scratch("persist");
    let path = dir.join("config.toml");
    let (mut c, _) = MenuController::load(&path);
    c.set_display_reports(reports());
    assert_eq!(c.reported_playfield_mm(), Some([530.0, 940.0]));
    c.toggle(1, &mut |_| {});
    c.apply(
        MenuInput::Set(SettingChange::CabinetSuggest),
        2,
        &mut |_| {},
    );
    c.apply(
        MenuInput::Set(SettingChange::CabinetRotation(SurfaceRole::Backglass, 180)),
        3,
        &mut |_| {},
    );
    c.apply(
        MenuInput::Set(SettingChange::CabinetMirror(SurfaceRole::Score, true)),
        4,
        &mut |_| {},
    );
    let saved = AppConfig::load(&path).config;
    assert_eq!(saved.display_mode, DisplayMode::Multi);
    assert_eq!(saved.cabinet.layout, "cabinet3_portrait");
    assert_eq!(saved.cabinet.backglass_rotation, 180);
    assert!(saved.cabinet.score_mirror);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[cabinet]"), "{text}");
    let live = c.take_config_change().expect("change kept for the app");
    assert_eq!(live.cabinet, saved.cabinet);
    // The render thread's share takes it (latest wins).
    let share = CameraShare::new();
    share.set_cabinet(&live.cabinet, c.reported_playfield_mm());
    let (got, reported) = share.take_cabinet().unwrap();
    assert_eq!(got.backglass_rotation, 180);
    assert_eq!(reported, Some([530.0, 940.0]));
    assert!(share.take_cabinet().is_none());
    let _ = std::fs::remove_dir_all(dir);
}

/// Requirement 8: the read-only text lists the displays with their
/// reported sizes, the suggestion, the panel size in use and the crop of a
/// standard playfield at 1:1.
#[test]
fn impl_cabinet_info_text() {
    let mut m = cabinet_menu();
    let lines = cabinet_info_lines(&m);
    assert!(
        lines
            .iter()
            .any(|l| l == "Monitor 1: 1080 x 1920 at (0, 0), 530 x 940 mm reported"),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Monitor 2: 1280 x 1024 at (1080, 0), size not reported"))
    );
    assert!(
        lines
            .iter()
            .any(|l| l == "Suggested: 3 screens, portrait playfield")
    );
    assert!(
        lines
            .iter()
            .any(|l| l == "True scale: playfield panel 530 x 940 mm (reported)")
    );
    // 0.53 x 0.94 m portrait panel: the 1067 mm playfield is 127 mm too
    // long; 521 mm wide fits.
    let crop = lines
        .iter()
        .find(|l| l.contains("cropped"))
        .expect("crop line");
    assert!(crop.contains("0 mm across and 127 mm up"), "{crop}");
    assert_eq!(REFERENCE_PLAYFIELD_M, [0.5207, 1.0668]);
    m.apply(MenuInput::Set(SettingChange::CabinetPanelWidth(1000.0)));
    m.apply(MenuInput::Set(SettingChange::CabinetPanelHeight(1200.0)));
    let lines = cabinet_info_lines(&m);
    assert!(lines.iter().any(|l| l.contains("(entered)")));
    let empty = MenuState::new(AppConfig::default());
    let lines = cabinet_info_lines(&empty);
    assert_eq!(lines[0], "No displays reported");
    assert!(lines.iter().any(|l| l.contains("fits the playfield")));
}
