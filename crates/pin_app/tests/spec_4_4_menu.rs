//! Subphase 4.4 spec tests (Independent Tester): menu toggle, navigation,
//! cabinet-input routing and the live input monitor.
#![allow(clippy::field_reassign_with_default, clippy::unnecessary_cast)]

use pin_app::ui::{
    AppConfig, CameraPreset, InputMonitor, InputRoute, MENU_TOGGLE_BUTTON, MENU_TOGGLE_SCANCODE,
    MenuInput, MenuState, Panel, ScoreDisplayKind, SettingChange, SettingRow, UiCommand,
    cabinet_menu_input, is_menu_toggle_button, is_menu_toggle_key,
};
use pin_core::{CabinetAxis, CabinetInput};
use pin_input::profiles::GamepadButton;
use proptest::prelude::*;

const INPUTS: [CabinetInput; 8] = [
    CabinetInput::LeftFlipper,
    CabinetInput::RightFlipper,
    CabinetInput::LeftUpper,
    CabinetInput::RightUpper,
    CabinetInput::Action,
    CabinetInput::Start,
    CabinetInput::Launch,
    CabinetInput::Tilt,
];

fn opened() -> MenuState {
    let mut m = MenuState::default();
    m.apply(MenuInput::Toggle);
    m.drain_commands();
    m
}

#[test]
fn starts_closed_on_the_table_browser() {
    let m = MenuState::default();
    assert!(!m.is_open());
    assert!(m.forwards_to_sim());
    assert_eq!(m.panel(), Panel::Tables);
    assert_eq!(m.focus(), 0);
    assert!(m.tables().is_empty());
    assert_eq!(*m.config(), AppConfig::default());
    assert!(m.pending_commands().is_empty());
    assert_eq!(
        m.profile_choices().first().map(String::as_str),
        Some("auto")
    );
}

#[test]
fn esc_is_the_keyboard_toggle() {
    assert_eq!(MENU_TOGGLE_SCANCODE, 41);
    assert_eq!(
        MENU_TOGGLE_SCANCODE as i64,
        sdl3::keyboard::Scancode::Escape as i64,
        "the toggle scancode is SDL's Escape"
    );
    assert!(is_menu_toggle_key(MENU_TOGGLE_SCANCODE));
    // Esc is not bound to a cabinet input, so it cannot leak into the sim.
    assert_eq!(
        pin_app::platform::keymap::key_input(sdl3::keyboard::Scancode::Escape),
        None
    );
    let toggles: Vec<u32> = (0u32..512).filter(|&k| is_menu_toggle_key(k)).collect();
    assert_eq!(toggles, vec![41], "only Esc toggles the menu");
    assert!(!is_menu_toggle_key(u32::MAX));
}

#[test]
fn controller_menu_button_is_the_gamepad_toggle() {
    assert!(is_menu_toggle_button(MENU_TOGGLE_BUTTON));
    assert_eq!(MENU_TOGGLE_BUTTON, GamepadButton::Guide);
    // None of the buttons the default keymap gives to the cabinet toggles the menu.
    for b in [
        GamepadButton::South,
        GamepadButton::East,
        GamepadButton::West,
        GamepadButton::North,
        GamepadButton::Back,
        GamepadButton::Start,
        GamepadButton::LeftStick,
        GamepadButton::RightStick,
        GamepadButton::LeftShoulder,
        GamepadButton::RightShoulder,
        GamepadButton::DpadUp,
        GamepadButton::DpadDown,
        GamepadButton::DpadLeft,
        GamepadButton::DpadRight,
    ] {
        assert!(!is_menu_toggle_button(b), "{b:?} must not toggle the menu");
    }
}

#[test]
fn toggle_opens_and_closes_and_reports_it() {
    let mut m = MenuState::default();
    m.apply(MenuInput::Toggle);
    assert!(m.is_open());
    assert!(!m.forwards_to_sim());
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuOpened]);
    m.apply(MenuInput::Toggle);
    assert!(!m.is_open());
    assert!(m.forwards_to_sim());
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuClosed]);
    assert!(m.drain_commands().is_empty());

    // open()/close() are idempotent and report only real transitions.
    m.open();
    m.open();
    assert!(m.is_open());
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuOpened]);
    m.close();
    m.close();
    assert!(!m.is_open());
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuClosed]);
}

