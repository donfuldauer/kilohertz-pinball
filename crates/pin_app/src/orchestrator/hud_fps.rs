//! The FPS and frame-time counter (KP-238).
//!
//! * [`FpsCounter`] (pure, GPU-free): the present times of the last
//!   [`FPS_RING`] playfield frames in a fixed ring (no allocation after
//!   [`FpsCounter::new`]); [`FpsCounter::stats`] gives the frame rate, the
//!   mean and the largest frame interval over a time window ending at the
//!   newest frame ([`FpsStats`]), and [`fps_text`] the counter's one line.
//! * [`FpsHud`] (pure): the counter plus a refresh clock, so the text is
//!   formatted at most once per [`FPS_REFRESH_NS`] (four times a second).
//! * [`FpsOverlay`]: lays the line out with egui (only when the text or
//!   the target size changed) and paints it over the playfield frame with
//!   `pin_render`'s [`OverlayPainter`], top-right, 6 px from the window's
//!   top and right edges, on a dark (about 70 % black) backdrop, with the
//!   profiler HUD's font size and text colour. It loads (never clears) the
//!   frame and paints nothing outside its backdrop.
//! * [`FpsDebugHooks`]: paints an [`FpsOverlay`] into the debug view's
//!   playfield frame (no `--table`) through pin_render's frame hooks,
//!   after any inner hooks (GPU timer, profiler HUD).
//!
//! The counter is visible while the session flag is on: `[display_pacing]
//! show_fps` seeds it, a menu change sets it and the FPS counter key
//! ([`HostAction::ToggleFpsCounter`](crate::platform::keymap::HostAction::ToggleFpsCounter)) toggles
//! it (never written to `config.toml`). Render thread only.

use pin_render::gpu::{SurfaceFrameHooks, wgpu};
use pin_render::topology::SurfaceRole;
use pin_render::ui::{OverlayFrame, OverlayPainter, egui, raw_input};

/// Present times the [`FpsCounter`] keeps (a fixed ring).
pub const FPS_RING: usize = 1024;

/// Window the render thread's counter averages over, nanoseconds (1 s).
pub const FPS_WINDOW_NS: u64 = 1_000_000_000;

/// How often the counter's text is refreshed, nanoseconds (250 ms: at most
/// four layouts a second).
pub const FPS_REFRESH_NS: u64 = 250_000_000;

/// Text size of the counter (points; laid out at 1 pixel per point), the
/// profiler HUD's.
const FPS_FONT_SIZE: f32 = 13.0;
/// Distance of the backdrop from the top-right corner and of the text from
/// the backdrop's edge, pixels (the profiler HUD's margin).
pub const FPS_MARGIN_PX: f32 = 6.0;
/// Text colour (the profiler HUD's).
const FPS_TEXT: egui::Color32 = egui::Color32::from_rgb(235, 235, 210);
/// Backdrop: black at about 70 % opacity (the profiler HUD's).
const FPS_BACKDROP: egui::Color32 = egui::Color32::from_black_alpha(180);

/// Frame rate and frame times over a window of presented frames
/// ([`FpsCounter::stats`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FpsStats {
    /// Frames per second: `(frames - 1)` intervals over the window's span.
    pub fps: f64,
    /// Mean frame interval, milliseconds.
    pub frame_ms_avg: f64,
    /// Largest frame interval, milliseconds.
    pub frame_ms_max: f64,
    /// Frames inside the window (at least 2).
    pub frames: u32,
}

/// The present times of the last [`FPS_RING`] frames (see the module docs).
#[derive(Clone, Debug)]
pub struct FpsCounter {
    window_ns: u64,
    times: Box<[u64; FPS_RING]>,
    /// Next slot written.
    head: usize,
    /// Slots filled (at most [`FPS_RING`]).
    len: usize,
}

impl FpsCounter {
    /// A counter averaging over the `window_ns` before the newest frame. The
    /// ring is allocated here, once.
    #[must_use]
    pub fn new(window_ns: u64) -> FpsCounter {
        FpsCounter {
            window_ns,
            times: Box::new([0; FPS_RING]),
            head: 0,
            len: 0,
        }
    }

    /// The window, nanoseconds.
    #[must_use]
    pub fn window_ns(&self) -> u64 {
        self.window_ns
    }

    /// The newest recorded present time.
    #[must_use]
    pub fn newest(&self) -> Option<u64> {
        (self.len > 0).then(|| self.times[(self.head + FPS_RING - 1) % FPS_RING])
    }

