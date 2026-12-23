//! [`DisplayTopologyManager`]: SDL display enumeration and window creation for
//! a [`TopologyPlan`].

use super::PlatformError;
use pin_render::topology::{
    DEFAULT_BACKGLASS_PIP, DEFAULT_SCORE_PIP, DisplayInfo, PipPlacement, Rect, SurfaceRole,
    TopologyError, TopologyMode, TopologyPlan, WindowPlan, plan_topology,
};
use sdl3::VideoSubsystem;
use sdl3::video::Window;

/// Widest automatic picture-in-picture, in window heights. The 4:3 backglass
/// and the 4:1 score stacked in one gutter are together as high as they are
/// wide, so at this width they fit above each other with room to spare.
pub(crate) const MAX_PIP_WIDTH_PER_HEIGHT: f32 = 0.6;

/// One created window and the plan it was created from.
pub struct PlatformWindow {
    /// Index in `TopologyPlan::windows`.
    pub plan_index: usize,
    /// What the window shows.
    pub plan: WindowPlan,
    /// The SDL window. Surfaces are created from it on the main thread and
    /// handed to the render thread.
    pub window: Window,
}

impl PlatformWindow {
    /// SDL window id (as carried by SDL window events).
    pub fn id(&self) -> u32 {
        self.window.id()
    }
}

/// Window title for a window whose primary role is `role`.
pub fn window_title(role: Option<SurfaceRole>) -> &'static str {
    match role {
        Some(SurfaceRole::Backglass) => "Kilohertz Pinball - Backglass",
        Some(SurfaceRole::Score) => "Kilohertz Pinball - Score",
        Some(SurfaceRole::Playfield) | None => "Kilohertz Pinball",
    }
}

/// Converts an SDL rectangle to a topology rectangle (negative sizes become 0).
fn to_rect(r: sdl3::rect::Rect) -> Rect {
    Rect::new(r.x(), r.y(), r.width(), r.height())
}

/// Queries SDL displays and creates the windows of a [`TopologyPlan`].
#[derive(Clone, Debug, Default)]
pub struct DisplayTopologyManager {
    displays: Vec<DisplayInfo>,
}

impl DisplayTopologyManager {
    /// A manager over an explicit display list (for tests and tools).
    pub fn from_displays(displays: Vec<DisplayInfo>) -> Self {
        Self { displays }
    }

    /// Queries SDL's current displays. `DisplayInfo::index` is the position in
    /// SDL's display list.
    pub fn query(video: &VideoSubsystem) -> Result<Self, PlatformError> {
        let mut m = Self::default();
        m.refresh(video)?;
        Ok(m)
    }

    /// Re-queries the displays (call after `Translated::DisplaysChanged`).
    pub fn refresh(&mut self, video: &VideoSubsystem) -> Result<(), PlatformError> {
        let list = video.displays().map_err(PlatformError::sdl)?;
        let mut displays = Vec::with_capacity(list.len());
        for (index, d) in list.iter().enumerate() {
            let bounds = to_rect(d.get_bounds().map_err(PlatformError::sdl)?);
            let refresh_hz = d.get_mode().map(|m| m.refresh_rate).unwrap_or(0.0);
            let content_scale = d.get_content_scale().unwrap_or(1.0);
            displays.push(DisplayInfo {
                index,
                bounds,
                refresh_hz,
                content_scale,
            });
        }
        self.displays = displays;
        Ok(())
    }

    /// The displays from the last query.
    pub fn displays(&self) -> &[DisplayInfo] {
        &self.displays
    }

    /// Plans `mode` on the current displays.
    pub fn plan(&self, mode: &TopologyMode) -> Result<TopologyPlan, TopologyError> {
        plan_topology(&self.displays, mode)
    }