#[test]
fn inputs_are_ignored_while_closed() {
    let mut m = MenuState::default();
    let before = m.config().clone();
    m.apply_all([
        MenuInput::Up,
        MenuInput::Down,
        MenuInput::Left,
        MenuInput::Right,
        MenuInput::Select,
        MenuInput::Back,
        MenuInput::ShowPanel(Panel::Input),
        MenuInput::FocusTable(0),
        MenuInput::LoadTable(0),
        MenuInput::SetFilter("x".into()),
        MenuInput::Set(SettingChange::Wireframe(!before.wireframe)),
        MenuInput::Set(SettingChange::CameraPreset(CameraPreset::TopDown)),
        MenuInput::Rescan,
    ]);
    assert!(!m.is_open());
    assert_eq!(m.panel(), Panel::Tables);
    assert_eq!(m.focus(), 0);
    assert_eq!(*m.config(), before);
    assert_eq!(m.filter().to_string(), "");
    assert!(m.pending_commands().is_empty());
}

#[test]
fn closed_menu_forwards_every_cabinet_input() {
    let mut m = MenuState::default();
    for input in INPUTS {
        for pressed in [true, false] {
            assert_eq!(m.route_cabinet(input, pressed), InputRoute::Sim);
        }
    }
    assert!(!m.is_open());
    assert_eq!(m.panel(), Panel::Tables);
    assert_eq!(m.focus(), 0);
    assert!(m.pending_commands().is_empty());
}

#[test]
fn open_menu_swallows_every_cabinet_input() {
    for input in INPUTS {
        for pressed in [true, false] {
            let mut m = opened();
            assert_eq!(
                m.route_cabinet(input, pressed),
                InputRoute::Menu,
                "{input:?} pressed={pressed} leaked to the sim"
            );
        }
    }
    // A release that arrives while open is routed to the menu as well (the sim
    // gets its release from `UiCommand::ReleaseToSim`, see below), and a
    // release never navigates.
    let mut m = opened();
    m.apply(MenuInput::Down);
    let focus = m.focus();
    for input in INPUTS {
        assert_eq!(m.route_cabinet(input, false), InputRoute::Menu);
    }
    assert!(m.is_open());
    assert_eq!(m.focus(), focus);
    assert_eq!(m.panel(), Panel::Tables);
}

#[test]
fn cabinet_inputs_navigate_the_menu() {
    assert_eq!(
        cabinet_menu_input(CabinetInput::LeftFlipper),
        Some(MenuInput::Up)
    );
    assert_eq!(
        cabinet_menu_input(CabinetInput::RightFlipper),
        Some(MenuInput::Down)
    );
    assert_eq!(
        cabinet_menu_input(CabinetInput::LeftUpper),
        Some(MenuInput::Left)
    );
    assert_eq!(
        cabinet_menu_input(CabinetInput::RightUpper),
        Some(MenuInput::Right)
    );
    assert_eq!(
        cabinet_menu_input(CabinetInput::Start),
        Some(MenuInput::Select)
    );
    assert_eq!(
        cabinet_menu_input(CabinetInput::Launch),
        Some(MenuInput::Select)
    );
    assert_eq!(
        cabinet_menu_input(CabinetInput::Action),
        Some(MenuInput::Back)
    );
    assert_eq!(cabinet_menu_input(CabinetInput::Tilt), None);

    // A press through route_cabinet has the same effect as the mapped input.
    for input in INPUTS {
        let mut via_cabinet = opened();
        let mut via_input = opened();
        for m in [&mut via_cabinet, &mut via_input] {
            m.apply_all([MenuInput::ShowPanel(Panel::Display), MenuInput::Down]);
            m.drain_commands();
        }
        via_cabinet.route_cabinet(input, true);
        if let Some(mapped) = cabinet_menu_input(input) {
            via_input.apply(mapped);
        }
        assert_eq!(via_cabinet.is_open(), via_input.is_open(), "{input:?}");
        assert_eq!(via_cabinet.panel(), via_input.panel(), "{input:?}");
        assert_eq!(via_cabinet.focus(), via_input.focus(), "{input:?}");
        assert_eq!(via_cabinet.config(), via_input.config(), "{input:?}");
        assert_eq!(
            via_cabinet.pending_commands(),
            via_input.pending_commands(),
            "{input:?}"
        );
    }
}

