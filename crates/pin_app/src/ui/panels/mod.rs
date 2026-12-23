//! One module per menu panel.
//!
//! Every panel implements [`Panel`]: its tab title, whether it is shown,
//! the setting rows the gamepad navigates (rows `1..`; row 0 is the tab bar)
//! and the egui widgets of its body. [`ALL_PANELS`] is the one list of
//! panels. Game (KP-223), Frame pacing (KP-238), Graphics (#534 KP-237)
//! and Cabinet (#539 KP-242) follow Input in that order. Physics, Audio
//! and Controls stay registered but hidden (`visible() == false`) until the M3 unit
//! that owns each fills its `panels/<name>.rs`. Hidden panels appear in no
//! tab bar, no navigation order and no snapshot.
//!
//! [`menu::Panel`](crate::ui::menu::Panel) stays the enum of the *shown*
//! panels (`Panel::ALL`, the tab order); this trait is what each of them does.

use crate::ui::config::AppConfig;
use crate::ui::menu::{
    MenuInput, MenuState, Panel as MenuPanel, QualityRow, SettingChange, SettingRow,
};
use crate::ui::view::{FOCUS_FILL, MenuView};
use pin_render::ui::egui;

mod audio;
mod cabinet;
mod controls;
mod display;
mod display_pacing;
mod game;
mod graphics;
mod graphics_trails;
mod input;
mod physics;
mod tables;

pub use audio::AudioPanel;
pub use cabinet::{CabinetPanel, REFERENCE_PLAYFIELD_M, cabinet_info_lines};
pub use controls::ControlsPanel;
pub use display::{DisplayPanel, display_rows};
pub use display_pacing::DisplayPacingPanel;
pub use game::GamePanel;
pub use graphics::GraphicsPanel;
pub use graphics_trails::TRAIL_ROWS;
pub use input::InputPanel;
pub use physics::PhysicsPanel;
pub use tables::TablesPanel;

/// What a panel needs to draw one frame of its body.
pub struct PanelCtx<'a> {
    /// The per-session view data (preview textures, scroll state).
    pub view: &'a mut MenuView,
    /// The menu state the widgets are built from.
    pub state: &'a MenuState,
    /// Whether the focused row is scrolled into view this frame (the focus
    /// just changed).
    pub scroll: bool,
    /// Inputs produced by clicks, drags and edits; applied to the state by
    /// the caller after the frame.
    pub out: &'a mut Vec<MenuInput>,
}

/// One menu panel (tab).
pub trait Panel: Sync {
    /// The tab label.
    fn title(&self) -> &'static str;

    /// Whether the panel is shown (tab bar, navigation, frames). Panels
    /// registered ahead of their unit are hidden.
    fn visible(&self) -> bool {
        true
    }

    /// The setting rows the gamepad reaches in this panel, in navigation
    /// order (menu rows `1..`). Empty for a panel whose rows are not
    /// settings (the table list).
    fn nav_rows(&self, _state: &MenuState) -> &'static [SettingRow] {
        &[]
    }

    /// Number of rows below the tab bar (defaults to the setting rows).
    fn row_count(&self, state: &MenuState) -> usize {
        self.nav_rows(state).len()
    }

    /// Draws the body of the panel (below the tab bar, above the footer).
    fn draw(&self, _ui: &mut egui::Ui, _ctx: &mut PanelCtx<'_>) {}
}

/// Every panel in registration order. Filtering out hidden panels gives
/// the tab order. A later unit fills its own
/// `panels/<name>.rs`; this list does not change when it does.
pub static ALL_PANELS: [&dyn Panel; 10] = [
    &TablesPanel,
    &DisplayPanel,
    &InputPanel,
    &GamePanel,
    &DisplayPacingPanel,
    &PhysicsPanel,
    &GraphicsPanel,
    &AudioPanel,
    &ControlsPanel,
    &CabinetPanel,
];

/// The panels that are shown, in tab order.
pub fn visible_panels() -> impl Iterator<Item = &'static dyn Panel> {
    ALL_PANELS.iter().copied().filter(|p| p.visible())
}

/// The panel behind the menu tab `p`.
pub fn panel_for(p: MenuPanel) -> &'static dyn Panel {
    match p {
        MenuPanel::Tables => &TablesPanel,
        MenuPanel::Display => &DisplayPanel,
        MenuPanel::Input => &InputPanel,
        MenuPanel::Game => &GamePanel,
        MenuPanel::Pacing => &DisplayPacingPanel,
        MenuPanel::Graphics => &GraphicsPanel,
        MenuPanel::Cabinet => &CabinetPanel,
    }
}

