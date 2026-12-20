//! The Cabinet panel (cabinet options): registered, hidden and empty until the
//! M3 unit that owns it fills this file (rows, drawing, `visible()`).

use super::Panel;

/// The cabinet panel. Hidden: no rows, no tab, not reachable by the gamepad.
#[derive(Copy, Clone, Debug, Default)]
pub struct CabinetPanel;

impl Panel for CabinetPanel {
    fn title(&self) -> &'static str {
        "Cabinet"
    }

    fn visible(&self) -> bool {
        false
    }
}
