//! #539 KP-242 Implementer tests of the Cabinet menu tab (requirement 8):
//! the tab is shown after Graphics, the gamepad reaches every row in a fixed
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
    AppConfig, InputRoute, MenuController, MenuInput, MenuState, Panel, SettingChange, SettingRow,
    UiCommand,
};
use pin_core::input::{CabinetInput, InputEvent};
use pin_render::topology::{Rect, RoleTransform, Rotation, SurfaceRole};
use proptest::{prop_assert_eq, proptest};
use std::path::{Path, PathBuf};

/// Three mocked displays: a portrait playfield with its size, a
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

// Each key tap in the windowed run generates both edges. A release must
// stay in the menu without navigating a second time.
fn tap(m: &mut MenuState, input: CabinetInput) {
    assert_eq!(m.route_cabinet(input, true), InputRoute::Menu);
    let after = (m.panel(), m.focus(), m.focused_setting());
    assert_eq!(m.route_cabinet(input, false), InputRoute::Menu);
    assert_eq!((m.panel(), m.focus(), m.focused_setting()), after);
}

/// KP-242: reproduce the windowed encoder sequence, starting on Tables.
/// Check each tab, both Down presses and the reverse wrap independently.
#[test]
fn impl_cabinet_tab_is_visible_after_graphics() {
    assert_eq!(Panel::COUNT, 7);
    assert_eq!(Panel::ALL[6], Panel::Cabinet);
    assert_eq!(Panel::Game.next(), Panel::Pacing);
    assert_eq!(Panel::Pacing.next(), Panel::Graphics);
    assert_eq!(Panel::Graphics.next(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.next(), Panel::Tables);
    assert_eq!(Panel::Tables.prev(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.prev(), Panel::Graphics);
    assert_eq!(Panel::Cabinet.label(), "Cabinet");
    assert!(CabinetPanel.visible());
    assert_eq!(panel_for(Panel::Cabinet).title(), "Cabinet");
    assert_eq!(
        visible_panels().map(|p| p.title()).collect::<Vec<_>>(),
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
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    assert_eq!((m.panel(), m.focus()), (Panel::Tables, 0));
    for panel in [
        Panel::Display,
        Panel::Input,
        Panel::Game,
        Panel::Pacing,
        Panel::Graphics,
        Panel::Cabinet,
    ] {
        tap(&mut m, CabinetInput::RightUpper);
        assert_eq!((m.panel(), m.focus()), (panel, 0));
        assert_eq!(m.focused_setting(), None);
    }
    for (focus, row) in [
        (1, SettingRow::CabinetSuggest),
        (2, SettingRow::CabinetLayout),
    ] {
        tap(&mut m, CabinetInput::RightFlipper);
        assert_eq!((m.panel(), m.focus()), (Panel::Cabinet, focus));
        assert_eq!(m.focused_setting(), Some(row));
    }
    tap(&mut m, CabinetInput::Action);
    assert_eq!((m.panel(), m.focus()), (Panel::Cabinet, 0));
    tap(&mut m, CabinetInput::RightUpper);
    assert_eq!((m.panel(), m.focus()), (Panel::Tables, 0));
    for panel in [
        Panel::Cabinet,
        Panel::Graphics,
        Panel::Pacing,
        Panel::Game,
        Panel::Input,
        Panel::Display,
        Panel::Tables,
    ] {
        tap(&mut m, CabinetInput::LeftUpper);
        assert_eq!((m.panel(), m.focus()), (panel, 0));
    }
    assert_eq!(m.drain_commands(), [UiCommand::MenuOpened]);
}

/// Requirement 8: pressing Down (right flipper) from the tab bar reaches
/// every row in `SettingRow::CABINET` order and stops at the last.
#[test]
fn impl_cabinet_gamepad_reaches_every_row_in_order() {
    let mut m = cabinet_menu();
    let expected = [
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackEnabled,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(1),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(2),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(3),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(4),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(5),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(6),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(7),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(8),
    ];
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (count, total, last) = (26, 27, SettingRow::FeedbackOutput(8));
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let (count, total, last) = (17, 18, SettingRow::CabinetEyeZ);
    assert_eq!(SettingRow::CABINET, expected);
    assert_eq!(m.row_count(), total);
    assert_eq!(panel_for(Panel::Cabinet).row_count(&m), count);
    assert_eq!(
        panel_for(Panel::Cabinet).nav_rows(&m),
        &SettingRow::CABINET[..]
    );
    let mut seen = Vec::new();
    // #542 D2. Keep three extra Down presses beyond the platform endpoint.
    for _ in 0..count + 3 {
        tap(&mut m, CabinetInput::RightFlipper);
        seen.push(m.focused_setting().unwrap());
    }
    assert_eq!(seen[..count], expected);
    assert!(seen[count..].iter().all(|r| *r == last));
    for row in expected.iter().rev() {
        assert_eq!(m.focused_setting(), Some(*row));
        tap(&mut m, CabinetInput::LeftFlipper);
    }
    assert_eq!(m.focus(), 0);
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
    tap(&mut m, CabinetInput::RightFlipper);
    assert_eq!(m.focused_setting(), Some(SettingRow::CabinetSuggest));
    tap(&mut m, CabinetInput::Start);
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

/// KP-242: all three monitor rows offer the connected IDs, including
/// sparse reports, and an optional secondary role can return to PiP.
/// Choosing a preset must keep the player's monitor assignments.
#[test]
fn impl_cabinet_assigns_reported_monitors_by_id() {
    let mut m = cabinet_menu();
    let mut displays = reports();
    for (report, id) in displays.iter_mut().zip([7, 4, 2]) {
        report.info.index = id;
    }
    displays.push(displays[0]);
    m.set_display_reports(displays);
    assert_eq!(m.display_count(), 3);
    focus_row(&mut m, SettingRow::DisplayMode);
    tap(&mut m, CabinetInput::RightUpper);
    assert_eq!(m.config().display_mode, DisplayMode::Multi);
    focus_row(&mut m, SettingRow::PlayfieldDisplay);
    for id in [7, 4, 2, 7] {
        tap(&mut m, CabinetInput::RightUpper);
        assert_eq!(m.config().playfield_display, id);
    }
    assert_eq!(m.reported_playfield_mm(), Some([530.0, 940.0]));
    for row in [
        SettingRow::BackglassDisplay,
        SettingRow::ScoreDisplayMonitor,
    ] {
        focus_row(&mut m, row);
        m.apply(MenuInput::Set(if row == SettingRow::BackglassDisplay {
            SettingChange::BackglassDisplay(None)
        } else {
            SettingChange::ScoreDisplayMonitor(None)
        }));
        for id in [Some(7), Some(4), Some(2), None] {
            tap(&mut m, CabinetInput::RightUpper);
            let cfg = m.config();
            let chosen = if row == SettingRow::BackglassDisplay {
                cfg.backglass_display
            } else {
                cfg.score_display_monitor
            };
            assert_eq!(chosen, id, "{row:?}");
        }
        tap(&mut m, CabinetInput::LeftUpper);
        if row == SettingRow::BackglassDisplay {
            tap(&mut m, CabinetInput::LeftUpper);
        }
    }
    focus_row(&mut m, SettingRow::CabinetLayout);
    tap(&mut m, CabinetInput::RightUpper);
    tap(&mut m, CabinetInput::RightUpper);
    let cfg = m.config();
    assert_eq!(cfg.cabinet.layout, "cabinet2_landscape");
    assert_eq!(cfg.cabinet.playfield_rotation, 90);
    assert_eq!(cfg.playfield_display, 7);
    assert_eq!(cfg.backglass_display, Some(4));
    assert_eq!(cfg.score_display_monitor, Some(2));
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

fn expected_menu_mm(mm: f32) -> f32 {
    if !mm.is_finite() || mm < 50.0 {
        return 0.0;
    }
    // Add half in f64 so the f32 just below a tie stays below it.
    (f64::from(mm.min(5000.0)) + 0.5).floor() as f32
}

proptest! {
    #[test]
    fn impl_cabinet_menu_rounds_each_panel_dimension(
        width in -100.0f32..=5200.0,
        height in -100.0f32..=5200.0,
    ) {
        let mut menu = cabinet_menu();
        let stored = |m: &MenuState| {
            let c = &m.config().cabinet;
            [c.panel_width_mm, c.panel_height_mm]
        };
        let probes = [
            f32::MIN, 0.0, 49.5, 50.0f32.next_down(), 50.0, 50.0f32.next_up(),
            50.5f32.next_down(), 50.5, 50.5f32.next_up(),
            4999.5f32.next_down(), 4999.5, 4999.5f32.next_up(),
            5000.0f32.next_down(), 5000.0, 5000.0f32.next_up(), f32::MAX,
            f32::NAN, f32::NEG_INFINITY, f32::INFINITY,
        ];
        // Probe each side from a nonzero value so ignoring an edit cannot mimic auto.
        let edges = probes.into_iter().flat_map(|v| [[530.0, 940.0], [v, 940.0], [530.0, v]]);
        for [w, h] in [[width, height]].into_iter().chain(edges) {
            let old_height = stored(&menu)[1];
            menu.apply(MenuInput::Set(SettingChange::CabinetPanelWidth(w)));
            prop_assert_eq!(stored(&menu), [expected_menu_mm(w), old_height], "width {}", w);
            menu.apply(MenuInput::Set(SettingChange::CabinetPanelHeight(h)));
            prop_assert_eq!(stored(&menu), [expected_menu_mm(w), expected_menu_mm(h)], "height {}", h);
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("impl_cabinet_menu_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// KP-242: accept a suggestion via the controller. Physically larger but
/// lower-resolution monitor 2 wins. Repositioning monitor 1 only moves its
/// window. Reopening the file must retain assignments and all transforms.
#[test]
fn impl_cabinet_suggestion_tracks_the_arrangement_across_reload() {
    let dir = scratch("arrangement");
    let path = dir.join("config.toml");
    let (mut c, warnings) = MenuController::load(&path);
    assert!(warnings.is_empty());
    let stacked = DisplayTopologyManager::from_mock(
        "3840x2160+0-2160/500x300,1920x1080+0+0/960x540,1280x320-1280+0/300x75",
    )
    .unwrap();
    c.set_display_reports(stacked.reports());
    assert_eq!(c.saves(), 0);
    assert_eq!(c.config().display_mode, DisplayMode::Single);
    let mut sent = Vec::new();
    c.toggle(1, &mut |ev| sent.push(ev));
    let mut ts = 1;
    for input in [
        CabinetInput::LeftUpper,
        CabinetInput::RightFlipper,
        CabinetInput::Start,
    ] {
        for pressed in [true, false] {
            ts += 1;
            c.route(InputEvent::button(ts, input, pressed), &mut |ev| {
                sent.push(ev)
            });
        }
    }
    assert!(sent.is_empty());
    assert_eq!(c.menu().panel(), Panel::Cabinet);
    assert_eq!(c.menu().focused_setting(), Some(SettingRow::CabinetSuggest));
    assert_eq!(c.saves(), 1);
    assert!(c.last_save_error().is_none());
    let live = c.take_config_change().unwrap();
    assert_eq!(live.display_mode, DisplayMode::Multi);
    assert_eq!(live.cabinet.layout, "cabinet3_landscape");
    assert_eq!(live.playfield_display, 1);
    assert_eq!(live.backglass_display, Some(0));
    assert_eq!(live.score_display_monitor, Some(2));
    assert_eq!(c.reported_playfield_mm(), Some([960.0, 540.0]));
    let (mut reloaded, warnings) = MenuController::load(&path);
    assert!(warnings.is_empty());
    assert_eq!(reloaded.config(), &live);
    let beside = DisplayTopologyManager::from_mock(
        "3840x2160+1920+0/500x300,1920x1080+0+0/960x540,1280x320-1280+0/300x75",
    )
    .unwrap();
    for (manager, backglass) in [
        (stacked, Rect::new(0, -2160, 3840, 2160)),
        (beside, Rect::new(1920, 0, 3840, 2160)),
    ] {
        reloaded.set_display_reports(manager.reports());
        let suggestion = reloaded.menu().suggested_layout().unwrap();
        assert_eq!(suggestion.preset.id, "cabinet3_landscape");
        assert_eq!(suggestion.display_of(SurfaceRole::Playfield), Some(1));
        assert_eq!(suggestion.display_of(SurfaceRole::Backglass), Some(0));
        assert_eq!(suggestion.display_of(SurfaceRole::Score), Some(2));
        let plan = CabinetConfig::plan(reloaded.config(), manager.displays()).unwrap();
        let windows: Vec<_> = plan
            .windows
            .iter()
            .map(|w| (w.primary_role().unwrap(), w.display, w.bounds, w.transform))
            .collect();
        assert_eq!(
            windows,
            [
                (
                    SurfaceRole::Playfield,
                    1,
                    Rect::new(0, 0, 1920, 1080),
                    RoleTransform {
                        rotation: Rotation::Deg90,
                        mirror: false
                    }
                ),
                (SurfaceRole::Backglass, 0, backglass, RoleTransform::NONE),
                (
                    SurfaceRole::Score,
                    2,
                    Rect::new(-1280, 0, 1280, 320),
                    RoleTransform::NONE
                )
            ]
        );
    }
    // With missing physical sizes, the larger pixel count wins. Reporting
    // another layout does not change the player's active choice or save.
    reloaded.set_display_reports(reports());
    let suggestion = reloaded.menu().suggested_layout().unwrap();
    assert_eq!(suggestion.preset.id, "cabinet3_portrait");
    assert_eq!(suggestion.display_of(SurfaceRole::Playfield), Some(0));
    assert_eq!(reloaded.config(), &live);
    assert!(reloaded.take_config_change().is_none());
    assert_eq!(reloaded.saves(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

/// KP-242: a saved table override still wins over the cabinet default.
/// Neither the calibrated nor the manual view enters the desktop cycle.
#[test]
fn impl_cabinet_table_override_survives_restart() {
    use pin_app::orchestrator::CameraPreset as View;
    use pin_app::ui::CameraPreset;
    assert_eq!(View::DESKTOP.len(), 12);
    assert!(!View::DESKTOP.contains(&View::Cabinet));
    assert!(!View::DESKTOP.contains(&View::Custom));
    let dir = scratch("override");
    let path = dir.join("config.toml");
    let (mut menu, _) = MenuController::load(&path);
    menu.set_display_reports(reports());
    menu.set_current_table(Some("one".into()));
    menu.toggle(1, &mut |_| {});
    menu.apply(
        MenuInput::Set(SettingChange::CabinetSuggest),
        2,
        &mut |_| {},
    );
    menu.apply(
        MenuInput::Set(SettingChange::TableCameraPreset(Some(
            CameraPreset::TopDown,
        ))),
        3,
        &mut |_| {},
    );
    let (mut loaded, warnings) = MenuController::load(&path);
    assert!(warnings.is_empty());
    assert_eq!(loaded.config().display_mode, DisplayMode::Multi);
    for (id, expected) in [
        ("one", CameraPreset::TopDown),
        ("two", CameraPreset::Cabinet),
    ] {
        loaded.set_current_table(Some(id.into()));
        let effective = CabinetConfig::effective_camera_preset(
            loaded.config().display_mode,
            loaded.effective_camera(),
        );
        assert_eq!(effective, expected);
    }
    let _ = std::fs::remove_dir_all(dir);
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
