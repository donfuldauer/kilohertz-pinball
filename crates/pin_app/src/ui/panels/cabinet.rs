//! The Cabinet panel (#539 KP-242): home-cabinet display layout.
//!
//! Rows ([`SettingRow::CABINET`], gamepad order): Suggest layout (applies
//! the layout suggested for the connected displays), the layout preset, the
//! display mode, each role's monitor, rotation and mirror, the playfield
//! panel's physical size and the viewer's eye point. Above them a read-only
//! summary lists the connected displays (pixel size, position and the
//! reported physical size) and what the playfield panel shows at true
//! scale. Rotations, mirrors, panel size and eye point apply live; the
//! monitors and the mode apply at the next start, as on the Display panel.

use super::{Panel, PanelCtx, settings};
use crate::orchestrator::{CameraRig, ScreenRotation};
use crate::ui::menu::{MenuState, Panel as MenuPanel, SettingRow};
use pin_render::topology::SurfaceRole;
use pin_render::ui::egui;

/// A standard full-size playfield `[width, length]` in metres (20.5 by 42
/// inches), the reference the panel's crop line is computed for.
pub const REFERENCE_PLAYFIELD_M: [f32; 2] = [0.5207, 1.0668];

/// The cabinet panel (menu tab "Cabinet", after Graphics).
#[derive(Copy, Clone, Debug, Default)]
pub struct CabinetPanel;

