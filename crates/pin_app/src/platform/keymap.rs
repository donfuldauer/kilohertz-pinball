//! Minimal default keymap. Full, data-driven input
//! profiles arrive in Subphase 3.2.
//!
//! Keyboard (by scancode, so it is layout independent):
//!
//! | Key | Cabinet input |
//! |---|---|
//! | Left Shift / Right Shift | left / right flipper |
//! | Left Ctrl / Right Ctrl | left / right upper flipper |
//! | Space, Enter, keypad Enter | launch |
//! | 1 | start |
//! | A | action |
//! | T | tilt |
//!
//! Gamepad: shoulders = flippers, stick clicks = upper flippers, South =
//! launch, East = action, Start = start, D-pad down = tilt. Triggers drive
//! the analog flipper axes, left stick down drives the plunger, the right
//! stick nudges.
//!
//! Pause (KP-223): a host action, never a cabinet input and never forwarded
//! to the simulation. Keyboard `P` and `Pause` ([`is_pause_key`]) and the
//! gamepad View / Back button ([`is_pause_button`]) toggle the pause; the
//! [`EventForwarder`](super::EventForwarder) consumes them before the input
//! router. Back was the gamepad tilt before; tilt moved to D-pad down (the
//! forwarder hands a closed-menu D-pad down to the device profiles as the
//! profiles' tilt button, [`TILT_PROFILE_BUTTON`]).
//!
//! | Key / button | Host action |
//! |---|---|
//! | P (scancode 19), Pause (scancode 72) | pause / resume |
//! | gamepad Back (View) | pause / resume |
//! | F (scancode 9) | show / hide the FPS counter ([`HostAction::ToggleFpsCounter`], KP-238) |
//!
//! FPS counter (KP-238): `F` ([`FPS_COUNTER_SCANCODE`]) is a named default
//! host key like Pause: consumed before the input router, never a cabinet
//! input, never sent to the simulation. It toggles the session's FPS
//! counter flag only (never `config.toml`). No shipped input profile and no
//! menu key binds it.
//!
//! Camera keys and buttons (issue #101): never a
//! cabinet input ([`key_input`] returns `None` for each, and no shipped input
//! profile binds them); the [`InputRouter`](super::InputRouter) consumes them
//! before any device profile and records a [`CameraAction`]
//! ([`camera_key_action`], [`camera_button_action`]):
//!
//! | Key / button | Camera action |
//! |---|---|
//! | F1 .. F12 (scancodes 58..=69) | select desktop preset 1 .. 12 ([`CameraAction::Select`] `0..=11`, the F1 .. F12 order) |
//! | V (scancode 25) | next desktop preset ([`CameraAction::Next`]) |
//! | B (scancode 5) | previous desktop preset ([`CameraAction::Previous`]) |
//! | D-pad right | next desktop preset |
//! | D-pad left | previous desktop preset |

use pin_core::{CabinetAxis, CabinetInput};
use sdl3::gamepad::{Axis, Button};
use sdl3::keyboard::Scancode;

/// SDL scancode of `F1` (`SDL_SCANCODE_F1`); `F1`..`F12` are consecutive.
pub const CAMERA_F1_SCANCODE: u32 = 58;

/// SDL scancode of `V` (`SDL_SCANCODE_V`): next camera preset.
pub const CAMERA_NEXT_SCANCODE: u32 = 25;

/// SDL scancode of `B` (`SDL_SCANCODE_B`): previous camera preset.
pub const CAMERA_PREVIOUS_SCANCODE: u32 = 5;

/// SDL scancode of `P` (`SDL_SCANCODE_P`): pause / resume (KP-223).
pub const PAUSE_SCANCODE: u32 = 19;

/// SDL scancode of `Pause` (`SDL_SCANCODE_PAUSE`): pause / resume (KP-223).
pub const PAUSE_KEY_SCANCODE: u32 = 72;

/// SDL scancode of `F` (`SDL_SCANCODE_F`): show / hide the FPS counter
/// (KP-238; [`HostAction::ToggleFpsCounter`]). The named default of the
/// key, kept here so a key remapper can replace it.
pub const FPS_COUNTER_SCANCODE: u32 = 9;

/// Gamepad button that toggles the pause: View / Back (KP-223).
pub const PAUSE_BUTTON: pin_input::GamepadButton = pin_input::GamepadButton::Back;

/// Gamepad button that is the cabinet tilt (KP-223: moved from Back, which
/// became [`PAUSE_BUTTON`]). D-pad down is also the menu's rescan button
/// while the menu is open; while it is closed it tilts.
pub const TILT_BUTTON: pin_input::GamepadButton = pin_input::GamepadButton::DpadDown;

