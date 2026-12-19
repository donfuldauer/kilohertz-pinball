//! The Display panel: monitors, picture-in-picture, camera, render quality,
//! menu scale and the per-table camera override.

use super::{Panel, PanelCtx, settings};
use crate::ui::config::CameraPreset;
use crate::ui::menu::{MenuState, Panel as MenuPanel, SettingRow};
use pin_render::ui::egui;

/// The display setup panel (menu tab "Display"): rows `1..` are
/// [`display_rows`].
#[derive(Copy, Clone, Debug, Default)]
pub struct DisplayPanel;

/// Rows of the display panel for the camera in effect: the active custom
/// camera exposes its tuning controls after the preset rows. Keep the table
/// override in place as it cycles through Custom.
pub fn display_rows(camera: CameraPreset) -> &'static [SettingRow] {
    if camera != CameraPreset::Custom {
        return &SettingRow::DISPLAY;
    }
    static ROWS: std::sync::OnceLock<Vec<SettingRow>> = std::sync::OnceLock::new();
    ROWS.get_or_init(|| {
        let mut rows = SettingRow::DISPLAY.to_vec();
        rows.extend([
            SettingRow::CameraDistance,
            SettingRow::CameraHeight,
            SettingRow::CameraPitch,
            SettingRow::CameraFov,
            SettingRow::CameraLateral,
        ]);
        rows
    })
}

impl Panel for DisplayPanel {
    fn title(&self) -> &'static str {
        MenuPanel::Display.label()
    }

    fn nav_rows(&self, state: &MenuState) -> &'static [SettingRow] {
        display_rows(state.effective_camera())
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        settings(ui, ctx.state, self.nav_rows(ctx.state), ctx.scroll, ctx.out);
    }
}
