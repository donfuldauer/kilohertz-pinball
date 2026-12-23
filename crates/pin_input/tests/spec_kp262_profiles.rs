//! KP-262 requirements 1 and 3. Shipped bindings and legacy profile compatibility.

use pin_core::{CabinetInput, InputEvent};
use pin_input::profiles::{
    DeviceProfile, GamepadButton, ProfileMapper, RawInput, builtin_profile, parse_profile,
};
use proptest::prelude::*;

const SHIPPED_PADS: [&str; 2] = ["generic_gamepad", "xarcade_gamepad"];
const EDGES: [(u64, bool); 2] = [(9_000_000_013, true), (9_000_000_137, false)];

fn shipped(id: &str) -> &'static DeviceProfile {
    let profile = builtin_profile(id).unwrap_or_else(|| panic!("missing profile {id}"));
    assert_eq!(profile.id, id);
    profile
}

fn legacy() -> DeviceProfile {
    parse_profile(
        r#"
        id = "legacy_pad"
        name = "Legacy pad"
        [buttons]
        tilt = "button:back"
        "#,
    )
    .expect("a user profile can still bind Back")
}

/// Requirement 1. Inspect the parsed bindings as well as their effective mapping.
#[test]
fn shipped_gamepads_bind_tilt_to_dpad_down_and_leave_back_free() {
    let down = RawInput::Button(GamepadButton::DpadDown);
    let back = RawInput::Button(GamepadButton::Back);
    for id in SHIPPED_PADS {
        let profile = shipped(id);
        let relevant: Vec<_> = profile
            .buttons
            .iter()
            .filter(|(raw, input)| *raw == down || *raw == back || *input == CabinetInput::Tilt)
            .copied()
            .collect();
        assert_eq!(relevant, [(down, CabinetInput::Tilt)], "{id}");
        let mapper = ProfileMapper::new(profile);
        assert_eq!(mapper.input_for(down), Some(CabinetInput::Tilt), "{id}");
        assert_eq!(mapper.input_for(back), None, "{id}");
        for button in [down, back] {
            assert!(
                !profile.nudge_buttons.iter().any(|(raw, _)| *raw == button),
                "{id}"
            );
            assert_eq!(mapper.nudge_button(button), None, "{id}");
        }

        for (ts, pressed) in EDGES {
            assert_eq!(
                mapper.button(ts, GamepadButton::DpadDown, pressed),
                Some(InputEvent::button(ts, CabinetInput::Tilt, pressed)),
                "{id}"
            );
            assert_eq!(
                mapper.button(ts, GamepadButton::Back, pressed),
                None,
                "{id}"
            );
        }
    }
}

/// Requirement 3. The app owns Pause. The mapper still honours a user's Back binding.
#[test]
fn legacy_gamepad_still_loads_and_maps_both_back_edges() {
    let profile = legacy();
    let back = RawInput::Button(GamepadButton::Back);
    assert_eq!(profile.buttons, [(back, CabinetInput::Tilt)]);
    let mapper = ProfileMapper::new(&profile);
    assert_eq!(mapper.input_for(back), Some(CabinetInput::Tilt));
    for (ts, pressed) in EDGES {
        assert_eq!(
            mapper.button(ts, GamepadButton::Back, pressed),
            Some(InputEvent::button(ts, CabinetInput::Tilt, pressed))
        );
        assert_eq!(mapper.button(ts, GamepadButton::DpadDown, pressed), None);
    }
}

proptest! {
    /// Requirements 1 and 3. Preserve the full SDL timestamp and edge in either mapping.
    #[test]
    fn mapped_tilt_preserves_timestamp_and_pressed_state(ts in any::<u64>(), pressed in any::<bool>()) {
        let tilt = Some(InputEvent::button(ts, CabinetInput::Tilt, pressed));
        for id in SHIPPED_PADS {
            let mapper = ProfileMapper::new(shipped(id));
            prop_assert_eq!(mapper.button(ts, GamepadButton::DpadDown, pressed), tilt, "{}", id);
            prop_assert_eq!(mapper.button(ts, GamepadButton::Back, pressed), None, "{}", id);
        }
        let profile = legacy();
        let mapper = ProfileMapper::new(&profile);
        prop_assert_eq!(mapper.button(ts, GamepadButton::Back, pressed), tilt);
        prop_assert_eq!(mapper.button(ts, GamepadButton::DpadDown, pressed), None);
    }
}
