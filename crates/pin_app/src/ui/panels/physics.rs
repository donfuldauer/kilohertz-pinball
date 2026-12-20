//! The Physics panel (physics options): registered, hidden and empty until the
//! M3 unit that owns it fills this file (rows, drawing, `visible()`).

use super::Panel;

/// The physics panel. Hidden: no rows, no tab, not reachable by the gamepad.
#[derive(Copy, Clone, Debug, Default)]
pub struct PhysicsPanel;

impl Panel for PhysicsPanel {
    fn title(&self) -> &'static str {
        "Physics"
    }

    fn visible(&self) -> bool {
        false
    }
}
