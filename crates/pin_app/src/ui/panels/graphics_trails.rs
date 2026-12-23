//! The ball trail rows of the Graphics panel (#534 KP-237): on/off, length,
//! opacity, colour and fade of `[graphics.trails]`, edited live.

use super::{PanelCtx, settings};
use crate::ui::menu::SettingRow;
use pin_render::ui::egui;

/// The trail rows in gamepad order (menu rows `1..` of the Graphics panel).
pub const TRAIL_ROWS: [SettingRow; 5] = [
    SettingRow::TrailsEnabled,
    SettingRow::TrailsLength,
    SettingRow::TrailsOpacity,
    SettingRow::TrailsColor,
    SettingRow::TrailsFade,
];

/// Draws the trail group: a heading, then [`TRAIL_ROWS`] (`rows` are the
/// panel's navigation rows, which start with them).
pub(super) fn draw(ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>, rows: &[SettingRow]) {
    ui.label(egui::RichText::new("Ball trails").strong());
    settings(ui, ctx.state, rows, ctx.scroll, ctx.out);
}