/// The read-only lines of the cabinet panel for `state`: one per connected
/// display (`Monitor n: W x H at (x, y)` with its reported size), the
/// suggested layout, the true-scale line (the panel size in use and where
/// it comes from) and, when a [`REFERENCE_PLAYFIELD_M`] playfield does not
/// fit the panel at 1:1, the crop; last, the note that the playfield
/// rotation and mirror apply with the Cabinet camera only (with another
/// camera preset the playfield window ignores them). Native feedback
/// preferences, effective state and safety limits follow these display lines.
pub fn cabinet_info_lines(state: &MenuState) -> Vec<String> {
    let mut out = Vec::new();
    let reports = state.display_reports();
    if reports.is_empty() {
        out.push("No displays reported".to_owned());
    }
    for r in reports {
        let b = r.info.bounds;
        let size = match r.physical_mm {
            Some([w, h]) => format!(", {w:.0} x {h:.0} mm reported"),
            None => ", size not reported".to_owned(),
        };
        out.push(format!(
            "Monitor {}: {} x {} at ({}, {}){size}",
            r.info.index.saturating_add(1),
            b.w,
            b.h,
            b.x,
            b.y
        ));
    }
    if let Some(s) = state.suggested_layout() {
        out.push(format!("Suggested: {}", s.preset.name));
    }
    let cab = &state.config().cabinet;
    match cab.panel_mm(state.reported_playfield_mm()) {
        Some([w, h]) => {
            let source = if cab.entered_panel_mm().is_some() {
                "entered"
            } else {
                "reported"
            };
            out.push(format!(
                "True scale: playfield panel {w:.0} x {h:.0} mm ({source})"
            ));
            let pf = state.config().playfield_display as usize;
            let aspect = reports
                .iter()
                .find(|r| r.info.index == pf)
                .filter(|r| r.info.bounds.h > 0)
                .map_or(w / h, |r| r.info.bounds.w as f32 / r.info.bounds.h as f32);
            if let Some(panel) = CameraRig::panel_from_mm([w, h]) {
                let rotation = ScreenRotation::from(cab.rotation(SurfaceRole::Playfield));
                let crop =
                    CameraRig::true_scale_crop_m(REFERENCE_PLAYFIELD_M, rotation, panel, aspect);
                if crop[0] > 0.0 || crop[1] > 0.0 {
                    out.push(format!(
                        "A {:.0} x {:.0} mm playfield is cropped by {:.0} mm across and {:.0} mm \
                         up the screen at 1:1",
                        REFERENCE_PLAYFIELD_M[0] * 1000.0,
                        REFERENCE_PLAYFIELD_M[1] * 1000.0,
                        crop[0] * 1000.0,
                        crop[1] * 1000.0
                    ));
                }
            }
        }
        None => out.push("No panel size: the Cabinet camera fits the playfield".to_owned()),
    }
    out.push(
        "Playfield rotation and mirror apply with the Cabinet camera only; monitors apply at \
         the next start"
            .to_owned(),
    );
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    feedback_lines(state, &mut out);
    out
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn feedback_lines(state: &MenuState, out: &mut Vec<String>) {
    use crate::feedback::{FeedbackStatus, HARDWARE_STATUS, parse_bindings};
    let info = &state.feedback;
    let config = &state.config().cabinet;
    let preference = state.setting_text(SettingRow::FeedbackEnabled);
    let saved = if info.unconfirmed {
        "Save failed or consent unconfirmed. Enable again to retry."
    } else if info.cleanup_warning {
        "Saved. Pending marker may return after restart."
    } else if info.save_failed {
        "Save failed. Old settings may remain on disk."
    } else {
        "Saved or default settings"
    };
    out.push(format!("USB feedback preference {preference}  ·  {saved}"));
    let mut reasons = Vec::new();
    match info.status.unwrap_or(FeedbackStatus::Off) {
        FeedbackStatus::Fault => reasons.push("fault latched for this run"),
        FeedbackStatus::NoTelemetry => reasons.push("no telemetry sender"),
        FeedbackStatus::NoMap => reasons.push("no table map"),
        FeedbackStatus::NoBindings => reasons.push("no bindings"),
        FeedbackStatus::InvalidBindings => reasons.push("invalid or ambiguous binding"),
        FeedbackStatus::Paused => reasons.push("paused"),
        FeedbackStatus::Absent => reasons.push("no compatible device found"),
        FeedbackStatus::Off => reasons.push("off"),
        FeedbackStatus::Armed => out.push("Worker armed  ·  may still be synchronizing".to_owned()),
    }
    if !state.config().telemetry.enabled && !reasons.contains(&"no telemetry sender") {
        reasons.push("telemetry disabled");
    }
    if info.held && !reasons.contains(&"paused") {
        reasons.push("paused");
    }
    if !info.map.present && !reasons.contains(&"no table map") {
        reasons.push("no table map");
    } else if info.map.invalid {
        reasons.push("invalid table map");
    } else if config.feedback_bindings.is_empty() && !reasons.contains(&"no bindings") {
        reasons.push("no bindings");
    } else if !config.feedback_bindings.is_empty()
        && info.map.present
        && !parse_bindings(&config.feedback_bindings).is_some_and(|b| info.map.accepts(&b))
        && !reasons.contains(&"invalid or ambiguous binding")
    {
        reasons.push("missing or ambiguous binding");
    }
    if !config.feedback_enabled && !reasons.contains(&"off") {
        reasons.push("off");
    }
    if !reasons.is_empty() {
        out.push(format!("Output inactive  ·  {}", reasons.join(" / ")));
    }
    if info.refused {
        out.push("Cannot enable. Assign valid, unique mapped outputs first.".to_owned());
    }
    out.push(format!(
        "USB relays  ·  {HARDWARE_STATUS}  ·  binary pulses up to 100 ms, then 100 ms off"
    ));
    out.push(
        "Use current protection, a watchdog and independent cutoff. Never drive loads directly."
            .to_owned(),
    );
}

impl Panel for CabinetPanel {
    fn title(&self) -> &'static str {
        MenuPanel::Cabinet.label()
    }

    fn visible(&self) -> bool {
        true
    }

    fn nav_rows(&self, _state: &MenuState) -> &'static [SettingRow] {
        &SettingRow::CABINET
    }

    fn row_count(&self, state: &MenuState) -> usize {
        self.nav_rows(state).len()
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for line in cabinet_info_lines(ctx.state) {
                ui.label(egui::RichText::new(line).small().strong());
            }
        });
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        for line in cabinet_info_lines(ctx.state) {
            ui.label(egui::RichText::new(line).weak());
        }
        ui.separator();
        settings(ui, ctx.state, self.nav_rows(ctx.state), ctx.scroll, ctx.out);
    }
}
