//! The Game panel (game modes and player options): registered, hidden and empty until the
//! M3 unit that owns it fills this file (rows, drawing, `visible()`).

use super::Panel;

/// The game panel. Hidden: no rows, no tab, not reachable by the gamepad.
#[derive(Copy, Clone, Debug, Default)]
pub struct GamePanel;

impl Panel for GamePanel {
    fn title(&self) -> &'static str {
        "Game"
    }

    fn visible(&self) -> bool {
        false
    }
}