/// The button the shipped gamepad profiles bind to tilt (`button:back`):
/// the forwarder routes a [`TILT_BUTTON`] event to the profiles as this
/// button, so every profile's tilt follows the move without editing it.
pub const TILT_PROFILE_BUTTON: pin_input::GamepadButton = pin_input::GamepadButton::Back;

/// A host action of a key or button (never a cabinet input, never sent to
/// the simulation).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HostAction {
    /// Toggle the pause (KP-223).
    Pause,
    /// Show or hide the FPS and frame-time counter for this session
    /// (KP-238; never written to `config.toml`).
    ToggleFpsCounter,
}

/// Whether a key with this SDL scancode toggles the pause (`P`, `Pause`).
pub const fn is_pause_key(scancode: u32) -> bool {
    scancode == PAUSE_SCANCODE || scancode == PAUSE_KEY_SCANCODE
}

/// Whether this gamepad button toggles the pause (Back / View).
pub fn is_pause_button(button: pin_input::GamepadButton) -> bool {
    button == PAUSE_BUTTON
}

/// The host action of a key (`None`: not a host key): `P` and `Pause`
/// are [`HostAction::Pause`], `F` ([`FPS_COUNTER_SCANCODE`]) is
/// [`HostAction::ToggleFpsCounter`].
pub const fn key_host_action(scancode: u32) -> Option<HostAction> {
    if is_pause_key(scancode) {
        Some(HostAction::Pause)
    } else if scancode == FPS_COUNTER_SCANCODE {
        Some(HostAction::ToggleFpsCounter)
    } else {
        None
    }
}

/// The host action of a gamepad button (`None`: not a host button).
pub fn button_host_action(button: pin_input::GamepadButton) -> Option<HostAction> {
    is_pause_button(button).then_some(HostAction::Pause)
}

/// Number of directly selectable desktop camera presets (`F1`..`F12`).
pub const CAMERA_SELECT_KEYS: usize = 12;

/// Camera actions `InputRouter::take_camera_action` keeps between calls;
/// when full, a newer action is dropped.
pub const CAMERA_ACTION_CAPACITY: usize = 8;

/// What a camera key or button asks for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CameraAction {
    /// Select desktop preset `i` (`0..12`, an index into the
    /// order, `crate::ui::CameraPreset::DESKTOP`).
    Select(usize),
    /// The next desktop preset (wraps).
    Next,
    /// The previous desktop preset (wraps).
    Previous,
}

/// The camera action of an SDL scancode: `F1`..`F12` (58..=69) select
/// presets `0..=11`, `V` (25) is [`CameraAction::Next`], `B` (5) is
/// [`CameraAction::Previous`]; every other scancode `None`.
pub const fn camera_key_action(scancode: u32) -> Option<CameraAction> {
    match scancode {
        CAMERA_NEXT_SCANCODE => Some(CameraAction::Next),
        CAMERA_PREVIOUS_SCANCODE => Some(CameraAction::Previous),
        s if s >= CAMERA_F1_SCANCODE && s < CAMERA_F1_SCANCODE + CAMERA_SELECT_KEYS as u32 => {
            Some(CameraAction::Select((s - CAMERA_F1_SCANCODE) as usize))
        }
        _ => None,
    }
}

/// The camera action of a gamepad button: D-pad right is
/// [`CameraAction::Next`], D-pad left [`CameraAction::Previous`]; every
/// other button `None`.
pub const fn camera_button_action(button: pin_input::GamepadButton) -> Option<CameraAction> {
    match button {
        pin_input::GamepadButton::DpadRight => Some(CameraAction::Next),
        pin_input::GamepadButton::DpadLeft => Some(CameraAction::Previous),
        _ => None,
    }
}

/// Cabinet input bound to a keyboard scancode.
pub const fn key_input(scancode: Scancode) -> Option<CabinetInput> {
    Some(match scancode {
        Scancode::LShift => CabinetInput::LeftFlipper,
        Scancode::RShift => CabinetInput::RightFlipper,
        Scancode::LCtrl => CabinetInput::LeftUpper,
        Scancode::RCtrl => CabinetInput::RightUpper,
        Scancode::Space | Scancode::Return | Scancode::KpEnter => CabinetInput::Launch,
        Scancode::_1 => CabinetInput::Start,
        Scancode::A => CabinetInput::Action,
        Scancode::T => CabinetInput::Tilt,
        _ => return None,
    })
}

