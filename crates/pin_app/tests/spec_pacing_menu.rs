//! #535 KP-238 (Frame pacing): Independent Tester spec tests for the "Frame
//! pacing" menu tab (brief requirement 4, INTERFACE 4), written from the
//! brief alone through the public `MenuState` / `MenuInput` API: a visible
//! tab after the existing ones (`Panel::Pacing`), rows VSync, Variable
//! refresh rate, Frame limit and FPS counter reached in that order by the
//! gamepad, each change live in `config().display_pacing` and persisted.
//!
//! Rows are found by their labels (`SettingRow::label`), which must start
//! with the row names the brief gives.
//!
//! GPU-free, no sleeping, no wall clock (R5, R6).

use pin_app::ui::config::{FRAME_LIMIT_PRESETS_HZ, VsyncMode};
use pin_app::ui::panels::visible_panels;
use pin_app::ui::{AppConfig, MenuController, MenuInput, MenuState, Panel, SettingRow};
use pin_core::InputEvent;
use std::path::{Path, PathBuf};

const TAB: &str = "Frame pacing";
const ROW_NAMES: [&str; 4] = [
    "VSync",
    "Variable refresh rate",
    "Frame limit",
    "FPS counter",
];

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("spec_pacing_menu_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn go_to(m: &mut MenuState, label: &str) {
    for _ in 0..16 {
        if m.panel().label() == label {
            return;
        }
        m.apply(MenuInput::Right);
    }
    panic!("no panel {label}");
}

/// An open menu on the Frame pacing tab with the focus on row `name`.
fn on_row(config: AppConfig, name: &str) -> MenuState {
    let mut m = MenuState::new(config);
    m.apply(MenuInput::Toggle);
    go_to(&mut m, TAB);
    for _ in 0..8 {
        if m.focused_setting()
            .is_some_and(|r| r.label().starts_with(name))
        {
            return m;
        }
        m.apply(MenuInput::Down);
    }
    panic!("no row {name} on the {TAB} tab");
}

/// Requirement 4: the "Frame pacing" tab is shown after the existing tabs
/// (right after Game; the Graphics tab of #534 KP-237 follows it), it is
/// `Panel::Pacing`, and the hidden panels stay hidden.
#[test]
fn pacing_tab_is_shown_after_the_existing_ones() {
    let labels: Vec<&str> = Panel::ALL.iter().map(|p| p.label()).collect();
    assert_eq!(
        labels,
        [
            "Tables", "Display", "Input", "Game", TAB, "Graphics", "Cabinet"
        ]
    );
    assert_eq!(Panel::Pacing.label(), TAB);
    assert_eq!(Panel::ALL[4], Panel::Pacing);
    assert_eq!(Panel::Game.next(), Panel::Pacing);
    let shown: Vec<&str> = visible_panels().map(|p| p.title()).collect();
    assert_eq!(shown, labels);
    assert_eq!(Panel::ALL[5], Panel::Graphics);
    assert_eq!(Panel::ALL[6], Panel::Cabinet);
    for hidden in ["Physics", "Audio", "Controls"] {
        assert!(!shown.contains(&hidden), "{hidden} is shown: {shown:?}");
    }
    // Tab order by Right from Tables wraps through the new tab.
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    let mut seen = vec![m.panel().label()];
    for _ in 0..7 {
        m.apply(MenuInput::Right);
        assert_eq!(m.focus(), 0);
        seen.push(m.panel().label());
    }
    assert_eq!(
        seen,
        [
            "Tables", "Display", "Input", "Game", TAB, "Graphics", "Cabinet", "Tables"
        ]
    );
    // Left from Tables reaches Frame pacing third, through Cabinet and Graphics.
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    for expected in [
        Panel::Cabinet,
        Panel::Graphics,
        Panel::Pacing,
        Panel::Game,
        Panel::Input,
        Panel::Display,
        Panel::Tables,
    ] {
        m.apply(MenuInput::Left);
        assert_eq!(m.panel(), expected);
        assert_eq!(m.focus(), 0);
    }
}

