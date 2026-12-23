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

use super::{Panel, PanelCtx};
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        cabinet_settings(ui, self.nav_rows(ctx.state), ctx);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        super::settings(ui, ctx.state, self.nav_rows(ctx.state), ctx.scroll, ctx.out);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn cabinet_settings(ui: &mut egui::Ui, rows: &[SettingRow], ctx: &mut PanelCtx<'_>) {
    let panel = ctx.state.panel().label();
    let area = ("pin_menu_settings", panel);
    let height_id = ui.make_persistent_id(area).with("viewport_height");
    ui.spacing_mut().slider_width = (ui.available_width() * 0.3).clamp(60.0, 220.0);
    egui::ScrollArea::vertical()
        .id_salt(area)
        .auto_shrink([false, false])
        .animated(false)
        .show(ui, |ui| {
            // A refusal can add a summary line without moving focus. Otherwise
            // leave a deliberate wheel scroll alone until focus changes.
            let clip = ui.clip_rect();
            let shrank = ui.ctx().data_mut(|data| {
                let height = data.get_temp_mut_or(height_id, f32::INFINITY);
                clip.height() < std::mem::replace(height, clip.height())
            });
            let mut target = None;
            egui::Grid::new(("pin_menu_grid", panel))
                .num_columns(2)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    for (k, &row) in rows.iter().enumerate() {
                        let r = k + 1;
                        let focused = ctx.state.focus() == r;
                        let start = ui.cursor().min;
                        let mut label = egui::RichText::new(row.label());
                        if focused {
                            label = label.background_color(super::FOCUS_FILL).strong();
                        }
                        ui.label(label);
                        super::setting_control(
                            ui,
                            row,
                            r,
                            ctx.state.config(),
                            &ctx.state.setting_text(row),
                            ctx.out,
                        );
                        if focused && (ctx.scroll || shrank) {
                            // Include the control even when taller than its label.
                            let bounds = egui::Rect::from_min_max(start, ui.min_rect().max);
                            if bounds.top() < clip.top() || bounds.bottom() > clip.bottom() {
                                target = Some(bounds);
                            }
                        }
                        ui.end_row();
                    }
                });

            let Some(bounds) = target else { return };
            let gui = ui.ctx();
            // MenuView applies widget inputs on every pass. Never replay an
            // interaction or replace its returned inputs with an empty pass.
            if !ctx.out.is_empty()
                || gui.dragged_id().is_some()
                || gui.egui_is_using_pointer()
                || gui.text_edit_focused()
                || ui.input(|i| {
                    !i.raw.events.is_empty()
                        || !i.events.is_empty()
                        || !i.keys_down.is_empty()
                        || i.pointer.any_down()
                        || i.is_scrolling()
                })
            {
                return;
            }
            ui.scroll_to_rect(bounds, None);
            // The new offset takes effect at ScrollArea::end. Use the Grid's
            // sizing pass if already requested, or one extra layout to paint it.
            if gui.current_pass_index() == 0
                && !gui.will_discard()
                && gui.options(|options| options.max_passes.get() > 1)
            {
                gui.request_discard("Reveal the focused Cabinet control");
            }
        });
}

