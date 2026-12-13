//! Browser cabinet actions (REQ-WEB-019, REQ-WEB-021). The page maps physical
//! sources to these names, then the fixed-step queue places the timestamp.

use pin_core::{CabinetAxis, CabinetInput, InputEventKind};

/// Decode a cabinet switch or the arcade stick's digital nudge directions.
#[must_use]
pub fn action(name: &str, pressed: bool) -> Option<InputEventKind> {
    if let Some(input) = CabinetInput::from_name(name) {
        return Some(InputEventKind::Button { input, pressed });
    }
    let (axis, sign) = match name {
        "nudge_left" => (CabinetAxis::NudgeX, -1.0),
        "nudge_right" => (CabinetAxis::NudgeX, 1.0),
        "nudge_up" => (CabinetAxis::NudgeY, 1.0),
        _ => return None,
    };
    Some(InputEventKind::Axis {
        axis,
        value: if pressed { sign } else { 0.0 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cabinet_actions_match_the_sim_contract() {
        for input in CabinetInput::ALL {
            for pressed in [false, true] {
                assert_eq!(
                    action(input.name(), pressed),
                    Some(InputEventKind::Button { input, pressed })
                );
            }
        }
        for name in ["nudge_left", "nudge_right", "nudge_up"] {
            assert!(matches!(
                action(name, false),
                Some(InputEventKind::Axis { value: 0.0, .. })
            ));
        }
        assert!(action("next", true).is_none());
    }
}
