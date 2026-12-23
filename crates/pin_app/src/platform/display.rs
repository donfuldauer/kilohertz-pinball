//! [`DisplayTopologyManager`]: SDL display enumeration and window creation for
//! a [`TopologyPlan`].
//!
//! #539 KP-242: the manager also reports each display's physical size where
//! the platform tells it ([`DisplayTopologyManager::reports`]; on Linux the
//! EDID of the DRM connectors under `/sys/class/drm`, matched to a display
//! only when unambiguous), and the `PIN_MOCK_DISPLAYS` environment variable
//! ([`MOCK_DISPLAYS_ENV`], format of
//! [`parse_mock_displays`](pin_render::topology::parse_mock_displays))
//! replaces SDL's display list, so multi-display layouts run under one
//! Xvfb screen. Files are read on the main thread at start-up and on a
//! display change only.

use super::PlatformError;
use pin_render::topology::{
    DEFAULT_BACKGLASS_PIP, DEFAULT_SCORE_PIP, DisplayInfo, DisplayReport, PipPlacement, Rect,
    RoleTransform, SurfaceRole, TopologyError, TopologyMode, TopologyPlan, WindowPlan,
    edid_physical_size_mm, parse_mock_displays, plan_topology,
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

/// The environment variable whose value replaces SDL's display list
/// (#539 KP-242): comma-separated `WxH+X+Y[@HZ][/PWxPH]` items, e.g.
/// `1080x1920+0+0/530x940,1280x1024+1080+0@60`; see
/// [`parse_mock_displays`]. A malformed value is ignored with one stderr
/// line.
pub const MOCK_DISPLAYS_ENV: &str = "PIN_MOCK_DISPLAYS";

/// Largest EDID file read from sysfs (bytes; a base block plus extensions).
const MAX_EDID_BYTES: u64 = 32 * 1024;

/// Most DRM connectors inspected.
const MAX_DRM_CONNECTORS: usize = 64;

/// One DRM connector's EDID facts: the preferred mode (from the detailed
/// timing descriptor 1) and the physical size.
#[derive(Copy, Clone, Debug, PartialEq)]
struct ConnectorEdid {
    mode: Option<(u32, u32)>,
    size_mm: [f32; 2],
}

/// The preferred mode `(w, h)` of an EDID base block (detailed timing
/// descriptor 1, bytes 54..72; `None` when it is not a timing).
fn edid_preferred_mode(edid: &[u8]) -> Option<(u32, u32)> {
    let d = edid.get(54..72)?;
    if d[0] == 0 && d[1] == 0 {
        return None;
    }
    let w = u32::from(d[2]) | (u32::from(d[4] & 0xF0) << 4);
    let h = u32::from(d[5]) | (u32::from(d[7] & 0xF0) << 4);
    (w > 0 && h > 0).then_some((w, h))
}

/// The connectors' EDIDs under `drm_dir` (`card*-*/edid`), sorted by path,
/// skipping unreadable, oversized or invalid ones. Best effort.
fn read_connector_edids(drm_dir: &std::path::Path) -> Vec<ConnectorEdid> {
    use std::io::Read;
    let Ok(entries) = std::fs::read_dir(drm_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<std::path::PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path().join("edid"))
        .take(MAX_DRM_CONNECTORS * 4)
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for p in paths.into_iter().take(MAX_DRM_CONNECTORS) {
        let Ok(f) = std::fs::File::open(&p) else {
            continue;
        };
        let mut bytes = Vec::new();
        if f.take(MAX_EDID_BYTES).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if let Some(size_mm) = edid_physical_size_mm(&bytes) {
            out.push(ConnectorEdid {
                mode: edid_preferred_mode(&bytes),
                size_mm,
            });
        }
    }
    out
}

/// The physical size of each display from the connectors' EDIDs: a display
/// gets a size only when exactly one connector's preferred mode equals its
/// bounds (either orientation; a rotated desktop swaps the size too) and
/// that connector matches no other display. Otherwise `None`.
fn match_physical_sizes(
    displays: &[DisplayInfo],
    edids: &[ConnectorEdid],
) -> Vec<Option<[f32; 2]>> {
    let fits = |d: &DisplayInfo, e: &ConnectorEdid| -> Option<[f32; 2]> {
        let (w, h) = e.mode?;
        let b = d.bounds;
        if (w, h) == (b.w, b.h) {
            Some(e.size_mm)
        } else if (h, w) == (b.w, b.h) {
            Some([e.size_mm[1], e.size_mm[0]])
        } else {
            None
        }
    };
    displays
        .iter()
        .map(|d| {
            let mut found = edids.iter().filter_map(|e| fits(d, e).map(|s| (e, s)));
            let (e, size) = found.next()?;
            if found.next().is_some() {
                return None;
            }
            // The connector must be unambiguous too.
            let users = displays.iter().filter(|o| fits(o, e).is_some()).count();
            (users == 1).then_some(size)
        })
        .collect()
}

/// Queries SDL displays and creates the windows of a [`TopologyPlan`].
#[derive(Clone, Debug, Default)]
pub struct DisplayTopologyManager {
    displays: Vec<DisplayInfo>,
    /// Physical size per display (same order), #539 KP-242.
    physical_mm: Vec<Option<[f32; 2]>>,
}

impl DisplayTopologyManager {
    /// A manager over an explicit display list (for tests and tools), with
    /// no physical sizes.
    pub fn from_displays(displays: Vec<DisplayInfo>) -> Self {
        let physical_mm = vec![None; displays.len()];
        Self {
            displays,
            physical_mm,
        }
    }

    /// A manager over explicit display reports (for tests, tools and
    /// `PIN_MOCK_DISPLAYS`).
    pub fn from_reports(reports: &[DisplayReport]) -> Self {
        Self {
            displays: reports.iter().map(|r| r.info).collect(),
            physical_mm: reports.iter().map(|r| r.physical_mm).collect(),
        }
    }

    /// The mocked displays of `value` (a [`MOCK_DISPLAYS_ENV`] value):
    /// `Some` manager when it parses, `None` (and one stderr line) when it
    /// is malformed.
    pub fn from_mock(value: &str) -> Option<Self> {
        match parse_mock_displays(value) {
            Ok(reports) => Some(Self::from_reports(&reports)),
            Err(e) => {
                eprintln!("pin_app: {MOCK_DISPLAYS_ENV} ignored: {e}");
                None
            }
        }
    }

    /// The displays and physical sizes (same order) of the last query.
    pub fn reports(&self) -> Vec<DisplayReport> {
        self.displays
            .iter()
            .zip(self.physical_mm.iter().chain(std::iter::repeat(&None)))
            .map(|(info, mm)| DisplayReport {
                info: *info,
                physical_mm: *mm,
            })
            .collect()
    }

    /// The reported physical size (mm) of display `index`
    /// ([`DisplayInfo::index`]), if known.
    pub fn physical_mm(&self, index: usize) -> Option<[f32; 2]> {
        let pos = self.displays.iter().position(|d| d.index == index)?;
        self.physical_mm.get(pos).copied().flatten()
    }

    /// Queries SDL's current displays. `DisplayInfo::index` is the position in
    /// SDL's display list.
    pub fn query(video: &VideoSubsystem) -> Result<Self, PlatformError> {
        let mut m = Self::default();
        m.refresh(video)?;
        Ok(m)
    }

    /// Re-queries the displays (call after `Translated::DisplaysChanged`).
    /// With [`MOCK_DISPLAYS_ENV`] set to a valid value the mocked displays
    /// are used instead of SDL's; otherwise, on Linux, the physical sizes
    /// are read best-effort from the DRM connectors' EDIDs.
    pub fn refresh(&mut self, video: &VideoSubsystem) -> Result<(), PlatformError> {
        if let Ok(value) = std::env::var(MOCK_DISPLAYS_ENV)
            && let Some(m) = Self::from_mock(&value)
        {
            *self = m;
            return Ok(());
        }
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
        self.physical_mm = if cfg!(target_os = "linux") {
            match_physical_sizes(
                &displays,
                &read_connector_edids(std::path::Path::new("/sys/class/drm")),
            )
        } else {
            vec![None; displays.len()]
        };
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
                transform: RoleTransform::NONE,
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
    /// density so the drawable size is in physical pixels. With mocked
    /// displays ([`MOCK_DISPLAYS_ENV`]) the windows are borderless at the
    /// mocked bounds, never fullscreen (fullscreen would cover the real
    /// screen the mocks share).
    pub fn create_windows(
        video: &VideoSubsystem,
        plan: &TopologyPlan,
    ) -> Result<Vec<PlatformWindow>, PlatformError> {
        let mocked = std::env::var(MOCK_DISPLAYS_ENV)
            .ok()
            .is_some_and(|v| parse_mock_displays(&v).is_ok());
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
            if wp.borderless_fullscreen && !mocked {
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
    use proptest::prelude::*;

    fn display(index: usize, w: u32, h: u32) -> DisplayInfo {
        DisplayInfo {
            index,
            bounds: Rect::new(0, 0, w, h),
            refresh_hz: 60.0,
            content_scale: 1.0,
        }
    }

    fn edid(mode: Option<(u32, u32)>, size_mm: [f32; 2]) -> ConnectorEdid {
        ConnectorEdid { mode, size_mm }
    }

    /// Requirement 2: a size is matched only when one connector's mode
    /// equals one display's bounds (a rotated desktop swaps the size).
    #[test]
    fn impl_cabinet_physical_size_matching_is_unambiguous() {
        let d = [display(0, 3840, 2160), display(1, 1280, 1024)];
        let e = [
            edid(Some((3840, 2160)), [950.0, 540.0]),
            edid(Some((1280, 1024)), [380.0, 300.0]),
        ];
        assert_eq!(
            match_physical_sizes(&d, &e),
            [Some([950.0, 540.0]), Some([380.0, 300.0])]
        );
        // Rotated desktop.
        let rotated = [display(0, 2160, 3840)];
        assert_eq!(
            match_physical_sizes(&rotated, &e[..1]),
            [Some([540.0, 950.0])]
        );
        // Two displays with the same mode: ambiguous.
        let twins = [display(0, 1920, 1080), display(1, 1920, 1080)];
        let one = [edid(Some((1920, 1080)), [500.0, 300.0])];
        assert_eq!(match_physical_sizes(&twins, &one), [None, None]);
        // Two connectors with the same mode for one display: ambiguous.
        let two = [one[0], one[0]];
        assert_eq!(match_physical_sizes(&twins[..1], &two), [None]);
        // No mode, no match.
        assert_eq!(
            match_physical_sizes(&d[..1], &[edid(None, [1.0, 1.0])]),
            [None]
        );
    }

    /// Requirement 2: the preferred mode of the first detailed timing.
    #[test]
    fn impl_cabinet_edid_preferred_mode() {
        let mut b = vec![0u8; 128];
        // 3840 x 2160: 0xF00 / 0x870.
        b[54] = 1;
        b[56] = 0x00;
        b[58] = 0xF0;
        b[59] = 0x70;
        b[61] = 0x80;
        assert_eq!(edid_preferred_mode(&b), Some((3840, 2160)));
        b[54] = 0;
        b[55] = 0;
        assert_eq!(edid_preferred_mode(&b), None);
        assert_eq!(edid_preferred_mode(&b[..60]), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        #[test]
        fn impl_cabinet_edid_arbitrary_prefixes(
            bytes in proptest::collection::vec(any::<u8>(), 256),
        ) {
            // Every prefix reaches the decoder, including the 71/72-byte boundary.
            let w = u16::from_le_bytes([bytes[56], bytes[58] >> 4]);
            let h = u16::from_le_bytes([bytes[59], bytes[61] >> 4]);
            let timing = bytes[54..56] != [0, 0] && w != 0 && h != 0;
            for len in 0..=bytes.len() {
                let expected = (len >= 72 && timing).then_some((u32::from(w), u32::from(h)));
                prop_assert_eq!(edid_preferred_mode(&bytes[..len]), expected, "length {}", len);
            }
        }

        #[test]
        fn impl_cabinet_edid_active_dimensions(
            width in 1u16..=4095,
            height in 1u16..=4095,
            mut bytes in proptest::collection::vec(any::<u8>(), 72..=256),
        ) {
            for (w, h) in [(width, height), (0, height), (width, 0), (4095, 1), (1, 4095)] {
                // Keep the arbitrary blanking bits and all unrelated bytes intact.
                let [w_low, w_high] = w.to_le_bytes();
                let [h_low, h_high] = h.to_le_bytes();
                bytes[56] = w_low;
                bytes[58] = (w_high << 4) | (bytes[58] & 0x0f);
                bytes[59] = h_low;
                bytes[61] = (h_high << 4) | (bytes[61] & 0x0f);
                for clock in [[0, 0], [1, 0], [0, 1], [1, 1]] {
                    bytes[54..56].copy_from_slice(&clock);
                    let valid = clock != [0, 0] && w != 0 && h != 0;
                    let expected = valid.then_some((u32::from(w), u32::from(h)));
                    prop_assert_eq!(edid_preferred_mode(&bytes[..71]), None);
                    prop_assert_eq!(edid_preferred_mode(&bytes[..72]), expected);
                    prop_assert_eq!(edid_preferred_mode(&bytes), expected, "clock {:?}", clock);
                }
            }
        }
    }

    /// Requirement 2: sysfs reading is best effort (a missing directory
    /// gives nothing; a directory of connectors gives the valid EDIDs).
    #[test]
    fn impl_cabinet_reads_connector_edids_best_effort() {
        assert!(read_connector_edids(std::path::Path::new("/nonexistent/drm")).is_empty());
        let dir = std::env::temp_dir().join(format!("kp242_drm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let good = dir.join("card0-DP-1");
        let bad = dir.join("card0-HDMI-A-1");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::create_dir_all(&bad).unwrap();
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        e[21] = 95;
        e[22] = 54;
        e[54] = 1;
        e[56] = 0x00;
        e[58] = 0xF0;
        e[59] = 0x70;
        e[61] = 0x80;
        let sum = e[..127].iter().fold(0u8, |s, b| s.wrapping_add(*b));
        e[127] = 0u8.wrapping_sub(sum);
        std::fs::write(good.join("edid"), &e).unwrap();
        std::fs::write(bad.join("edid"), [1, 2, 3]).unwrap();
        let got = read_connector_edids(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, [edid(Some((3840, 2160)), [950.0, 540.0])]);
    }

    /// Requirement 3: a mock value becomes a manager with the mocked
    /// displays and sizes; a malformed one is ignored.
    #[test]
    fn impl_cabinet_mock_manager() {
        let m =
            DisplayTopologyManager::from_mock("1080x1920+0+0/530x940,1280x1024+1080+0@60").unwrap();
        assert_eq!(m.displays().len(), 2);
        assert_eq!(m.displays()[1].bounds, Rect::new(1080, 0, 1280, 1024));
        assert_eq!(m.physical_mm(0), Some([530.0, 940.0]));
        assert_eq!(m.physical_mm(1), None);
        assert_eq!(m.physical_mm(7), None);
        let r = m.reports();
        assert_eq!(r[0].info.index, 0);
        assert_eq!(r[0].physical_mm, Some([530.0, 940.0]));
        assert!(DisplayTopologyManager::from_mock("nonsense").is_none());
        let plain = DisplayTopologyManager::from_displays(vec![display(0, 10, 10)]);
        assert_eq!(plain.reports()[0].physical_mm, None);
    }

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
