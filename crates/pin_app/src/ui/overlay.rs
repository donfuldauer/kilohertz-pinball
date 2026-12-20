//! The menu painted over the running game (Subphase 4.4
//! deliverable 1), on the render thread.
//!
//! * [`MenuFrames`] (GPU-free): the latest menu state received from the
//!   main thread ([`MenuShare`](super::MenuShare)) and an egui context;
//!   while the menu is open it lays out one [`MenuView`] frame per call
//!   at [`MENU_PIXELS_PER_POINT`] × the state's `ui_scale` pixels per point
//!   ([`effective_pixels_per_point`]), centred in
//!   [`menu_panel_rect_px`](pin_render::ui::menu_panel_rect_px). A closed
//!   menu produces nothing.
//! * [`MenuOverlay`]: [`MenuFrames`] plus `pin_render`'s
//!   [`OverlayPainter`] for one target format, in the style of the
//!   profiler HUD (`orchestrator::hud`): it paints over the frame already
//!   recorded into the encoder, loading (not clearing) it, after the table
//!   and before the present. A closed menu records no pass at all, so
//!   frames are unchanged.
//! * [`MenuDebugHooks`]: the overlay in the `SurfaceSet` debug view (no
//!   table loaded), wrapping the profiler's debug-view hooks.
//!
//! Pointer input is not forwarded to egui: the menu is driven by the
//! keyboard and controller through [`MenuInput`](super::MenuInput) on the
//! main thread, and the render thread only shows the state it receives.
//!
//! Pause (KP-223): with the app's pause state attached
//! ([`MenuFrames::set_pause`], [`MenuOverlay::set_pause`]) a paused game
//! gets a PAUSED banner centred over the playfield
//! ([`pause_banner_rect_px`]), and a running resume countdown its seconds
//! below the word ([`PauseBanner`]); an open menu is drawn on top of it.
//! The table and displays below hold their last frame because the paused
//! simulation publishes no new snapshot; the cameras and the menu stay
//! live.

use super::menu::MenuState;
use super::view::MenuView;
use crate::orchestrator::pause::PauseState;
use pin_render::gpu::{SurfaceFrameHooks, wgpu};
use pin_render::topology::SurfaceRole;
use pin_render::ui::{
    OverlayFrame, OverlayPainter, effective_pixels_per_point, egui, overlay_style, raw_input,
};
use std::sync::Arc;

/// Pixels per point the overlay is laid out at (the render thread does not
/// know the display's content scale; 1 matches the HUD).
pub const MENU_PIXELS_PER_POINT: f32 = 1.0;

/// The pause banner's text.
pub const PAUSED_TEXT: &str = "PAUSED";
/// Widest pause banner, points.
pub const PAUSE_BANNER_MAX_WIDTH: f32 = 480.0;
/// Pause banner width as a fraction of the target width (capped at
/// [`PAUSE_BANNER_MAX_WIDTH`]).
pub const PAUSE_BANNER_WIDTH_FRACTION: f32 = 0.6;
/// Pause banner height without a countdown, points.
pub const PAUSE_BANNER_HEIGHT: f32 = 110.0;
/// Pause banner height with a countdown line, points.
pub const PAUSE_BANNER_COUNTDOWN_HEIGHT: f32 = 190.0;
/// Pause banner fill (dark, mostly opaque).
pub const PAUSE_BANNER_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(6, 8, 12, 220);
/// Colour of the word PAUSED.
pub const PAUSE_TEXT_COLOR: egui::Color32 = egui::Color32::WHITE;
/// Colour of the countdown line.
pub const PAUSE_COUNTDOWN_COLOR: egui::Color32 = egui::Color32::from_rgb(255, 196, 64);

/// What the pause banner shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PauseBanner {
    /// The game is paused.
    Paused,
    /// The game resumes after this many whole seconds.
    Countdown(u8),
}

impl PauseBanner {
    /// The banner of `pause` now (`None`: running, nothing to show).
    #[must_use]
    pub fn of(pause: &PauseState) -> Option<PauseBanner> {
        match pause.countdown_remaining_s() {
            Some(s) => Some(PauseBanner::Countdown(s)),
            None => pause.is_paused().then_some(PauseBanner::Paused),
        }
    }