    /// Records a frame presented at `present_ns` (a monotonic clock). A
    /// time not after the newest recorded one is ignored. Never allocates.
    pub fn record_frame(&mut self, present_ns: u64) {
        if self.newest().is_some_and(|t| present_ns <= t) {
            return;
        }
        self.times[self.head] = present_ns;
        self.head = (self.head + 1) % FPS_RING;
        self.len = (self.len + 1).min(FPS_RING);
    }

    /// Forgets every frame (the window stays).
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// The statistics of the frames inside the window ending at the newest
    /// frame (times `>= newest - window_ns`): `None` with fewer than two.
    #[must_use]
    pub fn stats(&self) -> Option<FpsStats> {
        let newest = self.newest()?;
        let start = newest.saturating_sub(self.window_ns);
        let mut frames: u32 = 1;
        let mut oldest = newest;
        let mut max_interval = 0u64;
        let mut later = newest;
        for k in 1..self.len {
            let t = self.times[(self.head + FPS_RING - 1 - k) % FPS_RING];
            if t < start {
                break;
            }
            max_interval = max_interval.max(later - t);
            later = t;
            oldest = t;
            frames += 1;
        }
        if frames < 2 {
            return None;
        }
        let span = (newest - oldest) as f64;
        let intervals = f64::from(frames - 1);
        Some(FpsStats {
            fps: intervals * 1e9 / span,
            frame_ms_avg: span / intervals / 1e6,
            frame_ms_max: max_interval as f64 / 1e6,
            frames,
        })
    }
}

/// The counter's line: `"<fps> FPS  <avg> ms (max <max>)"`, e.g.
/// `60 FPS  16.7 ms (max 18.0)`.
#[must_use]
pub fn fps_text(stats: &FpsStats) -> String {
    format!(
        "{:.0} FPS  {:.1} ms (max {:.1})",
        stats.fps, stats.frame_ms_avg, stats.frame_ms_max
    )
}

/// An [`FpsCounter`] with a refresh clock: the render thread records every
/// presented playfield frame and asks for the text once per frame; the
/// text is formatted at most once per refresh period.
#[derive(Clone, Debug)]
pub struct FpsHud {
    counter: FpsCounter,
    period_ns: u64,
    last_ns: Option<u64>,
}

impl FpsHud {
    /// A counter over `window_ns` whose text refreshes every `period_ns`
    /// (the render thread uses [`FPS_WINDOW_NS`] and [`FPS_REFRESH_NS`]).
    #[must_use]
    pub fn new(window_ns: u64, period_ns: u64) -> FpsHud {
        FpsHud {
            counter: FpsCounter::new(window_ns),
            period_ns,
            last_ns: None,
        }
    }

    /// The counter.
    #[must_use]
    pub fn counter(&self) -> &FpsCounter {
        &self.counter
    }

    /// Records a playfield frame presented at `present_ns`.
    pub fn record_frame(&mut self, present_ns: u64) {
        self.counter.record_frame(present_ns);
    }

    /// At `now_ns`: the counter's text ([`fps_text`]) on the first call
    /// with statistics and whenever `period_ns` passed since the last
    /// refresh; `None` otherwise (keep showing the previous text) or while
    /// fewer than two frames were recorded.
    pub fn refresh(&mut self, now_ns: u64) -> Option<String> {
        if let Some(last) = self.last_ns
            && now_ns.saturating_sub(last) < self.period_ns
        {
            return None;
        }
        let stats = self.counter.stats()?;
        self.last_ns = Some(now_ns);
        Some(fps_text(&stats))
    }
}

/// The FPS counter painted over a playfield target of one format (see the
/// module docs).
pub struct FpsOverlay {
    ctx: egui::Context,
    painter: OverlayPainter,
    device: wgpu::Device,
    format: wgpu::TextureFormat,
    text: String,
    /// Target size the cached meshes were laid out for.
    laid_out: Option<(u32, u32)>,
    primitives: Vec<egui::ClippedPrimitive>,
    /// Texture deltas of layouts not painted yet (the font atlas first).
    textures: egui::TexturesDelta,
    rect_px: [u32; 4],
    paints: u64,
}

impl std::fmt::Debug for FpsOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FpsOverlay")
            .field("format", &self.format)
            .field("text", &self.text)
            .field("rect_px", &self.rect_px)
            .field("paints", &self.paints)
            .finish_non_exhaustive()
    }
}

