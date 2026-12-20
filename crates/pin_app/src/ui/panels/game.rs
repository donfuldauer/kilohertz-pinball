//! The Game panel (game modes and player options). KP-223 fills it with
//! the pause settings: pause when the menu opens, pause on focus loss and
//! the resume countdown ([`SettingRow::GAME`]); later M3 units add their
//! rows here.

use super::{Panel, PanelCtx, settings};
use crate::ui::menu::{MenuState, Panel as MenuPanel, SettingRow};
use pin_render::ui::egui;

/// The game panel (menu tab "Game", after Input): rows `1..` are
/// [`SettingRow::GAME`], in gamepad order. Every row applies live.
#[derive(Copy, Clone, Debug, Default)]
pub struct GamePanel;

impl Panel for GamePanel {
    fn title(&self) -> &'static str {
        MenuPanel::Game.label()
    }

    fn visible(&self) -> bool {
        true
    }

    fn nav_rows(&self, _state: &MenuState) -> &'static [SettingRow] {
        &SettingRow::GAME
    }

    fn row_count(&self, state: &MenuState) -> usize {
        self.nav_rows(state).len()
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        settings(ui, ctx.state, self.nav_rows(ctx.state), ctx.scroll, ctx.out);
    }
}