#[test]
fn flipper_buttons_walk_the_panels_and_action_backs_out() {
    let mut m = opened();
    // Upper flippers traverse the entire tab bar, wrapping both ways.
    assert_eq!(m.panel(), Panel::Tables);
    for (button, tabs) in [
        (
            CabinetInput::RightUpper,
            [
                Panel::Display,
                Panel::Input,
                Panel::Game,
                Panel::Pacing,
                Panel::Graphics,
                Panel::Cabinet,
                Panel::Tables,
            ],
        ),
        (
            CabinetInput::LeftUpper,
            [
                Panel::Cabinet,
                Panel::Graphics,
                Panel::Pacing,
                Panel::Game,
                Panel::Input,
                Panel::Display,
                Panel::Tables,
            ],
        ),
    ] {
        for tab in tabs {
            for pressed in [true, false] {
                assert_eq!(m.route_cabinet(button, pressed), InputRoute::Menu);
                assert_eq!(m.panel(), tab);
                assert_eq!(m.focus(), 0);
                assert_eq!(m.focused_setting(), None);
            }
        }
    }
    for tab in [Panel::Display, Panel::Input] {
        m.route_cabinet(CabinetInput::RightUpper, true);
        assert_eq!(m.panel(), tab);
    }
    // Rows.
    m.route_cabinet(CabinetInput::RightFlipper, true);
    assert_eq!(m.focus(), 1);
    assert_eq!(m.focused_setting(), Some(SettingRow::INPUT[0]));
    m.route_cabinet(CabinetInput::LeftFlipper, true);
    assert_eq!(m.focus(), 0);
    m.route_cabinet(CabinetInput::LeftFlipper, true);
    assert_eq!(m.focus(), 0, "Up clamps at the tab bar");
    // Back on a row → tab bar; Back on the tab bar → closed.
    m.route_cabinet(CabinetInput::RightFlipper, true);
    m.route_cabinet(CabinetInput::Action, true);
    assert!(m.is_open());
    assert_eq!(m.focus(), 0);
    assert_eq!(
        m.route_cabinet(CabinetInput::Action, true),
        InputRoute::Menu,
        "the press that closes the menu is not forwarded"
    );
    assert!(!m.is_open());
    assert_eq!(
        m.route_cabinet(CabinetInput::Action, false),
        InputRoute::Sim
    );
}

