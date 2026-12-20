//! The Graphics panel (graphics options): registered, hidden and empty until the
//! M3 unit that owns it fills this file (rows, drawing, `visible()`).

use super::Panel;

/// The graphics panel. Hidden: no rows, no tab, not reachable by the gamepad.
#[derive(Copy, Clone, Debug, Default)]
pub struct GraphicsPanel;

impl Panel for GraphicsPanel {
    fn title(&self) -> &'static str {
        "Graphics"
    }

    fn visible(&self) -> bool {
        false
    }
}