/// A top-down column filling the rest of a horizontal row, `h` high, whose
/// width is fixed so wrapping rows (badges) wrap inside it.
pub(super) fn column<R>(ui: &mut egui::Ui, h: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let w = ui.available_width();
    ui.allocate_ui_with_layout(
        egui::vec2(w, h),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_max_width(w);
            ui.set_max_height(h);
            add(ui)
        },
    )
    .inner
}

pub(super) fn settings(
    ui: &mut egui::Ui,
    state: &MenuState,
    rows: &[SettingRow],
    scroll: bool,
    out: &mut Vec<MenuInput>,
) {
    let cfg: &AppConfig = state.config();
    let focus = state.focus();
    // Sliders take a share of the width so label + slider + value box fit.
    ui.spacing_mut().slider_width = (ui.available_width() * 0.3).clamp(60.0, 220.0);
    egui::ScrollArea::vertical()
        .id_salt(("pin_menu_settings", state.panel().label()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new(("pin_menu_grid", state.panel().label()))
                .num_columns(2)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    for (k, row) in rows.iter().enumerate() {
                        let r = k + 1;
                        if *row == SettingRow::RenderQuality && state.panel() == MenuPanel::Graphics
                        {
                            ui.label(egui::RichText::new("Quality").strong());
                            ui.end_row();
                        }
                        if *row == SettingRow::DecodedAudioBudget {
                            ui.label(egui::RichText::new("Advanced · audio").strong().weak());
                            ui.end_row();
                        }
                        if *row == SettingRow::TableCameraPreset {
                            ui.label(egui::RichText::new("This table").strong().weak());
                            ui.end_row();
                        }
                        if *row == SettingRow::CameraDistance {
                            ui.label(
                                egui::RichText::new("Custom camera · global")
                                    .strong()
                                    .weak(),
                            );
                            ui.end_row();
                        }
                        let mut label = egui::RichText::new(row.label());
                        if focus == r {
                            label = label.background_color(FOCUS_FILL).strong();
                        }
                        let resp = ui.label(label);
                        if scroll && focus == r {
                            resp.scroll_to_me(None);
                        }
                        match row {
                            // ComboBox paints its frame even outside the scroll viewport.
                            // Keep the row height without drawing an offscreen popup button.
                            SettingRow::Quality(QualityRow::Aa | QualityRow::Reflections)
                                if !ui.is_rect_visible(resp.rect) =>
                            {
                                ui.allocate_space(ui.spacing().interact_size);
                            }
                            SettingRow::Quality(QualityRow::Aa) => {
                                graphics::anti_aliasing(ui, state, r, out)
                            }
                            SettingRow::Quality(QualityRow::Reflections) => {
                                graphics::reflections(ui, state, r, out)
                            }
                            _ => setting_control(ui, *row, r, cfg, &state.setting_text(*row), out),
                        }
                        ui.end_row();
                    }
                });
        });
}

fn setting_control(
    ui: &mut egui::Ui,
    row: SettingRow,
    r: usize,
    cfg: &AppConfig,
    text: &str,
    out: &mut Vec<MenuInput>,
) {
    if let (Some(range), Some(mut v)) = (row.range(), row.number(cfg)) {
        let before = v;
        // No `step_by`: egui anchors its grid at the range minimum and would
        // snap (and so "change") values such as the 100 ms release window
        // on every frame. Cabinet / arrow steps use the row's grid instead.
        let slider = egui::Slider::new(&mut v, range.min..=range.max);
        let slider = if range.step >= 1.0 {
            slider.integer()
        } else {
            slider
        };
        let resp = ui.add(slider);
        // The slider reports `changed` when it merely snaps the stored value
        // to its step grid (float rounding); only a real move is an edit, so
        // drawing a frame never steals the focus.
        if resp.changed()
            && (v - before).abs() > range.step * 1e-3
            && let Some(ch) = SettingChange::number(row, v)
        {
            out.push(MenuInput::FocusRow(r));
            out.push(MenuInput::Set(ch));
        }
    } else if matches!(row, SettingRow::Wireframe | SettingRow::ShowPip) {
        let pip = row == SettingRow::ShowPip;
        let mut on = if pip { cfg.show_pip } else { cfg.wireframe };
        if ui.checkbox(&mut on, text).changed() {
            out.push(MenuInput::FocusRow(r));
            out.push(MenuInput::Set(if pip {
                SettingChange::ShowPip(on)
            } else {
                SettingChange::Wireframe(on)
            }));
        }
    } else {
        ui.horizontal(|ui| {
            if ui.small_button("<").clicked() {
                out.push(MenuInput::FocusRow(r));
                out.push(MenuInput::Left);
            }
            ui.label(text);
            if ui.small_button(">").clicked() {
                out.push(MenuInput::FocusRow(r));
                out.push(MenuInput::Right);
            }
        });
    }
}