    /// [`plan`](Self::plan), but the default picture-in-pictures of cabinet
    /// roles without a monitor of their own are made to fit a very wide
    /// playfield display instead of failing the plan. The sizes of
    /// [`TopologyMode::SingleMonitor`] are the caller's and stay as given.
    ///
    /// # Errors
    /// As [`plan`](Self::plan).
    pub fn plan_or_fit(&self, mode: &TopologyMode) -> Result<TopologyPlan, TopologyError> {
        let planned = self.plan(mode);
        let (
            Err(TopologyError::InvalidPip(_)),
            &TopologyMode::Cabinet {
                playfield,
                backglass,
                score,
            },
        ) = (&planned, mode)
        else {
            return planned;
        };
        let mut plan = self.plan_fitted(playfield)?;
        for (role, own) in [
            (SurfaceRole::Backglass, backglass),
            (SurfaceRole::Score, score),
        ] {
            let Some(index) = own else { continue };
            let d = self.find(index)?;
            plan.windows[0].viewports.retain(|(r, _)| *r != role);
            let mut window = WindowPlan {
                display: d.index,
                bounds: d.bounds,
                borderless_fullscreen: true,
                viewports: Default::default(),
            };
            let full = Rect::new(0, 0, d.bounds.w, d.bounds.h);
            window.viewports.push((role, full));
            plan.windows.push(window);
        }
        Ok(plan)
    }

    /// The fallback for settings that cannot be planned: one window on the
    /// first display with the default picture-in-pictures, narrowed on a
    /// very wide display so that they always fit.
    ///
    /// # Errors
    /// [`TopologyError::NoDisplays`] without a display;
    /// [`TopologyError::InvalidPip`] on one only a few pixels in size.
    pub fn plan_one_window(&self) -> Result<TopologyPlan, TopologyError> {
        let first = self.displays.first().ok_or(TopologyError::NoDisplays)?;
        self.plan_fitted(first.index)
    }

    /// One window on `display` with the default picture-in-pictures, each
    /// at most [`MAX_PIP_WIDTH_PER_HEIGHT`] window heights wide.
    fn plan_fitted(&self, display: usize) -> Result<TopologyPlan, TopologyError> {
        let b = self.find(display)?.bounds;
        let widest = MAX_PIP_WIDTH_PER_HEIGHT * b.h as f32 / b.w.max(1) as f32;
        let fit = |pip: PipPlacement| PipPlacement {
            width_fraction: pip.width_fraction.min(widest),
            ..pip
        };
        self.plan(&TopologyMode::SingleMonitor {
            display,
            backglass: fit(DEFAULT_BACKGLASS_PIP),
            score: fit(DEFAULT_SCORE_PIP),
        })
    }

    fn find(&self, index: usize) -> Result<&DisplayInfo, TopologyError> {
        self.displays
            .iter()
            .find(|d| d.index == index)
            .ok_or(TopologyError::DisplayOutOfRange(index))
    }