/// #542 B / AC4 / R12. Check the frame returned by the menu before tessellation.
/// The window and virtual gamepad checks cover presentation and routing.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::{MenuPanel, MenuState, cabinet_info_lines, egui};
    use crate::ui::menu::{MenuInput, UiCommand};
    use crate::ui::view::{FOCUS_FILL, MenuView};
    use pin_render::topology::{DisplayInfo, DisplayReport, Rect};
    use pin_render::ui::{overlay_style, raw_input};

    struct Label {
        text: String,
        rect: egui::Rect,
        clip: egui::Rect,
        focused: bool,
    }

    #[derive(Default)]
    struct Frame {
        labels: Vec<Label>,
        fills: Vec<(egui::Rect, egui::Rect)>,
        passes: usize,
    }

    impl Frame {
        fn collect(&mut self, shape: &egui::Shape, clip: egui::Rect) {
            match shape {
                egui::Shape::Text(t) => self.labels.push(Label {
                    text: t.galley.text().to_owned(),
                    rect: t.galley.rect.translate(t.pos.to_vec2()),
                    clip,
                    focused: t
                        .galley
                        .job
                        .sections
                        .iter()
                        .any(|s| s.format.background == FOCUS_FILL),
                }),
                egui::Shape::Rect(r) if r.fill != egui::Color32::TRANSPARENT => {
                    self.fills.push((r.rect, clip));
                }
                egui::Shape::Vec(shapes) => {
                    for child in shapes {
                        self.collect(child, clip);
                    }
                }
                _ => {}
            }
        }

        fn visible(&self, text: &str, y: Option<f32>) -> &Label {
            let mut matches = self.labels.iter().filter(|l| {
                l.text == text && y.is_none_or(|y| l.rect.top() <= y && y <= l.rect.bottom())
            });
            let label = matches
                .next()
                .unwrap_or_else(|| panic!("missing {text} at {y:?}"));
            assert!(matches.next().is_none(), "duplicate {text} at {y:?}");
            let Label { rect, clip, .. } = label;
            assert!(
                rect.is_positive() && clip.contains_rect(*rect),
                "{text} {rect:?} outside {clip:?}"
            );
            label
        }

        // Match by the label's center line: several rows can say Unbound.
        fn row(&self, name: &str, value: &str) -> (egui::Rect, egui::Rect, egui::Pos2) {
            let label = self.visible(name, None);
            assert!(label.focused, "missing highlight on {name}");
            let y = Some(label.rect.center().y);
            let left = self.visible("<", y);
            let middle = self.visible(value, y);
            let right = self.visible(">", y);
            assert!(label.rect.right() < left.rect.left());
            assert!(left.rect.right() < middle.rect.left());
            assert!(middle.rect.right() < right.rect.left());
            assert_eq!(middle.clip, label.clip);
            for arrow in [left, right] {
                assert_eq!(arrow.clip, label.clip);
                // The glyph alone can survive a partially clipped button.
                assert!(
                    self.fills.iter().any(|(button, clip)| {
                        *clip == label.clip
                            && button.contains(arrow.rect.center())
                            && !button.contains(middle.rect.center())
                            && clip.contains_rect(*button)
                    }),
                    "missing or clipped {} button for {name}",
                    arrow.text
                );
            }
            (label.rect, label.clip, right.rect.center())
        }
    }

    struct Screen {
        ctx: egui::Context,
        view: MenuView,
        menu: MenuState,
    }

    impl Screen {
        fn usb() -> Self {
            let ctx = egui::Context::default();
            overlay_style(&ctx);
            let mut menu = MenuState::default();
            menu.set_display_reports(vec![DisplayReport {
                info: DisplayInfo {
                    index: 0,
                    bounds: Rect::new(0, 0, 800, 600),
                    refresh_hz: 60.0,
                    content_scale: 1.0,
                },
                physical_mm: None,
            }]);
            menu.apply(MenuInput::Toggle);
            for _ in 0..6 {
                menu.apply(MenuInput::Right);
            }
            assert_eq!((menu.panel(), menu.row_count()), (MenuPanel::Cabinet, 27));
            let mut screen = Self {
                ctx,
                view: MenuView::new(),
                menu,
            };
            screen.idle(); // initial Grid sizing on the tab bar
            for _ in 0..18 {
                screen.menu.apply(MenuInput::Down);
            }
            // Settle only the starting selection, never the frame under test.
            // The previous animation took up to 0.3 s at the default 60 Hz step.
            for _ in 0..20 {
                screen.idle();
            }
            assert_eq!(screen.menu.focus(), 18);
            assert!(screen.menu.config().cabinet.feedback_bindings.is_empty());
            screen
        }

        fn draw(&mut self, events: Vec<egui::Event>, expected: &[MenuInput]) -> Frame {
            let config = self.menu.config().clone();
            let raw = raw_input([800, 600], 1.0, events, None);
            let (output, inputs) = self.view.run_frame(&self.ctx, raw, &mut self.menu);
            assert_eq!(inputs, expected);
            assert_eq!(self.menu.config(), &config);
            assert!(!self.menu.config().cabinet.feedback_enabled);
            assert!(!self.menu.feedback.edited);
            // A snapshot may already have a command. Never replay or drain it.
            assert_eq!(self.menu.pending_commands(), &[UiCommand::MenuOpened]);
            let mut frame = Frame {
                passes: output.platform_output.num_completed_passes,
                ..Frame::default()
            };
            for c in &output.shapes {
                frame.collect(&c.shape, c.clip_rect);
            }
            output.drop_without_applying_deltas();
            frame
        }

        fn idle(&mut self) -> Frame {
            self.draw(Vec::new(), &[])
        }
    }

    #[test]
    fn cabinet_focus_reveals_each_output_on_its_first_frame() {
        let mut screen = Screen::usb();
        screen.idle().row("USB feedback", "Off");
        for n in 1..=8 {
            screen.menu.apply(MenuInput::Down);
            let frame = screen.idle();
            assert_eq!(screen.menu.focus(), 18 + n);
            frame.row(&format!("Output {n}"), "Unbound");
        }
        let last = screen.idle().row("Output 8", "Unbound");
        for _ in 0..3 {
            screen.menu.apply(MenuInput::Down);
            let frame = screen.idle();
            assert_eq!(screen.menu.focus(), 26);
            assert_eq!(frame.passes, 1);
            assert_eq!(frame.row("Output 8", "Unbound"), last);
        }
        for r in (1..26).rev() {
            screen.menu.apply(MenuInput::Up);
            let frame = screen.idle();
            assert_eq!(screen.menu.focus(), r);
            match r {
                19..=25 => {
                    frame.row(&format!("Output {}", r - 18), "Unbound");
                }
                18 => {
                    frame.row("USB feedback", "Off");
                }
                _ => {
                    let name = screen.menu.focused_setting().unwrap().label();
                    assert!(frame.visible(name, None).focused, "{name}");
                }
            }
        }
    }

    #[test]
    fn cabinet_refusal_reveals_usb_once_and_respects_wheel_scroll() {
        let mut screen = Screen::usb();
        let before = screen.idle().row("USB feedback", "Off");
        let summary = cabinet_info_lines(&screen.menu);
        screen.menu.apply(MenuInput::Right);
        assert!(screen.menu.feedback.refused);
        let refused = screen.idle();
        assert_eq!(screen.menu.focus(), 18);
        let after = refused.row("USB feedback", "Off");
        assert!(after.1.height() < before.1.height());
        let lines = cabinet_info_lines(&screen.menu);
        assert_eq!(lines.len(), summary.len() + 1);
        let warning = lines.iter().find(|s| !summary.contains(s)).unwrap();
        assert!(!warning.is_empty());
        assert!(refused.visible(warning, None).rect.bottom() <= after.1.top());
        let stable = screen.idle();
        assert_eq!(stable.passes, 1);
        assert_eq!(stable.row("USB feedback", "Off"), after);

        // Move the list down past the focused row. An unchanged redraw must
        // keep the user's new position even though the selection is now hidden.
        let anchor = "Eye point x (m)";
        let original = stable.visible(anchor, None).rect;
        let wheel = |phase, dy| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            phase,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: egui::Modifiers::NONE,
        };
        screen.draw(
            vec![
                egui::Event::PointerMoved(after.1.center()),
                wheel(egui::TouchPhase::Start, 0.0),
                wheel(egui::TouchPhase::Move, 48.0),
            ],
            &[],
        );
        let scrolled = screen.draw(vec![wheel(egui::TouchPhase::End, 0.0)], &[]);
        let moved = scrolled.visible(anchor, None).rect;
        assert!(moved.top() - original.top() > after.1.bottom() - after.0.top());
        for _ in 0..2 {
            let steady = screen.idle();
            assert_eq!(steady.passes, 1);
            assert_eq!(steady.visible(anchor, None).rect, moved);
            assert_eq!(screen.menu.focus(), 18);
            assert!(screen.menu.feedback.refused);
        }
        screen.menu.apply(MenuInput::Down);
        screen.idle().row("Output 1", "Unbound");
    }

    #[test]
    fn cabinet_pointer_edit_emits_once_during_focus_changes() {
        let mut screen = Screen::usb();
        let (_, _, pos) = screen.idle().row("USB feedback", "Off");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        screen.draw(vec![egui::Event::PointerMoved(pos), button(true)], &[]);
        screen.menu.apply(MenuInput::Down);
        assert_eq!(screen.idle().passes, 1, "pointer held");
        screen.menu.apply(MenuInput::Down);
        let click = screen.draw(
            vec![button(false)],
            &[MenuInput::FocusRow(18), MenuInput::Right],
        );
        assert_eq!(click.passes, 1);
        assert_eq!(screen.menu.focus(), 18);
        assert!(screen.menu.feedback.refused);
        screen.idle().row("USB feedback", "Off");
        assert_eq!(screen.idle().passes, 1);
    }
}
