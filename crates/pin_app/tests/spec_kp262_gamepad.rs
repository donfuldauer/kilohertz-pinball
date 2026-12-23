//! KP-262 requirements 1–3. Exercise SDL button values through the public router and forwarder.

use std::path::Path;
use std::sync::Arc;

use pin_app::orchestrator::pause::{PauseReason, PauseState};
use pin_app::platform::keymap::{PAUSE_BUTTON, TILT_BUTTON, TILT_PROFILE_BUTTON};
use pin_app::platform::{EventForwarder, InputRouter, Translated};
use pin_app::ui::MenuController;
use pin_core::spsc::{SpscConsumer, channel};
use pin_core::{CabinetInput, InputEvent};
use pin_input::profiles::{DeviceProfile, GamepadButton, builtin_profile, parse_profile};
use sdl3::event::Event;
use sdl3::gamepad::Button;
use sdl3::joystick::JoystickId;

const INSTANCE: u32 = 37;
const SHIPPED_PADS: [&str; 2] = ["generic_gamepad", "xarcade_gamepad"];
const CUSTOM: &str = r#"
    id = "custom_pad"
    name = "Custom pad"
    [buttons]
    tilt = "button:back"
    action = "button:dpad_down"
"#;

struct Pad {
    forwarder: EventForwarder,
    inputs: SpscConsumer<InputEvent>,
    timestamp: u64,
}

impl Pad {
    fn new(profile: &DeviceProfile) -> Self {
        let mut router = InputRouter::new();
        router
            .add_gamepad_with_profile(INSTANCE, profile)
            .expect("a single gamepad should fit");
        let (input_tx, inputs) = channel(16);
        let (window_tx, _) = channel(4);
        let mut forwarder = EventForwarder::new(input_tx, window_tx);
        forwarder.set_router(router);
        Self {
            forwarder,
            inputs,
            timestamp: 9_000_000_000,
        }
    }

    fn router(&self) -> &InputRouter {
        self.forwarder.router().expect("router installed")
    }

    /// Check the entire cabinet stream after each edge, including silent edges.
    fn edge(&mut self, button: Button, pressed: bool, expected: Option<CabinetInput>) {
        self.timestamp += 113;
        let timestamp = self.timestamp;
        let which = JoystickId::new(INSTANCE);
        let event = if pressed {
            Event::GamepadButtonDown {
                timestamp,
                which,
                button,
            }
        } else {
            Event::GamepadButtonUp {
                timestamp,
                which,
                button,
            }
        };
        let translated = self.forwarder.forward(&event);
        if button == Button::Back {
            assert!(matches!(translated, Translated::Ignored));
        }
        assert_eq!(
            self.inputs.pop(),
            expected.map(|input| InputEvent::button(timestamp, input, pressed)),
            "{event:?}"
        );
        assert_eq!(self.inputs.pop(), None, "extra input from {event:?}");
        let held = self.router().held();
        assert_eq!(
            held.active_sources(),
            usize::from(pressed && expected.is_some())
        );
        if let Some(input) = expected {
            assert_eq!(held.is_held(input), pressed);
        }
    }

    fn tap(&mut self, button: Button, expected: Option<CabinetInput>) {
        self.edge(button, true, expected);
        self.edge(button, false, expected);
    }
}

/// Requirements 1 and 2. The public profile constant and both shipped pads use D-pad down.
#[test]
fn shipped_gamepads_tilt_on_both_closed_menu_dpad_edges() {
    assert_eq!(TILT_PROFILE_BUTTON, TILT_BUTTON);
    assert_eq!(TILT_BUTTON, GamepadButton::DpadDown);
    assert_eq!(PAUSE_BUTTON, GamepadButton::Back);
    for id in SHIPPED_PADS {
        let mut pad = Pad::new(builtin_profile(id).unwrap());
        pad.tap(Button::DPadDown, Some(CabinetInput::Tilt));
        pad.tap(Button::Back, None);
    }
}

/// Requirements 2 and 3. A remap to Back would produce Tilt in both cases.
#[test]
fn dpad_down_keeps_its_custom_binding_or_stays_unbound() {
    let custom = parse_profile(CUSTOM).unwrap();
    Pad::new(&custom).tap(Button::DPadDown, Some(CabinetInput::Action));
    let legacy = parse_profile(
        r#"
        id = "legacy_pad"
        name = "Legacy pad"
        [buttons]
        tilt = "button:back"
        "#,
    )
    .unwrap();
    Pad::new(&legacy).tap(Button::DPadDown, None);
}

fn check_back(profile: &DeviceProfile) {
    for pause in [None, Some(Arc::new(PauseState::new()))] {
        let mut pad = Pad::new(profile);
        if let Some(state) = &pause {
            pad.forwarder.set_pause(Arc::clone(state));
            assert!(!state.is_paused());
        }
        let before = pad.router().stats();
        for (pressed, paused) in [
            (false, false),
            (true, true),
            (false, true),
            (true, false),
            (false, false),
        ] {
            pad.edge(Button::Back, pressed, None);
            assert_eq!(pad.router().stats(), before, "{}", profile.id);
            if let Some(state) = &pause {
                assert_eq!(state.has_reason(PauseReason::Manual), paused);
                assert_eq!(state.is_paused(), paused);
            }
        }
    }
}

/// Requirements 2 and 3. Routing even the first unheld release would increment absorbed
/// for the custom profile, despite the empty cabinet queue.
#[test]
fn back_is_host_only_with_or_without_a_pause_state() {
    for id in SHIPPED_PADS {
        check_back(builtin_profile(id).unwrap());
    }
    check_back(&parse_profile(CUSTOM).unwrap());
}

/// Requirement 2. Leave Pause detached so it cannot hide an unintended cabinet event.
#[test]
fn open_menu_rescans_once_on_press_then_closed_menu_routes_tilt() {
    for id in SHIPPED_PADS {
        let mut pad = Pad::new(builtin_profile(id).unwrap());
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("kp262-{id}.toml"));
        let (mut menu, _) = MenuController::load(path);
        menu.set_browser_enabled(true);
        assert!(!menu.is_open());
        pad.forwarder.set_menu(menu);
        pad.tap(Button::Guide, None);
        let menu = pad.forwarder.menu_mut().unwrap();
        assert!(menu.is_open());
        let focus = menu.menu().focus();
        assert!(!menu.take_rescan_request());
        for pressed in [true, false] {
            pad.edge(Button::DPadDown, pressed, None);
            let menu = pad.forwarder.menu_mut().unwrap();
            assert!(menu.is_open());
            assert_eq!(menu.menu().focus(), focus);
            assert_eq!(menu.take_rescan_request(), pressed);
            assert!(!menu.take_rescan_request());
        }
        pad.tap(Button::Guide, None);
        assert!(!pad.forwarder.menu().unwrap().is_open());
        pad.tap(Button::DPadDown, Some(CabinetInput::Tilt));
        assert!(!pad.forwarder.menu_mut().unwrap().take_rescan_request());
    }
}