    /// Creates one SDL window per planned window, positioned on its display,
    /// borderless and (if planned) desktop fullscreen, with high pixel
    /// density so the drawable size is in physical pixels.
    pub fn create_windows(
        video: &VideoSubsystem,
        plan: &TopologyPlan,
    ) -> Result<Vec<PlatformWindow>, PlatformError> {
        let mut out = Vec::with_capacity(plan.windows.len());
        for (plan_index, wp) in plan.windows.iter().enumerate() {
            let mut b = video.window(
                window_title(wp.primary_role()),
                wp.bounds.w.max(1),
                wp.bounds.h.max(1),
            );
            b.position(wp.bounds.x, wp.bounds.y)
                .borderless()
                .high_pixel_density();
            if wp.borderless_fullscreen {
                b.fullscreen();
            }
            let window = b
                .build()
                .map_err(|e| PlatformError::Window(e.to_string()))?;
            out.push(PlatformWindow {
                plan_index,
                plan: wp.clone(),
                window,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(sizes: &[(u32, u32)]) -> DisplayTopologyManager {
        let mut x = 0;
        let displays = sizes.iter().enumerate().map(|(index, &(w, h))| {
            let bounds = Rect::new(x, 0, w, h);
            x += w as i32;
            DisplayInfo {
                index,
                bounds,
                refresh_hz: 60.0,
                content_scale: 1.0,
            }
        });
        DisplayTopologyManager::from_displays(displays.collect())
    }

    /// Every role is shown, and the playfield window's picture-in-pictures
    /// lie inside it without touching each other.
    fn assert_shows_every_role(plan: &TopologyPlan, what: &str) {
        for role in [
            SurfaceRole::Playfield,
            SurfaceRole::Backglass,
            SurfaceRole::Score,
        ] {
            assert!(plan.find(role).is_some(), "{what}: {role:?} is not shown");
        }
        let w = &plan.windows[0];
        let pips = &w.viewports[1..];
        for (role, r) in pips {
            assert!(
                r.w > 0 && r.h > 0 && r.x >= 0 && r.y >= 0,
                "{what}: {role:?}"
            );
            assert!(r.right() <= i64::from(w.bounds.w), "{what}: {role:?}");
            assert!(r.bottom() <= i64::from(w.bounds.h), "{what}: {role:?}");
        }
        if let [(_, a), (_, b)] = pips {
            assert!(!a.overlaps(b), "{what}: overlapping");
        }
    }

    #[test]
    fn one_window_is_planned_on_every_display_shape() {
        for (w, h) in [
            (1920, 1080),
            (1080, 1920),
            (3440, 1440),
            (5120, 1080),
            (7680, 1080),
            (15360, 1080),
            (1920, 64),
        ] {
            let what = format!("{w}x{h}");
            let plan = manager(&[(w, h)])
                .plan_one_window()
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(plan.windows.len(), 1);
            assert_shows_every_role(&plan, &what);
        }
        // An ordinary display keeps the default sizes.
        let m = manager(&[(1920, 1080)]);
        let default = TopologyMode::SingleMonitor {
            display: 0,
            backglass: DEFAULT_BACKGLASS_PIP,
            score: DEFAULT_SCORE_PIP,
        };
        assert_eq!(m.plan_one_window(), m.plan(&default));
        assert_eq!(
            manager(&[]).plan_one_window(),
            Err(TopologyError::NoDisplays)
        );
    }

    #[test]
    fn cabinet_roles_without_a_monitor_fit_a_very_wide_playfield() {
        let m = manager(&[(7680, 1080), (1920, 1080), (1280, 390)]);
        for (backglass, score) in [
            (None, None),
            (Some(1), None),
            (None, Some(2)),
            (Some(1), Some(2)),
        ] {
            let what = format!("backglass {backglass:?}, score {score:?}");
            let mode = TopologyMode::Cabinet {
                playfield: 0,
                backglass,
                score,
            };
            let plan = m
                .plan_or_fit(&mode)
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_shows_every_role(&plan, &what);
            // An assigned role keeps its own window, filling its monitor.
            let mut windows = 1;
            for (role, own) in [
                (SurfaceRole::Backglass, backglass),
                (SurfaceRole::Score, score),
            ] {
                let (i, r) = plan.find(role).unwrap();
                let Some(d) = own else {
                    assert_eq!(i, 0, "{what}: {role:?}");
                    continue;
                };
                windows += 1;
                let w = &plan.windows[i];
                assert_eq!((w.display, w.primary_role()), (d, Some(role)));
                assert_eq!(w.bounds, m.displays()[d].bounds);
                assert_eq!(r, Rect::new(0, 0, w.bounds.w, w.bounds.h));
                assert!(w.borderless_fullscreen);
            }
            assert_eq!(plan.windows.len(), windows, "{what}");
        }
    }

    #[test]
    fn a_layout_that_cannot_be_planned_is_still_reported() {
        let m = manager(&[(7680, 1080), (1920, 1080)]);
        let saved = TopologyMode::SingleMonitor {
            display: 0,
            backglass: DEFAULT_BACKGLASS_PIP,
            score: DEFAULT_SCORE_PIP,
        };
        assert_eq!(
            m.plan_or_fit(&saved),
            Err(TopologyError::InvalidPip(SurfaceRole::Backglass))
        );
        let same_monitor_twice = TopologyMode::Cabinet {
            playfield: 0,
            backglass: Some(0),
            score: None,
        };
        assert_eq!(
            m.plan_or_fit(&same_monitor_twice),
            Err(TopologyError::DuplicateDisplay(0))
        );
    }
}
