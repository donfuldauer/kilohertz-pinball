//! The Graphics panel (graphics options). Shown since #534 KP-237, which
//! adds its first group, the ball trails ([`graphics_trails`](super::graphics_trails));
//! later graphics units add their groups after it.

use super::{Panel, PanelCtx, graphics_trails};
use crate::ui::menu::{MenuState, Panel as MenuPanel, SettingRow};
use pin_render::ui::egui;

/// The graphics panel (menu tab "Graphics"): rows `1..` are the trail
/// rows ([`graphics_trails::TRAIL_ROWS`]).
#[derive(Copy, Clone, Debug, Default)]
pub struct GraphicsPanel;

impl Panel for GraphicsPanel {
    fn title(&self) -> &'static str {
        MenuPanel::Graphics.label()
    }

    fn nav_rows(&self, _state: &MenuState) -> &'static [SettingRow] {
        &graphics_trails::TRAIL_ROWS
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        graphics_trails::draw(ui, ctx, self.nav_rows(ctx.state));
    }
}
