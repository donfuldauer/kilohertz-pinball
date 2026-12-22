//! The Graphics panel (graphics options). Shown since #534 KP-237, which
//! adds its first group, the ball trails ([`graphics_trails`](super::graphics_trails));
//! later graphics units add their groups after it.

use super::{Panel, PanelCtx, graphics_trails};
use crate::ui::menu::{
    MenuInput, MenuState, Panel as MenuPanel, QualityRow, SettingChange, SettingRow,
};
use pin_render::post::{AaMode, RenderQuality};
use pin_render::ui::egui;

/// The graphics panel (menu tab "Graphics"): rows `1..` are the trail
/// rows ([`graphics_trails::TRAIL_ROWS`]) followed by render quality.
#[derive(Copy, Clone, Debug, Default)]
pub struct GraphicsPanel;

impl Panel for GraphicsPanel {
    fn title(&self) -> &'static str {
        MenuPanel::Graphics.label()
    }

    fn nav_rows(&self, _state: &MenuState) -> &'static [SettingRow] {
        use QualityRow::*;
        static ROWS: std::sync::OnceLock<Vec<SettingRow>> = std::sync::OnceLock::new();
        ROWS.get_or_init(|| {
            let mut rows = graphics_trails::TRAIL_ROWS.to_vec();
            rows.push(SettingRow::RenderQuality);
            rows.extend(
                [
                    Scale,
                    Upscaling,
                    Sharpness,
                    Aa,
                    Shadows,
                    ShadowMap,
                    Contact,
                    Bloom,
                    BloomLevels,
                    Blur,
                    BlurSamples,
                    Reflections,
                    Textures,
                    Display,
                    Anisotropy,
                    TrailCap,
                ]
                .map(SettingRow::Quality),
            );
            rows
        })
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        graphics_trails::draw(ui, ctx, self.nav_rows(ctx.state));
    }
}

/// Show unsupported modes and explain why they are disabled.
pub(super) fn anti_aliasing(
    ui: &mut egui::Ui,
    state: &MenuState,
    r: usize,
    out: &mut Vec<MenuInput>,
) {
    let mut settings = state.quality_settings();
    let aa = state.aa_caps.resolve(settings.post.aa);
    egui::ComboBox::from_id_salt("quality_aa")
        .selected_text(aa.mode.label())
        .show_ui(ui, |ui| {
            for mode in AaMode::ALL {
                if let Err(reason) = state.aa_caps.check(mode) {
                    ui.add_enabled(false, egui::Button::new(mode.label()))
                        .on_disabled_hover_text(reason);
                } else if ui.selectable_label(mode == aa.mode, mode.label()).clicked()
                    && mode != settings.post.aa
                {
                    settings.post.aa = mode;
                    out.push(MenuInput::FocusRow(r));
                    out.push(MenuInput::Set(SettingChange::RenderQuality(Some(
                        RenderQuality::Custom(settings),
                    ))));
                }
            }
        });
}

pub(super) fn reflections(
    ui: &mut egui::Ui,
    state: &MenuState,
    r: usize,
    out: &mut Vec<MenuInput>,
) {
    let probes = state.quality_settings().probe_captures;
    egui::ComboBox::from_id_salt("quality_reflections")
        .selected_text(state.setting_text(SettingRow::Quality(QualityRow::Reflections)))
        .show_ui(ui, |ui| {
            for (on, label) in [(false, "Room"), (true, "Ball probes")] {
                if ui.selectable_label(on == probes, label).clicked() && on != probes {
                    out.push(MenuInput::FocusRow(r));
                    out.push(MenuInput::Right);
                }
            }
            ui.add_enabled(false, egui::Button::new("Ray query"))
                .on_disabled_hover_text("Ray queries are unavailable in this renderer.");
        });
}