#[test]
fn panels_cycle_and_show_panel_jumps() {
    assert_eq!(Panel::COUNT, 7);
    assert_eq!(
        Panel::ALL,
        [
            Panel::Tables,
            Panel::Display,
            Panel::Input,
            Panel::Game,
            Panel::Pacing,
            Panel::Graphics,
            Panel::Cabinet,
        ]
    );
    for p in Panel::ALL {
        assert_eq!(p.next().prev(), p);
        assert!(!p.label().is_empty());
    }
    assert_eq!(Panel::Tables.next(), Panel::Display);
    assert_eq!(Panel::Input.next(), Panel::Game);
    assert_eq!(Panel::Display.next(), Panel::Input);
    assert_eq!(Panel::Game.next(), Panel::Pacing);
    assert_eq!(Panel::Pacing.next(), Panel::Graphics);
    assert_eq!(Panel::Graphics.next(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.next(), Panel::Tables);
    assert_eq!(Panel::Tables.prev(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.prev(), Panel::Graphics);
    assert_eq!(Panel::Graphics.prev(), Panel::Pacing);
    assert_eq!(Panel::Pacing.prev(), Panel::Game);
    assert_eq!(Panel::Game.prev(), Panel::Input);
    assert_eq!(Panel::Input.prev(), Panel::Display);
    assert_eq!(Panel::Display.prev(), Panel::Tables);
    let mut m = opened();
    for p in [Panel::Input, Panel::Display, Panel::Tables, Panel::Display] {
        m.apply(MenuInput::ShowPanel(p));
        assert_eq!(m.panel(), p);
    }
}

#[test]
fn down_clamps_at_the_last_row() {
    for (panel, rows) in [
        (Panel::Display, SettingRow::DISPLAY.len()),
        (Panel::Input, SettingRow::INPUT.len()),
    ] {
        let mut m = opened();
        m.apply(MenuInput::ShowPanel(panel));
        let mut seen = Vec::new();
        for _ in 0..rows + 5 {
            m.apply(MenuInput::Down);
            seen.push(m.focused_setting());
        }
        let last = if panel == Panel::Display {
            *SettingRow::DISPLAY.last().unwrap()
        } else {
            *SettingRow::INPUT.last().unwrap()
        };
        assert_eq!(m.focused_setting(), Some(last));
        assert_eq!(m.focus(), rows);
        let expect: Vec<_> = (0..rows + 5)
            .map(|i| {
                let all = if panel == Panel::Display {
                    &SettingRow::DISPLAY[..]
                } else {
                    &SettingRow::INPUT[..]
                };
                Some(all[i.min(rows - 1)])
            })
            .collect();
        assert_eq!(seen, expect);
    }
}

#[test]
fn settings_change_the_config_and_emit_one_coalesced_command() {
    let mut m = opened();
    let d = AppConfig::default();
    assert_ne!(d.camera_preset, CameraPreset::TopDown);
    m.apply(MenuInput::Set(SettingChange::CameraPreset(
        CameraPreset::TopDown,
    )));
    assert_eq!(m.config().camera_preset, CameraPreset::TopDown);
    let other = if d.score_display == ScoreDisplayKind::Dmd {
        ScoreDisplayKind::Lcd
    } else {
        ScoreDisplayKind::Dmd
    };
    m.apply(MenuInput::Set(SettingChange::ScoreDisplay(other)));
    m.apply(MenuInput::Set(SettingChange::Wireframe(!d.wireframe)));
    let cmds = m.drain_commands();
    assert_eq!(cmds.len(), 1, "coalesced: {cmds:?}");
    match &cmds[0] {
        UiCommand::ConfigChanged(cfg) => {
            assert_eq!(**cfg, *m.config());
            assert_eq!(cfg.camera_preset, CameraPreset::TopDown);
            assert_eq!(cfg.score_display, other);
            assert_eq!(cfg.wireframe, !d.wireframe);
        }
        c => panic!("unexpected {c:?}"),
    }
    // Setting the same value again is not a change.
    m.apply(MenuInput::Set(SettingChange::CameraPreset(
        CameraPreset::TopDown,
    )));
    assert!(m.pending_commands().is_empty());
}

#[test]
fn wireframe_row_toggles_with_select() {
    let mut m = opened();
    let before = m.config().wireframe;
    m.apply(MenuInput::ShowPanel(Panel::Input));
    for _ in 0..SettingRow::INPUT.len() {
        m.apply(MenuInput::Down);
    }
    assert_eq!(m.focused_setting(), Some(SettingRow::Wireframe));
    m.route_cabinet(CabinetInput::Start, true);
    assert_eq!(m.config().wireframe, !before);
    m.apply(MenuInput::Select);
    assert_eq!(m.config().wireframe, before);
}

#[test]
fn numeric_rows_step_and_clamp_inside_their_range() {
    for (panel, rows) in [
        (Panel::Display, &SettingRow::DISPLAY[..]),
        (Panel::Input, &SettingRow::INPUT[..]),
    ] {
        for (i, row) in rows.iter().enumerate() {
            let Some(range) = row.range() else { continue };
            let (min, max, step) = (range.min, range.max, range.step);
            assert!(min < max && step > 0.0, "{row:?}: bad range");
            let mut m = opened();
            m.apply(MenuInput::ShowPanel(panel));
            for _ in 0..=i {
                m.apply(MenuInput::Down);
            }
            assert_eq!(m.focused_setting(), Some(*row));
            let value = |m: &MenuState| row.number(m.config()).expect("numeric row");
            let start = value(&m);
            assert!((min..=max).contains(&start), "{row:?} default out of range");
            assert!(!row.value_text(m.config()).is_empty());
            // Select does nothing on a numeric row.
            m.apply(MenuInput::Select);
            assert_eq!(value(&m), start, "{row:?}");
            let eps = step * 1e-3 + 1e-6;
            let steps = ((max - min) / step).ceil() as usize + 3;
            let mut prev = start;
            for _ in 0..steps.min(100_000) {
                m.apply(MenuInput::Right);
                let v = value(&m);
                assert!(v >= prev - eps && v <= max + eps, "{row:?}: {prev} → {v}");
                // One press moves one step, then snaps to the grid anchored at
                // `min` (so an off-grid start may move by up to 1.5 steps).
                assert!(
                    v - prev <= 1.5 * step + eps,
                    "{row:?}: step too large {prev} → {v} (range {min}..{max} step {step})"
                );
                prev = v;
            }
            // The two dual-stage thresholds bound each other (lower ≤ upper),
            // so each stops at the other instead of at its own range end.
            let c = &m.config().calibration;
            assert!(
                c.dual_stage_lower <= c.dual_stage_upper,
                "{row:?}: thresholds crossed"
            );
            if *row != SettingRow::DualStageLower {
                assert!(
                    (prev - max).abs() <= eps,
                    "{row:?} does not reach max: {prev}"
                );
            }
            for _ in 0..steps.min(100_000) {
                m.apply(MenuInput::Left);
                let v = value(&m);
                assert!(v <= prev + eps && v >= min - eps, "{row:?}: {prev} → {v}");
                prev = v;
            }
            let c = &m.config().calibration;
            assert!(
                c.dual_stage_lower <= c.dual_stage_upper,
                "{row:?}: thresholds crossed"
            );
            if *row != SettingRow::DualStageUpper {
                assert!(
                    (prev - min).abs() <= eps,
                    "{row:?} does not reach min: {prev}"
                );
            }
        }
    }
}

#[test]
fn hostile_setting_values_are_clamped() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1e30, 1e30] {
        let mut m = opened();
        m.apply_all([
            MenuInput::Set(SettingChange::PlungerDeadzone(bad)),
            MenuInput::Set(SettingChange::NudgeGain(bad)),
            MenuInput::Set(SettingChange::BackglassPipWidth(bad)),
        ]);
        for row in [
            SettingRow::PlungerDeadzone,
            SettingRow::NudgeGain,
            SettingRow::BackglassPipWidth,
        ] {
            let r = row.range().unwrap();
            let v = row.number(m.config()).unwrap();
            assert!(v.is_finite(), "{row:?} = {v} after {bad}");
            assert!(
                (r.min..=r.max).contains(&v),
                "{row:?} = {v} outside {}..{} after {bad}",
                r.min,
                r.max
            );
        }
    }
}