    /// The countdown line ("Resuming in 2"), `None` for a plain pause.
    #[must_use]
    pub fn countdown_text(self) -> Option<String> {
        match self {
            PauseBanner::Paused => None,
            PauseBanner::Countdown(s) => Some(format!("Resuming in {s}")),
        }
    }
}

/// The pause banner in points on a `screen` of points: centred,
/// [`PAUSE_BANNER_WIDTH_FRACTION`] of its width (at most
/// [`PAUSE_BANNER_MAX_WIDTH`]), [`PAUSE_BANNER_HEIGHT`] high
/// ([`PAUSE_BANNER_COUNTDOWN_HEIGHT`] with a countdown), never taller than
/// the screen.
#[must_use]
pub fn pause_banner_rect(screen: egui::Rect, countdown: bool) -> egui::Rect {
    let w = (screen.width() * PAUSE_BANNER_WIDTH_FRACTION).min(PAUSE_BANNER_MAX_WIDTH);
    let h = if countdown {
        PAUSE_BANNER_COUNTDOWN_HEIGHT
    } else {
        PAUSE_BANNER_HEIGHT
    }
    .min(screen.height());
    egui::Rect::from_center_size(screen.center(), egui::vec2(w.max(0.0), h.max(0.0)))
}

/// [`pause_banner_rect`] in pixels `[x0, y0, x1, y1]` for a target of
/// `size_px` laid out at `pixels_per_point` (outward-rounded, clamped to
/// the target).
#[must_use]
pub fn pause_banner_rect_px(size_px: [u32; 2], pixels_per_point: f32, countdown: bool) -> [u32; 4] {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let screen = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(size_px[0] as f32 / ppp, size_px[1] as f32 / ppp),
    );
    let r = pause_banner_rect(screen, countdown);
    let clamp = |v: f32, max: u32| (v.max(0.0) as u32).min(max);
    [
        clamp((r.min.x * ppp).floor(), size_px[0]),
        clamp((r.min.y * ppp).floor(), size_px[1]),
        clamp((r.max.x * ppp).ceil(), size_px[0]),
        clamp((r.max.y * ppp).ceil(), size_px[1]),
    ]
}

/// Paints `banner` into the root `ui` of a pass (below anything drawn
/// later, such as the menu).
fn paint_pause_banner(ui: &egui::Ui, banner: PauseBanner) {
    let countdown = banner.countdown_text();
    let rect = pause_banner_rect(ui.ctx().content_rect(), countdown.is_some());
    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::same(8), PAUSE_BANNER_FILL);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(8),
        egui::Stroke::new(2.0, PAUSE_TEXT_COLOR),
        egui::StrokeKind::Inside,
    );
    let word_y = rect.min.y + PAUSE_BANNER_HEIGHT * 0.5;
    painter.text(
        egui::pos2(rect.center().x, word_y),
        egui::Align2::CENTER_CENTER,
        PAUSED_TEXT,
        egui::FontId::proportional(64.0),
        PAUSE_TEXT_COLOR,
    );
    if let Some(text) = countdown {
        painter.text(
            egui::pos2(rect.center().x, rect.min.y + PAUSE_BANNER_HEIGHT + 30.0),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(40.0),
            PAUSE_COUNTDOWN_COLOR,
        );
    }
}

/// The GPU-free half of the overlay: the shown state and the egui context.
pub struct MenuFrames {
    ctx: egui::Context,
    view: MenuView,
    state: Option<MenuState>,
    frames: u64,
    pause: Option<Arc<PauseState>>,
}

impl std::fmt::Debug for MenuFrames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuFrames")
            .field("open", &self.is_open())
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

impl Default for MenuFrames {
    fn default() -> Self {
        MenuFrames::new()
    }
}

impl MenuFrames {
    /// No state yet (nothing is shown).
    #[must_use]
    pub fn new() -> MenuFrames {
        let ctx = egui::Context::default();
        overlay_style(&ctx);
        MenuFrames {
            ctx,
            view: MenuView::new(),
            state: None,
            frames: 0,
            pause: None,
        }
    }

    /// Attaches the app's pause state (KP-223): from the next frame on a
    /// paused game shows the PAUSED banner ([`PauseBanner`]). `None`
    /// detaches it.
    pub fn set_pause(&mut self, pause: Option<Arc<PauseState>>) {
        self.pause = pause;
    }

