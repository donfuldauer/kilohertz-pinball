//! #520 KP-223 (Pause): Independent Tester spec tests for the Game panel
//! (brief item 7), written from the brief's API contract alone: the Game tab is
//! shown after the existing ones, has exactly three rows (pause on menu, pause
//! on focus loss, resume countdown) in that order, each row changes and
//! persists its `[game]` key, and the other panels are unchanged.
//!
//! GPU-free, no sleeping, no wall-clock assertions (R6).

use pin_app::ui::panels::visible_panels;
use pin_app::ui::{
    AppConfig, MenuController, MenuInput, MenuState, Panel, SettingChange, SettingRow,
};
use pin_core::{CabinetInput, InputEvent};
use std::path::{Path, PathBuf};

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("kp223_menu_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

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

/// Panel index by tab label.
fn go_to(m: &mut MenuState, label: &str) {
    for _ in 0..16 {
        if m.panel().label() == label {
            return;
        }
        m.apply(MenuInput::Right);
    }
    panic!("no panel {label}");
}

/// Gamepad walk: Down through a panel, the focus after each press and the
/// distinct focused setting rows in order.
fn walk(label: &str) -> (Vec<SettingRow>, Vec<usize>) {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    go_to(&mut m, label);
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

/// The Game tab is shown, after Tables, Display and Input, and no other tab
/// appeared besides Frame pacing (KP-238) and Graphics, which KP-237 (#534)
/// shows after it (registry order).
#[test]
fn game_tab_is_shown_after_the_existing_ones() {
    let labels: Vec<&str> = Panel::ALL.iter().map(|p| p.label()).collect();
    // KP-238 added the Frame pacing tab after Game.
    assert_eq!(
        labels,
        [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics"
        ]
    );
    let shown: Vec<&str> = visible_panels().map(|p| p.title()).collect();
    assert_eq!(shown, labels);
}

/// The Game panel has exactly three rows; pressing Down reaches each in order
/// and stops at the third.
#[test]
fn game_panel_has_exactly_three_rows_reached_in_order() {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    go_to(&mut m, "Game");
    assert_eq!(m.row_count(), 4, "the tab bar plus three setting rows");
    let (rows, focus) = walk("Game");
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[0] != rows[1] && rows[1] != rows[2] && rows[0] != rows[2]);
    assert_eq!(focus, vec![1, 2, 3, 3, 3, 3, 3]);
}

/// The other panels, their order and their rows are unchanged.
#[test]
fn other_panels_are_unchanged() {
    let (rows, focus) = walk("Display");
    assert_eq!(rows, DISPLAY_ORDER);
    assert_eq!(&focus[..15], &(1..=15).collect::<Vec<_>>()[..]);
    let (rows, focus) = walk("Input");
    assert_eq!(rows, INPUT_ORDER);
    assert_eq!(&focus[..14], &(1..=14).collect::<Vec<_>>()[..]);
    let (rows, _) = walk("Tables");
    assert!(rows.is_empty());
    // Tab order by Right from Tables, wrapping through Game, (KP-238)
    // Frame pacing and (KP-237 #534) Graphics.
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    let mut seen = vec![m.panel().label()];
    for _ in 0..6 {
        m.apply(MenuInput::Right);
        seen.push(m.panel().label());
    }
    assert_eq!(
        seen,
        [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics",
            "Tables"
        ]
    );
}

/// Stepping each row changes its config key and persists it to `config.toml`.
#[test]
fn stepping_each_row_changes_and_persists_its_key() {
    let d = scratch("persist");
    let path = d.join("config.toml");
    let (mut c, w) = MenuController::load(&path);
    assert!(w.is_empty(), "{w:?}");
    let mut sink = |_: InputEvent| panic!("nothing is held");
    c.toggle(1, &mut sink);
    for _ in 0..8 {
        if c.menu().panel().label() == "Game" {
            break;
        }
        c.apply(MenuInput::Right, 2, &mut sink);
    }
    assert_eq!(c.menu().panel().label(), "Game");
    assert!(!path.exists(), "navigation writes nothing");

    // Row 1: pause on menu (default true) toggles off.
    c.apply(MenuInput::Down, 3, &mut sink);
    assert_eq!(c.menu().focus(), 1);
    c.apply(MenuInput::Select, 4, &mut sink);
    assert!(!c.config().game.pause_on_menu);
    assert!(c.config().game.pause_on_focus_loss);
    assert_eq!(AppConfig::load(&path).config.game, c.config().game);
    assert!(!AppConfig::load(&path).config.game.pause_on_menu);

    // Row 2: pause on focus loss toggles off.
    c.apply(MenuInput::Down, 5, &mut sink);
    assert_eq!(c.menu().focus(), 2);
    c.apply(MenuInput::Select, 6, &mut sink);
    assert!(!c.config().game.pause_on_menu && !c.config().game.pause_on_focus_loss);
    let on_disk = AppConfig::load(&path).config.game;
    assert!(!on_disk.pause_on_menu && !on_disk.pause_on_focus_loss);

    // Row 3: resume countdown steps up to 3 and no further, and back down.
    c.apply(MenuInput::Down, 7, &mut sink);
    assert_eq!(c.menu().focus(), 3);
    assert_eq!(c.config().game.resume_countdown_s, 0);
    c.apply(MenuInput::Right, 8, &mut sink);
    assert_eq!(c.config().game.resume_countdown_s, 1);
    assert_eq!(AppConfig::load(&path).config.game.resume_countdown_s, 1);
    for t in 9..14 {
        c.apply(MenuInput::Right, t, &mut sink);
    }
    assert_eq!(c.config().game.resume_countdown_s, 3, "capped at 3");
    assert_eq!(AppConfig::load(&path).config.game.resume_countdown_s, 3);
    c.apply(MenuInput::Left, 20, &mut sink);
    assert_eq!(c.config().game.resume_countdown_s, 2);

    // A second controller starts with the saved settings and no warning.
    let (c2, w2) = MenuController::load(&path);
    assert!(w2.is_empty(), "{w2:?}");
    assert!(!c2.config().game.pause_on_menu && !c2.config().game.pause_on_focus_loss);
    assert_eq!(c2.config().game.resume_countdown_s, 2);
    let _ = std::fs::remove_dir_all(d);
}

/// Changing a Game row does not disturb another section.
#[test]
fn game_rows_only_touch_the_game_section() {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    go_to(&mut m, "Game");
    for _ in 0..3 {
        m.apply(MenuInput::Down);
        m.apply(MenuInput::Select);
    }
    let want = AppConfig {
        game: m.config().game.clone(),
        ..AppConfig::default()
    };
    assert_eq!(*m.config(), want);
    assert_ne!(*m.config(), AppConfig::default());
}

/// `CabinetInput` still has exactly eight members and none is a pause.
#[test]
fn cabinet_input_set_is_unchanged() {
    assert_eq!(CabinetInput::COUNT, 8);
    assert_eq!(CabinetInput::ALL.len(), 8);
    for i in CabinetInput::ALL {
        assert!(!format!("{i:?}").to_lowercase().contains("pause"));
    }
}

#[allow(dead_code)]
fn _uses(_: SettingChange) {}
