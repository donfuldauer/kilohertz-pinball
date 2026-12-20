//! The Controls panel (controls options): registered, hidden and empty until the
//! M3 unit that owns it fills this file (rows, drawing, `visible()`).

use super::Panel;

/// The controls panel. Hidden: no rows, no tab, not reachable by the gamepad.
#[derive(Copy, Clone, Debug, Default)]
pub struct ControlsPanel;

impl Panel for ControlsPanel {
    fn title(&self) -> &'static str {
        "Controls"
    }

    fn visible(&self) -> bool {
        false
    }
}