impl FpsOverlay {
    /// A counter overlay for targets of `format`, with no text yet (paints
    /// nothing).
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> FpsOverlay {
        FpsOverlay {
            ctx: egui::Context::default(),
            painter: OverlayPainter::new(device, format),
            device: device.clone(),
            format,
            text: String::new(),
            laid_out: None,
            primitives: Vec::new(),
            textures: egui::TexturesDelta::default(),
            rect_px: [0; 4],
            paints: 0,
        }
    }

    /// The target format it paints in.
    #[must_use]
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// The text shown (empty: nothing is painted).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Paints recorded so far.
    #[must_use]
    pub fn paints(&self) -> u64 {
        self.paints
    }

    /// The backdrop rectangle of the last layout, pixels `[x0, y0, x1, y1]`
    /// (exclusive end, rounded outwards); all zero before one. The overlay
    /// paints nothing outside it.
    #[must_use]
    pub fn rect_px(&self) -> [u32; 4] {
        self.rect_px
    }

    /// Shows `text` from the next paint (laid out then, once).
    pub fn set_text(&mut self, text: &str) {
        if self.text != text {
            text.clone_into(&mut self.text);
            self.laid_out = None;
        }
    }

    fn layout(&mut self, size: (u32, u32)) {
        let raw = raw_input([size.0, size.1], 1.0, Vec::new(), None);
        let text = &self.text;
        let mut rect = egui::Rect::NOTHING;
        let out = self.ctx.run_ui(raw, |ui| {
            let painter = ui.painter();
            let font = egui::FontId::monospace(FPS_FONT_SIZE);
            let galley = painter.layout_no_wrap(text.clone(), font, FPS_TEXT);
            let w = galley.size().x + 2.0 * FPS_MARGIN_PX;
            let h = galley.size().y + 2.0 * FPS_MARGIN_PX;
            let right = size.0 as f32 - FPS_MARGIN_PX;
            let min = egui::pos2((right - w).max(0.0), FPS_MARGIN_PX);
            rect = egui::Rect::from_min_size(min, egui::vec2(w, h));
            painter.rect_filled(rect, egui::CornerRadius::same(3), FPS_BACKDROP);
            painter.galley(
                egui::pos2(min.x + FPS_MARGIN_PX, min.y + FPS_MARGIN_PX),
                galley,
                FPS_TEXT,
            );
        });
        let mut frame = OverlayFrame::new(&self.ctx, out);
        self.primitives = std::mem::take(&mut frame.primitives);
        self.textures
            .append(std::mem::take(&mut frame.textures_delta));
        let px = |v: f32, max: u32, up: bool| {
            let v = if up { v.ceil() } else { v.floor() };
            (v.max(0.0) as u32).min(max)
        };
        self.rect_px = [
            px(rect.min.x, size.0, false),
            px(rect.min.y, size.1, false),
            px(rect.max.x, size.0, true),
            px(rect.max.y, size.1, true),
        ];
        self.laid_out = Some(size);
    }

    /// Records the counter over `target` (`size` pixels, this overlay's
    /// format) into `encoder`, laying the text out first when it or the
    /// size changed. Paints nothing without text. Submit `encoder` before
    /// the next paint.
    pub fn paint(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        if self.text.is_empty() || size.0 == 0 || size.1 == 0 {
            return;
        }
        if self.laid_out != Some(size) {
            self.layout(size);
        }
        let frame = OverlayFrame {
            primitives: self.primitives.clone(),
            textures_delta: std::mem::take(&mut self.textures),
            pixels_per_point: 1.0,
        };
        let extra = self.painter.paint(
            &self.device,
            queue,
            encoder,
            target,
            [size.0, size.1],
            frame,
        );
        debug_assert!(extra.is_empty(), "FPS paint produced callback commands");
        self.paints += 1;
    }
}

impl Drop for FpsOverlay {
    fn drop(&mut self) {
        // epaint panics when a TexturesDelta with pending changes is dropped.
        self.textures.clear();
    }
}

/// Frame hooks that run `inner`'s hooks (if any) and then paint `fps` last
/// into every playfield frame of the debug view (see the module docs).
pub struct FpsDebugHooks<'a> {
    inner: Option<&'a mut dyn SurfaceFrameHooks>,
    fps: &'a mut FpsOverlay,
}

impl<'a> FpsDebugHooks<'a> {
    /// `fps` over the frames of `inner` (or of the plain debug view).
    pub fn new(
        inner: Option<&'a mut dyn SurfaceFrameHooks>,
        fps: &'a mut FpsOverlay,
    ) -> FpsDebugHooks<'a> {
        FpsDebugHooks { inner, fps }
    }
}