#[test]
fn unknown_profile_is_refused_with_a_notice() {
    let mut m = opened();
    let before = m.config().clone();
    m.apply(MenuInput::Set(SettingChange::InputProfile(
        "no_such_profile_id".into(),
    )));
    assert_eq!(*m.config(), before);
    assert!(m.notice().is_some());
    assert!(m.pending_commands().is_empty());

    for id in m.profile_choices().to_vec() {
        m.apply(MenuInput::Set(SettingChange::InputProfile(id.clone())));
        assert_eq!(m.config().input_profile, id);
    }
    // #246 brief item 2 (PR #197 thread r4713880948): the live choices are
    // `auto` and exactly the built-ins `keyboard_router` accepts, so a
    // built-in is offered if and only if the router accepts it (R10).
    for p in pin_input::profiles::builtin_profiles() {
        assert_eq!(
            m.profile_choices().contains(&p.id),
            pin_app::ui::keyboard_router(&p.id).is_ok(),
            "builtin profile {} is offered iff keyboard_router accepts it",
            p.id
        );
    }
}

#[test]
fn filter_narrows_the_visible_tables() {
    use pin_app::ui::{TableEntry, TableStatus};
    let entry = |name: &str| TableEntry {
        path: format!("/t/{name}").into(),
        file_name: name.to_owned(),
        status: TableStatus::Broken("x".into()),
    };
    let mut m = opened();
    m.set_tables(vec![entry("alpha"), entry("beta"), entry("alphabet")]);
    assert_eq!(m.visible_tables().len(), 3);
    m.apply(MenuInput::SetFilter("alpha".into()));
    assert_eq!(m.filter().to_string(), "alpha");
    let visible: Vec<&str> = m
        .visible_tables()
        .iter()
        .map(|&i| m.tables()[i].file_name.as_str())
        .collect();
    assert_eq!(visible.len(), 2, "{visible:?}");
    assert!(visible.iter().all(|n| n.contains("alpha")));
    m.apply(MenuInput::SetFilter("zzz-no-match".into()));
    assert!(m.visible_tables().is_empty());
    m.apply_all([MenuInput::Down, MenuInput::Select]);
    assert_eq!(m.focused_table(), None);
    m.apply(MenuInput::SetFilter(String::new()));
    assert_eq!(m.visible_tables().len(), 3);
}

#[test]
fn rescan_is_a_command_for_the_io_worker() {
    let mut m = opened();
    m.apply(MenuInput::Rescan);
    assert_eq!(m.drain_commands(), vec![UiCommand::Rescan]);
}