/// Cabinet input bound to a gamepad button.
pub const fn gamepad_button_input(button: Button) -> Option<CabinetInput> {
    Some(match button {
        Button::LeftShoulder => CabinetInput::LeftFlipper,
        Button::RightShoulder => CabinetInput::RightFlipper,
        Button::LeftStick => CabinetInput::LeftUpper,
        Button::RightStick => CabinetInput::RightUpper,
        Button::South => CabinetInput::Launch,
        Button::East => CabinetInput::Action,
        Button::Start => CabinetInput::Start,
        Button::DPadDown => CabinetInput::Tilt,
        _ => return None,
    })
}

/// Cabinet axis and normalised value for a gamepad axis reading.
///
/// Triggers (SDL range `0..=32767`) map to `0..=1` flipper travel; left stick
/// Y maps its downward half to `0..=1` plunger pull; right stick X/Y map to
/// `-1..=1` nudge.
pub fn gamepad_axis_input(axis: Axis, raw: i16) -> Option<(CabinetAxis, f32)> {
    let signed = (f32::from(raw) / 32767.0).clamp(-1.0, 1.0);
    let unsigned = signed.max(0.0);
    Some(match axis {
        Axis::TriggerLeft => (CabinetAxis::LeftFlipper, unsigned),
        Axis::TriggerRight => (CabinetAxis::RightFlipper, unsigned),
        Axis::LeftY => (CabinetAxis::Plunger, unsigned),
        Axis::RightX => (CabinetAxis::NudgeX, signed),
        Axis::RightY => (CabinetAxis::NudgeY, signed),
        Axis::LeftX => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keyboard_map() {
        let cases = [
            (Scancode::LShift, CabinetInput::LeftFlipper),
            (Scancode::RShift, CabinetInput::RightFlipper),
            (Scancode::LCtrl, CabinetInput::LeftUpper),
            (Scancode::RCtrl, CabinetInput::RightUpper),
            (Scancode::Space, CabinetInput::Launch),
            (Scancode::Return, CabinetInput::Launch),
            (Scancode::KpEnter, CabinetInput::Launch),
            (Scancode::_1, CabinetInput::Start),
            (Scancode::A, CabinetInput::Action),
            (Scancode::T, CabinetInput::Tilt),
        ];
        for (sc, input) in cases {
            assert_eq!(key_input(sc), Some(input), "{sc:?}");
        }
        assert_eq!(key_input(Scancode::B), None);
        assert_eq!(key_input(Scancode::Escape), None);
        // Every cabinet input is reachable from the keyboard.
        for input in CabinetInput::ALL {
            assert!(cases.iter().any(|(_, i)| *i == input));
        }
    }

    #[test]
    fn default_gamepad_map() {
        for input in CabinetInput::ALL {
            let reachable = [
                Button::LeftShoulder,
                Button::RightShoulder,
                Button::LeftStick,
                Button::RightStick,
                Button::South,
                Button::East,
                Button::Start,
                Button::DPadDown,
            ]
            .into_iter()
            .any(|b| gamepad_button_input(b) == Some(input));
            assert!(reachable, "{input:?}");
        }
        assert_eq!(gamepad_button_input(Button::North), None);
    }

    /// KP-223 requirement 4 (a): P, Pause and gamepad Back are the pause
    /// host action, never a cabinet input; Back is no longer tilt and
    /// D-pad down is.
    #[test]
    fn pause_keys_and_button() {
        assert_eq!(Scancode::P as u32, PAUSE_SCANCODE);
        assert_eq!(Scancode::Pause as u32, PAUSE_KEY_SCANCODE);
        for sc in [Scancode::P, Scancode::Pause] {
            assert!(is_pause_key(sc as u32));
            assert_eq!(key_host_action(sc as u32), Some(HostAction::Pause));
            assert_eq!(key_input(sc), None, "{sc:?}");
            assert_eq!(camera_key_action(sc as u32), None);
        }
        assert_eq!(key_host_action(Scancode::T as u32), None);
        assert!(!is_pause_key(Scancode::Escape as u32));
        assert_eq!(gamepad_button_input(Button::Back), None);
        assert_eq!(
            gamepad_button_input(Button::DPadDown),
            Some(CabinetInput::Tilt)
        );
        for b in pin_input::GamepadButton::ALL {
            let want = (b == pin_input::GamepadButton::Back).then_some(HostAction::Pause);
            assert_eq!(button_host_action(b), want, "{b:?}");
            assert_eq!(is_pause_button(b), want.is_some());
        }
        assert_eq!(TILT_BUTTON, pin_input::GamepadButton::DpadDown);
        assert_eq!(camera_button_action(TILT_BUTTON), None);
        assert_eq!(camera_button_action(PAUSE_BUTTON), None);
    }

    /// KP-238 req 5: `F` is the FPS counter host key, never the pause,
    /// never a cabinet input, never a camera key; P and Pause stay the
    /// pause.
    #[test]
    fn fps_counter_key() {
        assert_eq!(Scancode::F as u32, FPS_COUNTER_SCANCODE);
        assert_eq!(
            key_host_action(FPS_COUNTER_SCANCODE),
            Some(HostAction::ToggleFpsCounter)
        );
        assert!(!is_pause_key(FPS_COUNTER_SCANCODE));
        assert_eq!(key_input(Scancode::F), None);
        assert_eq!(camera_key_action(FPS_COUNTER_SCANCODE), None);
        assert_eq!(key_host_action(PAUSE_SCANCODE), Some(HostAction::Pause));
        assert_eq!(key_host_action(PAUSE_KEY_SCANCODE), Some(HostAction::Pause));
        // Exactly three host keys.
        let hosts: Vec<u32> = (0..512).filter(|s| key_host_action(*s).is_some()).collect();
        assert_eq!(
            hosts,
            [FPS_COUNTER_SCANCODE, PAUSE_SCANCODE, PAUSE_KEY_SCANCODE]
        );
    }

    /// Every camera key maps to its action, every
    /// other scancode to none, and the cabinet keymap ignores camera keys.
    #[test]
    fn camera_keys() {
        let f_keys = [
            Scancode::F1,
            Scancode::F2,
            Scancode::F3,
            Scancode::F4,
            Scancode::F5,
            Scancode::F6,
            Scancode::F7,
            Scancode::F8,
            Scancode::F9,
            Scancode::F10,
            Scancode::F11,
            Scancode::F12,
        ];
        for (i, sc) in f_keys.into_iter().enumerate() {
            assert_eq!(sc as u32, 58 + i as u32);
            assert_eq!(camera_key_action(sc as u32), Some(CameraAction::Select(i)));
            assert_eq!(key_input(sc), None, "{sc:?}");
        }
        assert_eq!(Scancode::V as u32, 25);
        assert_eq!(Scancode::B as u32, 5);
        assert_eq!(camera_key_action(25), Some(CameraAction::Next));
        assert_eq!(camera_key_action(5), Some(CameraAction::Previous));
        assert_eq!(key_input(Scancode::V), None);
        assert_eq!(key_input(Scancode::B), None);
        let mapped = (0u32..1024)
            .filter(|s| camera_key_action(*s).is_some())
            .count();
        assert_eq!(mapped, 14);
        for s in [0, 4, 21, 41, 57, 70, u32::MAX] {
            assert_eq!(camera_key_action(s), None, "{s}");
        }
    }

    /// D-pad right/left are next/previous; no other
    /// button is a camera button, and neither is a default cabinet button.
    #[test]
    fn camera_buttons() {
        use pin_input::GamepadButton as G;
        for b in G::ALL {
            let want = match b {
                G::DpadRight => Some(CameraAction::Next),
                G::DpadLeft => Some(CameraAction::Previous),
                _ => None,
            };
            assert_eq!(camera_button_action(b), want, "{b:?}");
        }
        assert_eq!(gamepad_button_input(Button::DPadLeft), None);
        assert_eq!(gamepad_button_input(Button::DPadRight), None);
    }

    #[test]
    fn axis_normalisation() {
        assert_eq!(
            gamepad_axis_input(Axis::TriggerLeft, 32767),
            Some((CabinetAxis::LeftFlipper, 1.0))
        );
        assert_eq!(
            gamepad_axis_input(Axis::TriggerRight, 0),
            Some((CabinetAxis::RightFlipper, 0.0))
        );
        assert_eq!(
            gamepad_axis_input(Axis::LeftY, -32768),
            Some((CabinetAxis::Plunger, 0.0))
        );
        assert_eq!(
            gamepad_axis_input(Axis::RightX, -32768),
            Some((CabinetAxis::NudgeX, -1.0))
        );
        let (axis, v) = gamepad_axis_input(Axis::RightY, 16384).unwrap();
        assert_eq!(axis, CabinetAxis::NudgeY);
        assert!((v - 0.5).abs() < 1e-3);
        assert_eq!(gamepad_axis_input(Axis::LeftX, 100), None);
    }
}