/// Requirement 4 (gamepad): Down from the tab bar reaches every row exactly
/// once, in the order VSync, Variable refresh rate, Frame limit, FPS
/// counter, and stops at the last; Up walks back to the tab bar.
#[test]
fn gamepad_reaches_every_row_once_in_order() {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    go_to(&mut m, TAB);
    assert_eq!(m.focus(), 0, "the tab bar has the focus after a switch");
    assert_eq!(m.row_count(), 5, "the tab bar plus four rows");
    let mut rows: Vec<SettingRow> = Vec::new();
    let mut focus = Vec::new();
    for _ in 0..7 {
        m.apply(MenuInput::Down);
        focus.push(m.focus());
        if let Some(r) = m.focused_setting()
            && rows.last() != Some(&r)
        {
            rows.push(r);
        }
    }
    assert_eq!(focus, [1, 2, 3, 4, 4, 4, 4]);
    assert_eq!(rows.len(), 4, "{rows:?}");
    for (r, name) in rows.iter().zip(ROW_NAMES) {
        assert!(
            r.label().starts_with(name),
            "{:?} labelled {:?}, want {name}",
            r,
            r.label()
        );
    }
    for i in 0..4 {
        for j in 0..i {
            assert_ne!(rows[i], rows[j]);
        }
    }
    for want in [3, 2, 1, 0, 0] {
        m.apply(MenuInput::Up);
        assert_eq!(m.focus(), want);
    }
}

/// Requirement 4: the VSync row steps On -> Off -> Adaptive with Right and
/// back with Left, live in `config().display_pacing`.
#[test]
fn vsync_row_steps() {
    let mut m = on_row(AppConfig::default(), "VSync");
    assert_eq!(m.config().display_pacing.vsync, VsyncMode::On);
    m.apply(MenuInput::Right);
    assert_eq!(m.config().display_pacing.vsync, VsyncMode::Off);
    m.apply(MenuInput::Right);
    assert_eq!(m.config().display_pacing.vsync, VsyncMode::Adaptive);
    m.apply(MenuInput::Left);
    assert_eq!(m.config().display_pacing.vsync, VsyncMode::Off);
    m.apply(MenuInput::Left);
    assert_eq!(m.config().display_pacing.vsync, VsyncMode::On);
    // Only the vsync key changed.
    let p = &m.config().display_pacing;
    assert!(!p.vrr && !p.show_fps && p.frame_limit_hz == 0);
}

/// Requirement 4: the VRR and FPS counter rows toggle with Select, live.
#[test]
fn vrr_and_fps_rows_toggle() {
    let mut m = on_row(AppConfig::default(), "Variable refresh rate");
    m.apply(MenuInput::Select);
    assert!(m.config().display_pacing.vrr);
    m.apply(MenuInput::Select);
    assert!(!m.config().display_pacing.vrr);
    m.apply(MenuInput::Select);
    assert!(m.config().display_pacing.vrr);
    assert!(!m.config().display_pacing.show_fps);

    let mut m = on_row(AppConfig::default(), "FPS counter");
    m.apply(MenuInput::Select);
    assert!(m.config().display_pacing.show_fps);
    assert!(!m.config().display_pacing.vrr);
    m.apply(MenuInput::Select);
    assert!(!m.config().display_pacing.show_fps);
}

/// Requirement 4: the Frame limit row steps Off, 30, 60, 90, 120, 144, 165,
/// 240, then Custom in steps of 5 up to 500 (clamped); Left walks back down
/// to Off (clamped); every value is 0 or in 30..=500.
#[test]
fn frame_limit_row_steps() {
    let mut m = on_row(AppConfig::default(), "Frame limit");
    assert_eq!(m.config().display_pacing.frame_limit_hz, 0);
    let mut seen = vec![0];
    for _ in 0..FRAME_LIMIT_PRESETS_HZ.len() {
        m.apply(MenuInput::Right);
        seen.push(m.config().display_pacing.frame_limit_hz);
    }
    assert_eq!(seen, [0, 30, 60, 90, 120, 144, 165, 240]);
    // Custom: past 240, steps of 5 to 500.
    m.apply(MenuInput::Right);
    let first_custom = m.config().display_pacing.frame_limit_hz;
    assert!(
        first_custom > 240 && first_custom <= 500 && first_custom.is_multiple_of(5),
        "first custom value {first_custom}"
    );
    let mut prev = first_custom;
    for _ in 0..100 {
        m.apply(MenuInput::Right);
        let hz = m.config().display_pacing.frame_limit_hz;
        if prev < 500 {
            assert_eq!(hz, prev + 5, "custom steps of 5");
        } else {
            assert_eq!(hz, 500, "clamped at 500");
        }
        prev = hz;
    }
    assert_eq!(prev, 500);
    // Left from 500 walks down monotonically to Off and stays there.
    let mut values = vec![500];
    for _ in 0..200 {
        m.apply(MenuInput::Left);
        let hz = m.config().display_pacing.frame_limit_hz;
        assert!(hz == 0 || (30..=500).contains(&hz), "{hz}");
        assert!(
            hz <= *values.last().unwrap(),
            "Left never raises: {values:?} then {hz}"
        );
        values.push(hz);
    }
    assert_eq!(*values.last().unwrap(), 0, "{values:?}");
    m.apply(MenuInput::Left);
    assert_eq!(
        m.config().display_pacing.frame_limit_hz,
        0,
        "clamped at Off"
    );
    // Every preset is passed on the way down.
    for p in FRAME_LIMIT_PRESETS_HZ {
        assert!(values.contains(&p), "{p} not reached by Left: {values:?}");
    }
    // Custom values below 240 (from config) step by 5 within 30..=500 too.
    let mut c = AppConfig::default();
    c.display_pacing.frame_limit_hz = 35;
    let mut m = on_row(c, "Frame limit");
    m.apply(MenuInput::Right);
    let hz = m.config().display_pacing.frame_limit_hz;
    assert!(hz > 35 && hz <= 60, "from custom 35, Right gave {hz}");
}