#[test]
fn input_monitor_ors_the_sources_per_input() {
    let mut mon = InputMonitor::new();
    for input in INPUTS {
        assert!(!mon.is_pressed(input));
    }
    assert_eq!(mon.pressed_mask(), 0);
    mon.set_button(0, CabinetInput::LeftFlipper, true);
    mon.set_button(1, CabinetInput::LeftFlipper, true);
    // Last writer releases; the other source still holds it (3.2 review N5).
    mon.set_button(1, CabinetInput::LeftFlipper, false);
    assert!(mon.is_pressed(CabinetInput::LeftFlipper));
    assert!(!mon.is_pressed(CabinetInput::RightFlipper));
    assert_ne!(mon.pressed_mask(), 0);
    mon.set_button(0, CabinetInput::LeftFlipper, false);
    assert!(!mon.is_pressed(CabinetInput::LeftFlipper));
    assert_eq!(mon.pressed_mask(), 0);

    mon.set_button(3, CabinetInput::Start, true);
    mon.set_button(4, CabinetInput::Start, true);
    mon.set_button(3, CabinetInput::Tilt, true);
    mon.clear_source(3);
    assert!(mon.is_pressed(CabinetInput::Start));
    assert!(!mon.is_pressed(CabinetInput::Tilt));
    mon.clear_source(4);
    assert_eq!(mon.pressed_mask(), 0);
    // Distinct inputs have distinct mask bits.
    let mut masks = Vec::new();
    for input in INPUTS {
        let mut one = InputMonitor::new();
        one.set_button(u8::MAX, input, true);
        assert_eq!(one.pressed_mask().count_ones(), 1);
        masks.push(one.pressed_mask());
    }
    masks.sort_unstable();
    masks.dedup();
    assert_eq!(masks.len(), 8);
}

fn any_input() -> impl Strategy<Value = MenuInput> {
    prop_oneof![
        3 => Just(MenuInput::Toggle),
        1 => Just(MenuInput::Up),
        1 => Just(MenuInput::Down),
        1 => Just(MenuInput::Left),
        1 => Just(MenuInput::Right),
        1 => Just(MenuInput::Select),
        1 => Just(MenuInput::Back),
        1 => Just(MenuInput::Rescan),
        1 => (0usize..Panel::ALL.len()).prop_map(|i| MenuInput::ShowPanel(Panel::ALL[i])),
        1 => (0usize..6).prop_map(MenuInput::FocusTable),
        1 => (0usize..6).prop_map(MenuInput::LoadTable),
        1 => "[a-z]{0,3}".prop_map(MenuInput::SetFilter),
        1 => any::<f32>().prop_map(|v| MenuInput::Set(SettingChange::NudgeGain(v))),
        1 => any::<f32>().prop_map(|v| MenuInput::Set(SettingChange::ScorePipWidth(v))),
        1 => any::<u32>().prop_map(|v| MenuInput::Set(SettingChange::PlungerReleaseWindow(v))),
        1 => any::<Option<u32>>().prop_map(|v| MenuInput::Set(SettingChange::BackglassDisplay(v))),
        1 => any::<bool>().prop_map(|v| MenuInput::Set(SettingChange::Wireframe(v))),
        1 => "[a-z_]{0,6}".prop_map(|v| MenuInput::Set(SettingChange::InputProfile(v))),
    ]
}

#[derive(Clone, Debug)]
enum Step {
    Input(MenuInput),
    Cabinet(usize, bool),
    Drain,
    Report(bool),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => any_input().prop_map(Step::Input),
        4 => (0usize..8, any::<bool>()).prop_map(|(i, p)| Step::Cabinet(i, p)),
        1 => Just(Step::Drain),
        1 => any::<bool>().prop_map(Step::Report),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    /// Under any event sequence: cabinet inputs reach the sim exactly when
    /// the menu is closed, a closed menu is inert, and the state stays valid.
    #[test]
    fn routing_and_state_invariants(steps in proptest::collection::vec(step(), 0..80)) {
        use pin_app::ui::{TableEntry, TableStatus};
        let mut m = MenuState::default();
        m.set_tables((0..4).map(|i| TableEntry {
            path: format!("/t/{i}").into(),
            file_name: format!("t{i}"),
            status: if i == 2 { TableStatus::Broken("bad".into()) } else {
                TableStatus::Broken("also bad".into())
            },
        }).collect());
        for s in steps {
            let was_open = m.is_open();
            match s {
                Step::Input(input) => {
                    let toggle = input == MenuInput::Toggle;
                    let before = (m.panel(), m.focus(), m.config().clone(), m.filter().to_string());
                    let pending = m.pending_commands().len();
                    m.apply(input);
                    if toggle {
                        prop_assert_eq!(m.is_open(), !was_open);
                    } else if !was_open {
                        prop_assert!(!m.is_open());
                        prop_assert_eq!(
                            (m.panel(), m.focus(), m.config().clone(), m.filter().to_string()),
                            before
                        );
                        prop_assert_eq!(m.pending_commands().len(), pending);
                    }
                }
                Step::Cabinet(i, pressed) => {
                    let pending = m.pending_commands().len();
                    let route = m.route_cabinet(INPUTS[i], pressed);
                    if was_open {
                        prop_assert_eq!(route, InputRoute::Menu);
                    } else {
                        prop_assert_eq!(route, InputRoute::Sim);
                        prop_assert!(!m.is_open());
                        prop_assert_eq!(m.pending_commands().len(), pending);
                    }
                }
                Step::Drain => { m.drain_commands(); }
                Step::Report(ok) => {
                    m.report_load_result(if ok { Ok(()) } else { Err("e".into()) });
                }
            }
            prop_assert_eq!(m.forwards_to_sim(), !m.is_open());
            prop_assert!(m.focus() <= m.row_count());
            for row in SettingRow::DISPLAY.iter().chain(SettingRow::INPUT.iter()) {
                if let (Some(r), Some(v)) = (row.range(), row.number(m.config())) {
                    prop_assert!(v.is_finite() && v >= r.min && v <= r.max, "{:?} = {}", row, v);
                }
            }
            for &i in m.visible_tables() {
                prop_assert!(i < m.tables().len());
            }
            if let Some(i) = m.focused_table() {
                prop_assert!(m.visible_tables().contains(&i));
            }
            let changed = m.pending_commands().iter()
                .filter(|c| matches!(c, UiCommand::ConfigChanged(_))).count();
            prop_assert!(changed <= 1, "ConfigChanged not coalesced");
        }
    }
}

