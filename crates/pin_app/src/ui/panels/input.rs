//! The Input panel: input profile, flipper staging, plunger and nudge
//! calibration rows next to the live input readings.

use super::{Panel, PanelCtx, column, settings};
use crate::ui::menu::{MenuState, Panel as MenuPanel, SettingRow};
use pin_core::input::{CabinetAxis, CabinetInput};
use pin_render::ui::egui;

/// Width share of the settings list in the input panel.
const INPUT_SETTINGS_FRACTION: f32 = 0.62;
/// Narrowest body (points) that shows two columns side by side (settings +
/// live readings, table list + details); narrower panels stack them.
const SIDE_BY_SIDE_MIN_WIDTH: f32 = 700.0;

/// Short names of the cabinet inputs for the live display.
const INPUT_NAMES: [&str; CabinetInput::COUNT] = [
    "L flip", "R flip", "L upper", "R upper", "Action", "Start", "Launch", "Tilt",
];

/// The input setup panel (menu tab "Input"): rows `1..` are
/// [`SettingRow::INPUT`].
#[derive(Copy, Clone, Debug, Default)]
pub struct InputPanel;

impl Panel for InputPanel {
    fn title(&self) -> &'static str {
        MenuPanel::Input.label()
    }

    fn nav_rows(&self, _state: &MenuState) -> &'static [SettingRow] {
        &SettingRow::INPUT
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        let (state, scroll) = (ctx.state, ctx.scroll);
        let out = &mut *ctx.out;
        // Settings get ~60 % of the width (label + slider +
        // value box), the live readings the rest.
        // A narrow (portrait) panel stacks them instead.
        let (w, h) = (ui.available_width(), ui.available_height());
        if w >= SIDE_BY_SIDE_MIN_WIDTH {
            let left = (w * INPUT_SETTINGS_FRACTION).floor();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(left, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(left);
                        ui.set_max_height(h);
                        ui.set_max_height(h);
                        settings(ui, state, &SettingRow::INPUT, scroll, out);
                    },
                );
                ui.separator();
                column(ui, h, |ui| live(ui, state));
            });
        } else {
            let top = (h * INPUT_SETTINGS_FRACTION).floor();
            ui.allocate_ui(egui::vec2(w, top), |ui| {
                ui.set_max_height(top);
                settings(ui, state, &SettingRow::INPUT, scroll, out);
            });
            ui.separator();
            live(ui, state);
        }
    }
}

fn live(ui: &mut egui::Ui, state: &MenuState) {
    let m = state.monitor();
    ui.label(egui::RichText::new("Live input").strong());
    ui.horizontal_wrapped(|ui| {
        for (i, input) in CabinetInput::ALL.iter().enumerate() {
            let on = m.is_pressed(*input);
            let text = egui::RichText::new(INPUT_NAMES[i]).small();
            let text = if on {
                text.background_color(egui::Color32::from_rgb(40, 160, 60))
                    .color(egui::Color32::WHITE)
            } else {
                text.weak()
            };
            ui.label(text);
        }
    });
    let p = m.plunger();
    ui.label(format!("Plunger raw {:+.3}  rest {:+.3}", p.raw, p.rest));
    ui.add(
        egui::ProgressBar::new(p.position.clamp(0.0, 1.0))
            .text(format!("position {:.2}", p.position)),
    );
    if let Some(v) = p.last_release {
        ui.label(format!("Last release {v:.2}/s"));
    }
    let [nx, ny] = m.nudge();
    ui.label(format!("Nudge x {nx:+.3}  y {ny:+.3}"));
    ui.add(egui::ProgressBar::new((nx.abs()).clamp(0.0, 1.0)).text(format!("x {nx:+.2}")));
    ui.add(egui::ProgressBar::new((ny.abs()).clamp(0.0, 1.0)).text(format!("y {ny:+.2}")));
    ui.label(format!(
        "Flipper axes L {:.2}  R {:.2}",
        m.axis(CabinetAxis::LeftFlipper),
        m.axis(CabinetAxis::RightFlipper)
    ));
}
