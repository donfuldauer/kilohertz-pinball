//! #520 KP-223 (Pause): Independent Tester spec tests for the keymap changes
//! (brief item 8) and the cabinet input set (item 7, last sentence): Pause is
//! a host action, never a ninth `CabinetInput`; keyboard P and Pause and the
//! gamepad Back button no longer map to a cabinet input; the gamepad tilt
//! moves to D-pad down; every other mapping is unchanged.

use pin_app::platform::keymap::{gamepad_button_input, key_input};
use pin_core::CabinetInput;
use sdl3::gamepad::Button;
use sdl3::keyboard::Scancode;

#[test]
fn pause_keys_and_back_button_are_no_cabinet_inputs() {
    assert_eq!(key_input(Scancode::P), None);
    assert_eq!(key_input(Scancode::Pause), None);
    assert_eq!(gamepad_button_input(Button::Back), None);
}

#[test]
fn gamepad_tilt_moves_to_dpad_down_and_key_tilt_stays() {
    assert_eq!(
        gamepad_button_input(Button::DPadDown),
        Some(CabinetInput::Tilt)
    );
    assert_eq!(key_input(Scancode::T), Some(CabinetInput::Tilt));
}

#[test]
fn every_other_key_mapping_is_unchanged() {
    use CabinetInput::*;
    let keys = [
        (Scancode::LShift, LeftFlipper),
        (Scancode::RShift, RightFlipper),
        (Scancode::LCtrl, LeftUpper),
        (Scancode::RCtrl, RightUpper),
        (Scancode::Space, Launch),
        (Scancode::Return, Launch),
        (Scancode::KpEnter, Launch),
        (Scancode::_1, Start),
        (Scancode::A, Action),
        (Scancode::T, Tilt),
    ];
    for (sc, want) in keys {
        assert_eq!(key_input(sc), Some(want), "{sc:?}");
    }
    // Nothing else gained a cabinet binding: the ten keys above are all there is.
    let mapped: Vec<u32> = (0u32..512)
        .filter_map(|c| Scancode::from_i32(c as i32))
        .filter(|&sc| key_input(sc).is_some())
        .map(|sc| sc as u32)
        .collect();
    let mut expected: Vec<u32> = keys.iter().map(|(s, _)| *s as u32).collect();
    expected.sort_unstable();
    assert_eq!(mapped, expected);
}

#[test]
fn every_other_button_mapping_is_unchanged() {
    use CabinetInput::*;
    let buttons = [
        (Button::LeftShoulder, LeftFlipper),
        (Button::RightShoulder, RightFlipper),
        (Button::LeftStick, LeftUpper),
        (Button::RightStick, RightUpper),
        (Button::South, Launch),
        (Button::East, Action),
        (Button::Start, Start),
        (Button::DPadDown, Tilt),
    ];
    for (b, want) in buttons {
        assert_eq!(gamepad_button_input(b), Some(want), "{b:?}");
    }
    for b in [
        Button::Back,
        Button::Guide,
        Button::DPadLeft,
        Button::DPadRight,
    ] {
        assert_eq!(gamepad_button_input(b), None, "{b:?}");
    }
}

#[test]
fn cabinet_input_has_eight_members_and_no_pause() {
    assert_eq!(CabinetInput::COUNT, 8);
    assert_eq!(CabinetInput::ALL.len(), 8);
    let names: Vec<String> = CabinetInput::ALL.iter().map(|i| format!("{i:?}")).collect();
    assert!(
        names.iter().all(|n| !n.to_lowercase().contains("pause")),
        "{names:?}"
    );
    // The serde (config / table) names carry no pause either.
    for i in CabinetInput::ALL {
        assert!(!format!("{i:?}").contains("Pause"));
    }
}