// ---------------------------------------------------------------------------
// Review round 1 (B3): inputs held when the menu opens are released to the sim.
// ---------------------------------------------------------------------------

#[test]
fn held_buttons_are_released_to_the_sim_when_the_menu_opens() {
    let mut m = MenuState::default();
    // Pressed out of `CabinetInput::ALL` order on purpose.
    assert_eq!(m.route_cabinet(CabinetInput::Start, true), InputRoute::Sim);
    assert_eq!(
        m.route_cabinet(CabinetInput::LeftFlipper, true),
        InputRoute::Sim
    );
    // Pressed and released again before the menu opens: not held.
    assert_eq!(
        m.route_cabinet(CabinetInput::RightFlipper, true),
        InputRoute::Sim
    );
    assert_eq!(
        m.route_cabinet(CabinetInput::RightFlipper, false),
        InputRoute::Sim
    );
    assert!(m.pending_commands().is_empty());

    m.apply(MenuInput::Toggle);
    let expected: Vec<CabinetInput> = CabinetInput::ALL
        .into_iter()
        .filter(|i| matches!(i, CabinetInput::LeftFlipper | CabinetInput::Start))
        .collect();
    assert_eq!(
        m.drain_commands(),
        vec![
            UiCommand::ReleaseToSim {
                buttons: expected,
                axes: vec![]
            },
            UiCommand::MenuOpened
        ],
        "the release comes immediately before MenuOpened"
    );

    // The physical releases arrive while open: nothing more goes to the sim.
    assert_eq!(
        m.route_cabinet(CabinetInput::LeftFlipper, false),
        InputRoute::Menu
    );
    assert_eq!(
        m.route_cabinet(CabinetInput::Start, false),
        InputRoute::Menu
    );
    assert!(m.pending_commands().is_empty());

    // Closing re-sends nothing stale.
    m.apply(MenuInput::Toggle);
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuClosed]);
    // Re-opening with nothing held emits no release.
    m.apply(MenuInput::Toggle);
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuOpened]);
}

#[test]
fn held_axes_are_neutralised_when_the_menu_opens() {
    let mut m = MenuState::default();
    assert_eq!(m.route_axis(CabinetAxis::NudgeX, -0.4), InputRoute::Sim);
    assert_eq!(m.route_axis(CabinetAxis::Plunger, 0.8), InputRoute::Sim);
    // Back to neutral before the menu opens: not held.
    assert_eq!(m.route_axis(CabinetAxis::NudgeY, 0.3), InputRoute::Sim);
    assert_eq!(m.route_axis(CabinetAxis::NudgeY, 0.0), InputRoute::Sim);
    assert_eq!(
        m.route_cabinet(CabinetInput::RightFlipper, true),
        InputRoute::Sim
    );
    m.open();
    let expected_axes: Vec<CabinetAxis> = CabinetAxis::ALL
        .into_iter()
        .filter(|a| matches!(a, CabinetAxis::Plunger | CabinetAxis::NudgeX))
        .collect();
    assert_eq!(
        m.drain_commands(),
        vec![
            UiCommand::ReleaseToSim {
                buttons: vec![CabinetInput::RightFlipper],
                axes: expected_axes
            },
            UiCommand::MenuOpened
        ]
    );
    // Axis motion while open stays out of the sim.
    for axis in CabinetAxis::ALL {
        assert_eq!(m.route_axis(axis, 0.5), InputRoute::Menu, "{axis:?}");
    }
    assert!(m.pending_commands().is_empty());
    m.close();
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuClosed]);
}