    /// The pause banner shown now (`None`: no pause state, or running).
    #[must_use]
    pub fn pause_banner(&self) -> Option<PauseBanner> {
        self.pause.as_deref().and_then(PauseBanner::of)
    }

    /// Whether a frame has anything to draw: an open menu or a pause
    /// banner.
    #[must_use]
    pub fn shows_anything(&self) -> bool {
        self.is_open() || self.pause_banner().is_some()
    }

    /// Shows `state` from the next frame on.
    pub fn set_state(&mut self, state: MenuState) {
        self.state = Some(state);
    }

    /// The shown state.
    #[must_use]
    pub fn state(&self) -> Option<&MenuState> {
        self.state.as_ref()
    }

    /// Whether the shown state is an open menu.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state.as_ref().is_some_and(MenuState::is_open)
    }

    /// Frames laid out so far.
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// One tessellated overlay frame for a target of `size_px`, or `None`
    /// when there is nothing to show (menu closed and no pause banner) or
    /// the target is empty. The frame is laid out at
    /// [`effective_pixels_per_point`]`(`[`MENU_PIXELS_PER_POINT`]`, ui_scale)`
    /// with the shown state's `ui_scale` (applied live), so its panel is
    /// `menu_panel_rect_px(size_px, that ppp)` and the pause banner
    /// [`pause_banner_rect_px`]`(size_px, that ppp, countdown)`. The
    /// banner is painted first, the open menu over it. The inputs the
    /// widgets produce are dropped: the main thread owns the menu (no
    /// pointer input reaches this context).
    pub fn frame(&mut self, size_px: [u32; 2]) -> Option<OverlayFrame> {
        let banner = self.pause_banner();
        if (!self.is_open() && banner.is_none()) || size_px[0] == 0 || size_px[1] == 0 {
            return None;
        }
        let scale = self.state.as_ref().map_or(1.0, |s| s.config().ui_scale);
        let ppp = effective_pixels_per_point(MENU_PIXELS_PER_POINT, scale);
        let raw = raw_input(size_px, ppp, Vec::new(), None);
        let (view, state) = (&mut self.view, &mut self.state);
        let out = self.ctx.run_ui(raw, |ui| {
            if let Some(b) = banner {
                paint_pause_banner(ui, b);
            }
            if let Some(state) = state.as_mut() {
                let _inputs = view.show(ui, state);
            }
        });
        self.frames += 1;
        Some(OverlayFrame::new(&self.ctx, out))
    }
}

/// The menu painted over a playfield target of one format.
pub struct MenuOverlay {
    frames: MenuFrames,
    painter: OverlayPainter,
    device: wgpu::Device,
    paints: u64,
}

impl std::fmt::Debug for MenuOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuOverlay")
            .field("frames", &self.frames)
            .field("format", &self.painter.format())
            .field("paints", &self.paints)
            .finish_non_exhaustive()
    }
}

impl MenuOverlay {
    /// An overlay for targets of `format` (check it with
    /// [`hud_format_supported`](crate::orchestrator::hud_format_supported)
    /// first), showing nothing until a state arrives.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> MenuOverlay {
        MenuOverlay {
            frames: MenuFrames::new(),
            painter: OverlayPainter::new(device, format),
            device: device.clone(),
            paints: 0,
        }
    }

    /// The target format.
    #[must_use]
    pub fn format(&self) -> wgpu::TextureFormat {
        self.painter.format()
    }

    /// Shows `state` from the next paint on.
    pub fn set_state(&mut self, state: MenuState) {
        self.frames.set_state(state);
    }

    /// Attaches the app's pause state ([`MenuFrames::set_pause`], KP-223).
    pub fn set_pause(&mut self, pause: Option<Arc<PauseState>>) {
        self.frames.set_pause(pause);
    }

    pub(crate) fn attach_table(
        &mut self,
        table: Option<std::sync::Arc<crate::orchestrator::TableVisuals>>,
    ) {
        self.frames.view.table = table;
    }

    /// Whether the overlay has something to paint: the shown state is an
    /// open menu, or the game is paused (the PAUSED banner, KP-223). The
    /// presenters paint the overlay only then, so frames of a running game
    /// with a closed menu are unchanged.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.frames.shows_anything()
    }

    /// Frames painted so far.
    #[must_use]
    pub fn paints(&self) -> u64 {
        self.paints
    }

    /// Records the menu (and the pause banner) over `target` (`size`
    /// pixels, this overlay's format) into `encoder` when there is
    /// something to show ([`is_open`](Self::is_open)); returns whether it
    /// painted. A closed menu of a running game records nothing. Submit
    /// `encoder` before the next paint.
    pub fn paint(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) -> bool {
        let Some(frame) = self.frames.frame([size.0, size.1]) else {
            return false;
        };
        let extra = self.painter.paint(
            &self.device,
            queue,
            encoder,
            target,
            [size.0, size.1],
            frame,
        );
        // The menu uses no egui paint callbacks.
        debug_assert!(extra.is_empty(), "menu paint produced callback commands");
        self.paints += 1;
        true
    }
}

