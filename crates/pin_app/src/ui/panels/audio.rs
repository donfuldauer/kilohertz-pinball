//! The Audio panel (audio options (volume)): registered, hidden and empty until the
//! M3 unit that owns it fills this file (rows, drawing, `visible()`).

use super::Panel;

/// The audio panel. Hidden: no rows, no tab, not reachable by the gamepad.
#[derive(Copy, Clone, Debug, Default)]
pub struct AudioPanel;

impl Panel for AudioPanel {
    fn title(&self) -> &'static str {
        "Audio"
    }

    fn visible(&self) -> bool {
        false
    }
}