#[test]
fn nothing_held_means_no_release_command() {
    let mut m = MenuState::default();
    for input in INPUTS {
        m.route_cabinet(input, true);
        m.route_cabinet(input, false);
    }
    for axis in CabinetAxis::ALL {
        m.route_axis(axis, 1.0);
        m.route_axis(axis, 0.0);
    }
    m.apply(MenuInput::Toggle);
    assert_eq!(m.drain_commands(), vec![UiCommand::MenuOpened]);
}

#[derive(Clone, Debug)]
enum Phys {
    Button(usize, bool),
    Axis(usize, f32),
    Toggle,
    Open,
    Close,
}

fn phys() -> impl Strategy<Value = Phys> {
    prop_oneof![
        6 => (0usize..8, any::<bool>()).prop_map(|(i, p)| Phys::Button(i, p)),
        3 => (0usize..5, prop_oneof![Just(0.0f32), -1.0f32..1.0]).prop_map(|(i, v)| Phys::Axis(i, v)),
        3 => Just(Phys::Toggle),
        1 => Just(Phys::Open),
        1 => Just(Phys::Close),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() })]

    /// The app forwards what `route_*` sends to the sim and applies
    /// `ReleaseToSim`. Under any interleaving of presses, releases, axis
    /// motion and menu toggles the sim never holds an input that is
    /// physically released, and holds nothing at all while the menu is open.
    #[test]
    fn sim_never_keeps_a_physically_released_input(steps in proptest::collection::vec(phys(), 0..120)) {
        let mut m = MenuState::default();
        let mut phys_btn = [false; 8];
        let mut sim_btn = [false; 8];
        let mut phys_axis = [0.0f32; 5];
        let mut sim_axis = [0.0f32; 5];
        for s in steps {
            match s {
                Phys::Button(i, pressed) => {
                    phys_btn[i] = pressed;
                    let was_open = m.is_open();
                    let route = m.route_cabinet(CabinetInput::ALL[i], pressed);
                    prop_assert_eq!(route, if was_open { InputRoute::Menu } else { InputRoute::Sim });
                    if route == InputRoute::Sim {
                        sim_btn[i] = pressed;
                    }
                }
                Phys::Axis(i, v) => {
                    phys_axis[i] = v;
                    let was_open = m.is_open();
                    let route = m.route_axis(CabinetAxis::ALL[i], v);
                    prop_assert_eq!(route, if was_open { InputRoute::Menu } else { InputRoute::Sim });
                    if route == InputRoute::Sim {
                        sim_axis[i] = v;
                    }
                }
                Phys::Toggle => m.apply(MenuInput::Toggle),
                Phys::Open => m.open(),
                Phys::Close => m.close(),
            }
            // The app drains every frame, in order.
            for c in m.drain_commands() {
                if let UiCommand::ReleaseToSim { buttons, axes } = c {
                    let held: Vec<CabinetInput> =
                        (0..8).filter(|&i| sim_btn[i]).map(|i| CabinetInput::ALL[i]).collect();
                    let off: Vec<CabinetAxis> =
                        (0..5).filter(|&i| sim_axis[i] != 0.0).map(|i| CabinetAxis::ALL[i]).collect();
                    prop_assert!(!buttons.is_empty() || !axes.is_empty(), "empty ReleaseToSim");
                    prop_assert_eq!(&buttons, &held, "release list is exactly what the sim holds");
                    prop_assert_eq!(&axes, &off);
                    for b in buttons {
                        let i = CabinetInput::ALL.iter().position(|x| *x == b).unwrap();
                        sim_btn[i] = false;
                    }
                    for a in axes {
                        let i = CabinetAxis::ALL.iter().position(|x| *x == a).unwrap();
                        sim_axis[i] = 0.0;
                    }
                }
            }
            if m.is_open() {
                prop_assert_eq!(sim_btn, [false; 8], "sim holds a button while the menu is open");
                prop_assert_eq!(sim_axis, [0.0f32; 5], "sim holds an axis while the menu is open");
            }
            for i in 0..8 {
                prop_assert!(!sim_btn[i] || phys_btn[i], "{:?} stuck in the sim", CabinetInput::ALL[i]);
            }
            for i in 0..5 {
                prop_assert!(
                    sim_axis[i] == 0.0 || sim_axis[i] == phys_axis[i],
                    "{:?} stale in the sim: {} vs physical {}", CabinetAxis::ALL[i], sim_axis[i], phys_axis[i]
                );
            }
        }
    }
}