/// The menu overlay for a playfield drawn in `format` on `ctx`'s device:
/// `None`, with one stderr note, when there is no playfield (`None`) or the
/// egui pipeline cannot draw onto that format
/// ([`hud_format_supported`](crate::orchestrator::hud_format_supported),
/// as for the profiler HUD). The game then runs without a visible menu (it
/// still opens and consumes inputs).
#[must_use]
pub fn menu_overlay_for(
    ctx: &pin_render::gpu::GpuContext,
    format: Option<wgpu::TextureFormat>,
) -> Option<MenuOverlay> {
    match format {
        Some(f)
            if crate::orchestrator::hud_format_supported(
                f,
                ctx.adapter().get_texture_format_features(f),
            ) =>
        {
            Some(MenuOverlay::new(ctx.device(), f))
        }
        Some(f) => {
            eprintln!(
                "pin_app: menu: the playfield format {f:?} cannot take the overlay; the menu is \
                 not drawn"
            );
            None
        }
        None => {
            eprintln!("pin_app: menu: no playfield surface; the menu is not drawn");
            None
        }
    }
}

/// The debug view's frame hooks with the menu painted last over the
/// playfield: every call goes to `inner` (the profiler's
/// `DebugViewHooks`, when there are any), then the open menu is painted.
pub struct MenuDebugHooks<'a> {
    inner: Option<&'a mut dyn SurfaceFrameHooks>,
    menu: &'a mut MenuOverlay,
}

impl<'a> MenuDebugHooks<'a> {
    /// `menu` over the frames of `inner` (or of the plain debug view).
    pub fn new(
        inner: Option<&'a mut dyn SurfaceFrameHooks>,
        menu: &'a mut MenuOverlay,
    ) -> MenuDebugHooks<'a> {
        MenuDebugHooks { inner, menu }
    }
}