/// Requirement 4: each change applies to the config at once, persists to
/// `config.toml` through the controller, and a second controller starts
/// with it and no warning.
#[test]
fn changes_persist_through_the_controller() {
    let d = scratch("persist");
    let path = d.join("config.toml");
    let (mut c, w) = MenuController::load(&path);
    assert!(w.is_empty(), "{w:?}");
    let mut sink = |_: InputEvent| panic!("nothing is held");
    let mut t = 1;
    let mut tick = || {
        t += 1;
        t
    };
    c.toggle(tick(), &mut sink);
    for _ in 0..8 {
        if c.menu().panel().label() == TAB {
            break;
        }
        c.apply(MenuInput::Right, tick(), &mut sink);
    }
    assert_eq!(c.menu().panel().label(), TAB);
    assert!(!path.exists(), "navigation writes nothing");

    // VSync -> Off.
    c.apply(MenuInput::Down, tick(), &mut sink);
    c.apply(MenuInput::Right, tick(), &mut sink);
    assert_eq!(c.config().display_pacing.vsync, VsyncMode::Off);
    assert_eq!(
        AppConfig::load(&path).config.display_pacing.vsync,
        VsyncMode::Off
    );
    // VRR on.
    c.apply(MenuInput::Down, tick(), &mut sink);
    c.apply(MenuInput::Select, tick(), &mut sink);
    assert!(c.config().display_pacing.vrr);
    assert!(AppConfig::load(&path).config.display_pacing.vrr);
    // Frame limit 60.
    c.apply(MenuInput::Down, tick(), &mut sink);
    c.apply(MenuInput::Right, tick(), &mut sink);
    c.apply(MenuInput::Right, tick(), &mut sink);
    assert_eq!(c.config().display_pacing.frame_limit_hz, 60);
    assert_eq!(
        AppConfig::load(&path).config.display_pacing.frame_limit_hz,
        60
    );
    // FPS counter on.
    c.apply(MenuInput::Down, tick(), &mut sink);
    c.apply(MenuInput::Select, tick(), &mut sink);
    assert!(c.config().display_pacing.show_fps);
    let on_disk = AppConfig::load(&path);
    assert!(on_disk.warnings.is_empty(), "{:?}", on_disk.warnings);
    assert_eq!(on_disk.config.display_pacing, c.config().display_pacing);

    let (c2, w2) = MenuController::load(&path);
    assert!(w2.is_empty(), "{w2:?}");
    assert_eq!(c2.config().display_pacing, c.config().display_pacing);
    let _ = std::fs::remove_dir_all(d);
}

/// Requirement 4: the pacing rows touch only `display_pacing`.
#[test]
fn pacing_rows_only_touch_their_section() {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    go_to(&mut m, TAB);
    for _ in 0..4 {
        m.apply(MenuInput::Down);
        m.apply(MenuInput::Select);
        m.apply(MenuInput::Right);
    }
    let want = AppConfig {
        display_pacing: m.config().display_pacing.clone(),
        ..AppConfig::default()
    };
    assert_eq!(*m.config(), want);
    assert_ne!(*m.config(), AppConfig::default());
}
