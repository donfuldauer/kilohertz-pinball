//! The Frame pacing panel (KP-238): VSync, variable refresh rate, the
//! frame-rate limit and the FPS counter ([`SettingRow::PACING`]). Every
//! row applies live to the playfield window; the backglass and score
//! windows keep their own presenter behaviour. When the adapter does not
//! offer the requested present mode, the render thread's reason is shown
//! beside the VSync row ([`MenuState::pacing_note`]).

use super::{Panel, PanelCtx, settings};
use crate::ui::menu::{MenuState, Panel as MenuPanel, SettingRow};
use pin_render::ui::egui;

/// The frame pacing panel (menu tab "Frame pacing", after Game): rows
/// `1..` are [`SettingRow::PACING`], in gamepad order. Every row applies
/// live.
#[derive(Copy, Clone, Debug, Default)]
pub struct DisplayPacingPanel;

impl Panel for DisplayPacingPanel {
    fn title(&self) -> &'static str {
        MenuPanel::Pacing.label()
    }

    fn visible(&self) -> bool {
        true
    }

    fn nav_rows(&self, _state: &MenuState) -> &'static [SettingRow] {
        &SettingRow::PACING
    }

    fn row_count(&self, state: &MenuState) -> usize {
        self.nav_rows(state).len()
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        settings(ui, ctx.state, self.nav_rows(ctx.state), ctx.scroll, ctx.out);
    }
}