impl SurfaceFrameHooks for MenuDebugHooks<'_> {
    fn begin_frame(&mut self) {
        if let Some(h) = self.inner.as_deref_mut() {
            h.begin_frame();
        }
    }

    fn wrap_submit(
        &mut self,
        frame: wgpu::CommandBuffer,
    ) -> arrayvec::ArrayVec<wgpu::CommandBuffer, 3> {
        match self.inner.as_deref_mut() {
            Some(h) => h.wrap_submit(frame),
            None => {
                let mut one = arrayvec::ArrayVec::new();
                one.push(frame);
                one
            }
        }
    }

    fn overlay(
        &mut self,
        role: SurfaceRole,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size_px: (u32, u32),
    ) {
        if let Some(h) = self.inner.as_deref_mut() {
            h.overlay(role, queue, encoder, view, size_px);
        }
        if role == SurfaceRole::Playfield {
            self.menu.paint(queue, encoder, view, size_px);
        }
    }

    fn end_frame(&mut self, submit: &mut dyn FnMut(wgpu::CommandBuffer)) {
        if let Some(h) = self.inner.as_deref_mut() {
            h.end_frame(submit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{AppConfig, MenuInput};

    #[test]
    fn closed_or_empty_menu_lays_out_nothing() {
        let mut f = MenuFrames::default();
        assert!(f.state().is_none() && !f.is_open());
        assert!(f.frame([640, 480]).is_none());
        f.set_state(MenuState::new(AppConfig::default()));
        assert!(f.frame([640, 480]).is_none());
        let mut open = MenuState::default();
        open.apply(MenuInput::Toggle);
        f.set_state(open);
        assert!(f.is_open());
        assert!(f.frame([0, 480]).is_none());
        assert_eq!(f.frames(), 0);
        assert!(format!("{f:?}").contains("MenuFrames"));
    }

    #[test]
    fn open_menu_lays_out_inside_the_panel() {
        let mut f = MenuFrames::new();
        let mut open = MenuState::default();
        open.apply(MenuInput::Toggle);
        f.set_state(open);
        let size = [800u32, 600];
        let [x0, y0, x1, y1] = pin_render::ui::menu_panel_rect_px(size, MENU_PIXELS_PER_POINT);
        for _ in 0..2 {
            let frame = f.frame(size).expect("an open menu draws");
            assert!(!frame.is_empty());
            for p in &frame.primitives {
                let r = p.clip_rect;
                assert!(
                    r.min.x >= x0 as f32 - 0.5
                        && r.min.y >= y0 as f32 - 0.5
                        && r.max.x <= x1 as f32 + 0.5
                        && r.max.y <= y1 as f32 + 0.5
                        || r.width() <= 0.0
                        || r.height() <= 0.0
                        || primitive_inside(p, [x0, y0, x1, y1]),
                    "primitive outside the panel: {r:?}"
                );
            }
        }
        assert_eq!(f.frames(), 2);
    }

    /// #131: an open menu at `ui_scale = 2.0` is laid
    /// out at 2 pixels per point in the panel `menu_panel_rect_px(size, 2.0)`
    /// and every primitive stays inside it; switching the scale applies on
    /// the next frame.
    #[test]
    fn ui_scale_lays_out_in_the_scaled_panel() {
        let size = [1600u32, 1200];
        let mut f = MenuFrames::new();
        for scale in [2.0f32, 1.0, 1.5] {
            let cfg = AppConfig {
                ui_scale: scale,
                ..AppConfig::default()
            };
            let mut open = MenuState::new(cfg);
            open.apply(MenuInput::Toggle);
            f.set_state(open);
            let frame = f.frame(size).expect("an open menu draws");
            assert_eq!(frame.pixels_per_point, scale);
            let [x0, y0, x1, y1] = pin_render::ui::menu_panel_rect_px(size, scale);
            // Primitives are in points: the panel in points is px / ppp.
            let pts = [x0, y0, x1, y1].map(|v| v as f32 / scale);
            for p in &frame.primitives {
                let r = p.clip_rect;
                let clip_inside = r.min.x >= pts[0] - 0.5
                    && r.min.y >= pts[1] - 0.5
                    && r.max.x <= pts[2] + 0.5
                    && r.max.y <= pts[3] + 0.5;
                let verts_inside = match &p.primitive {
                    egui::epaint::Primitive::Mesh(m) => m.vertices.iter().all(|v| {
                        v.pos.x >= pts[0] - 0.5
                            && v.pos.y >= pts[1] - 0.5
                            && v.pos.x <= pts[2] + 0.5
                            && v.pos.y <= pts[3] + 0.5
                    }),
                    egui::epaint::Primitive::Callback(_) => false,
                };
                assert!(
                    clip_inside || verts_inside || r.width() <= 0.0 || r.height() <= 0.0,
                    "primitive outside the panel at scale {scale}: {r:?}"
                );
            }
        }
        // 1600x1200 px at 2x = 800x600 points: the 2x panel in pixels.
        assert_eq!(
            pin_render::ui::menu_panel_rect_px(size, 2.0),
            [160, 120, 1440, 1080]
        );
    }

    /// Whether every vertex of a mesh primitive lies inside `rect`.
    fn primitive_inside(p: &egui::ClippedPrimitive, rect: [u32; 4]) -> bool {
        match &p.primitive {
            egui::epaint::Primitive::Mesh(m) => m.vertices.iter().all(|v| {
                v.pos.x >= rect[0] as f32 - 0.5
                    && v.pos.y >= rect[1] as f32 - 0.5
                    && v.pos.x <= rect[2] as f32 + 0.5
                    && v.pos.y <= rect[3] as f32 + 0.5
            }),
            egui::epaint::Primitive::Callback(_) => false,
        }
    }
}