impl SurfaceFrameHooks for FpsDebugHooks<'_> {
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
            self.fps.paint(queue, encoder, view, size_px);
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

    const MS: u64 = 1_000_000;

    /// Req 3: a known interval sequence gives exact fps, mean and max.
    #[test]
    fn known_intervals_give_exact_stats() {
        let mut c = FpsCounter::new(FPS_WINDOW_NS);
        for t in [0, 10, 20, 40, 50] {
            c.record_frame(1_000 * MS + t * MS);
        }
        let s = c.stats().unwrap();
        assert_eq!(s.frames, 5);
        assert!((s.fps - 80.0).abs() < 1e-9, "{s:?}");
        assert!((s.frame_ms_avg - 12.5).abs() < 1e-12);
        assert!((s.frame_ms_max - 20.0).abs() < 1e-12);
    }

    /// Req 3: fewer than two frames give no statistics; a time not after
    /// the newest is ignored.
    #[test]
    fn fewer_than_two_frames_and_non_monotonic_times() {
        let mut c = FpsCounter::new(FPS_WINDOW_NS);
        assert_eq!(c.stats(), None);
        c.record_frame(5);
        assert_eq!(c.stats(), None);
        c.record_frame(5);
        c.record_frame(4);
        assert_eq!(c.stats(), None);
        c.record_frame(5 + 16 * MS);
        assert_eq!(c.stats().unwrap().frames, 2);
        c.clear();
        assert_eq!(c.newest(), None);
    }

    /// Req 3: frames older than the window are evicted from the statistics.
    #[test]
    fn window_eviction() {
        let mut c = FpsCounter::new(100 * MS);
        for k in 0..20u64 {
            c.record_frame(k * 10 * MS);
        }
        let s = c.stats().unwrap();
        // 190 ms is the newest: frames at 90..=190 ms are inside.
        assert_eq!(s.frames, 11);
        assert!((s.fps - 100.0).abs() < 1e-9);
        assert_eq!(c.window_ns(), 100 * MS);
    }

    /// Req 3: the ring wraps (5000 frames) and keeps the newest 1024.
    #[test]
    fn capacity_wrap() {
        let mut c = FpsCounter::new(u64::MAX);
        for k in 0..5000u64 {
            c.record_frame(k * 4 * MS);
        }
        let s = c.stats().unwrap();
        assert_eq!(s.frames as usize, FPS_RING);
        assert!((s.fps - 250.0).abs() < 1e-6);
        assert_eq!(c.newest(), Some(4999 * 4 * MS));
    }

    /// Req 3: the exact text format.
    #[test]
    fn text_format() {
        let s = FpsStats {
            fps: 59.94,
            frame_ms_avg: 16.68,
            frame_ms_max: 18.04,
            frames: 60,
        };
        assert_eq!(fps_text(&s), "60 FPS  16.7 ms (max 18.0)");
    }

    /// Req 3: the text refreshes at most once per period and only with
    /// statistics.
    #[test]
    fn hud_refreshes_at_most_once_per_period() {
        let mut h = FpsHud::new(FPS_WINDOW_NS, FPS_REFRESH_NS);
        assert_eq!(h.refresh(0), None);
        h.record_frame(0);
        h.record_frame(10 * MS);
        assert_eq!(
            h.refresh(10 * MS).as_deref(),
            Some("100 FPS  10.0 ms (max 10.0)")
        );
        assert_eq!(h.refresh(200 * MS), None);
        assert!(h.refresh(260 * MS).is_some());
        assert_eq!(h.counter().stats().unwrap().frames, 2);
    }

    proptest::proptest! {
        /// Req 3: for any increasing times the statistics are consistent:
        /// fps × mean interval = 1000, max ≥ mean, frames ≤ the ring.
        #[test]
        fn stats_are_consistent(steps in proptest::collection::vec(1u64..50_000_000, 2..3000)) {
            let mut c = FpsCounter::new(FPS_WINDOW_NS);
            let mut t = 0u64;
            for d in &steps {
                t += d;
                c.record_frame(t);
            }
            if let Some(s) = c.stats() {
                proptest::prop_assert!((s.fps * s.frame_ms_avg - 1000.0).abs() < 1e-6);
                proptest::prop_assert!(s.frame_ms_max + 1e-9 >= s.frame_ms_avg);
                proptest::prop_assert!(s.frames as usize <= FPS_RING);
                proptest::prop_assert!(s.frames >= 2);
            }
        }
    }
}
