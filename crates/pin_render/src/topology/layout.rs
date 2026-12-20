//! Home-cabinet display layouts (#539 KP-242): named presets as data, a
//! suggestion from the connected displays, per-role rotation and mirroring,
//! the EDID physical-size reader and the `PIN_MOCK_DISPLAYS` parser.
//!
//! Pure and panic-free: no SDL, no GPU, no file I/O. `pin_app::platform`
//! feeds [`DisplayReport`]s in (SDL bounds plus a best-effort physical
//! size), the menu applies a [`LayoutSuggestion`], and
//! [`plan_assignments`] turns [`RoleAssignment`]s into a [`TopologyPlan`]
//! whose windows carry their [`RoleTransform`].

use super::{
    DEFAULT_BACKGLASS_PIP, DEFAULT_SCORE_PIP, DisplayInfo, Rect, SurfaceRole, TopologyError,
    TopologyMode, TopologyPlan, plan_topology,
};
use arrayvec::ArrayVec;

/// Rotation of a role's picture on its panel, clockwise as seen by the
/// viewer.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rotation {
    /// Upright.
    #[default]
    Deg0,
    /// Turned 90° clockwise.
    Deg90,
    /// Turned 180°.
    Deg180,
    /// Turned 270° clockwise (90° anticlockwise).
    Deg270,
}

impl Rotation {
    /// Every rotation, in clockwise order.
    pub const ALL: [Rotation; 4] = [
        Rotation::Deg0,
        Rotation::Deg90,
        Rotation::Deg180,
        Rotation::Deg270,
    ];

    /// The angle in degrees (0, 90, 180 or 270).
    pub const fn degrees(self) -> u16 {
        match self {
            Rotation::Deg0 => 0,
            Rotation::Deg90 => 90,
            Rotation::Deg180 => 180,
            Rotation::Deg270 => 270,
        }
    }

    /// The rotation of `d` degrees; `None` unless `d` is 0, 90, 180 or 270.
    pub fn from_degrees(d: u16) -> Option<Rotation> {
        Rotation::ALL.into_iter().find(|r| r.degrees() == d)
    }

    /// Whether the rotation swaps width and height (90° and 270°).
    pub const fn swaps_axes(self) -> bool {
        matches!(self, Rotation::Deg90 | Rotation::Deg270)
    }
}

/// How a role's content is turned onto its panel: rotated clockwise by
/// `rotation`, then (when `mirror`) flipped horizontally as seen on the
/// panel. The default is no transform.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RoleTransform {
    /// Clockwise rotation of the picture.
    pub rotation: Rotation,
    /// Horizontal flip of the picture as seen on the panel, applied after
    /// the rotation.
    pub mirror: bool,
}

impl RoleTransform {
    /// No rotation, no mirror.
    pub const NONE: RoleTransform = RoleTransform {
        rotation: Rotation::Deg0,
        mirror: false,
    };

    /// Whether this is the identity (no rotation, no mirror).
    pub const fn is_identity(self) -> bool {
        matches!(self.rotation, Rotation::Deg0) && !self.mirror
    }

    /// The size a role is laid out at for a `window` of `(w, h)` pixels:
    /// width and height swapped for 90° and 270°, unchanged otherwise.
    pub const fn layout_size(self, window: (u32, u32)) -> (u32, u32) {
        if self.rotation.swaps_axes() {
            (window.1, window.0)
        } else {
            window
        }
    }

    /// The layout pixel shown at window pixel `(x, y)` of a `window` of
    /// `(w, h)` pixels (the inverse of the transform; the layout is
    /// [`layout_size`](Self::layout_size)). Coordinates outside the
    /// window are clamped to it; a zero-sized window gives `(0, 0)`.
    pub fn source_pixel(self, window: (u32, u32), x: u32, y: u32) -> (u32, u32) {
        let (w, h) = window;
        if w == 0 || h == 0 {
            return (0, 0);
        }
        let x = x.min(w - 1);
        let y = y.min(h - 1);
        // Undo the mirror (applied last), then the rotation.
        let x = if self.mirror { w - 1 - x } else { x };
        match self.rotation {
            Rotation::Deg0 => (x, y),
            Rotation::Deg90 => (y, w - 1 - x),
            Rotation::Deg180 => (w - 1 - x, h - 1 - y),
            Rotation::Deg270 => (h - 1 - y, x),
        }
    }
}

/// One connected display with its physical size when the platform reports
/// it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DisplayReport {
    /// Position and pixel size.
    pub info: DisplayInfo,
    /// Active area `[width, height]` in mm, in the same orientation as
    /// `info.bounds` (width along x); `None` when unknown.
    pub physical_mm: Option<[f32; 2]>,
}

/// A named home-cabinet display arrangement.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LayoutPreset {
    /// Stable id (stored in `config.toml` `[cabinet] layout`).
    pub id: &'static str,
    /// Name shown in the menu.
    pub name: &'static str,
    /// Default rotation of the playfield picture.
    pub playfield_rotation: Rotation,
    /// The backglass has its own display.
    pub backglass: bool,
    /// The score display has its own display.
    pub score: bool,
}

impl LayoutPreset {
    /// Displays the preset uses (1, 2 or 3).
    pub fn display_count(&self) -> usize {
        1 + usize::from(self.backglass) + usize::from(self.score)
    }

    /// The default transform of `role`: the playfield turned by
    /// [`playfield_rotation`](Self::playfield_rotation), no mirror; the
    /// other roles untransformed.
    pub fn default_transform(&self, role: SurfaceRole) -> RoleTransform {
        match role {
            SurfaceRole::Playfield => RoleTransform {
                rotation: self.playfield_rotation,
                mirror: false,
            },
            SurfaceRole::Backglass | SurfaceRole::Score => RoleTransform::NONE,
        }
    }
}

/// The named layouts, in menu order.
pub const LAYOUT_PRESETS: [LayoutPreset; 5] = [
    LayoutPreset {
        id: "single",
        name: "Single display",
        playfield_rotation: Rotation::Deg0,
        backglass: false,
        score: false,
    },
    LayoutPreset {
        id: "cabinet2_landscape",
        name: "2 screens, landscape playfield",
        playfield_rotation: Rotation::Deg90,
        backglass: true,
        score: false,
    },
    LayoutPreset {
        id: "cabinet2_portrait",
        name: "2 screens, portrait playfield",
        playfield_rotation: Rotation::Deg0,
        backglass: true,
        score: false,
    },
    LayoutPreset {
        id: "cabinet3_landscape",
        name: "3 screens, landscape playfield",
        playfield_rotation: Rotation::Deg90,
        backglass: true,
        score: true,
    },
    LayoutPreset {
        id: "cabinet3_portrait",
        name: "3 screens, portrait playfield",
        playfield_rotation: Rotation::Deg0,
        backglass: true,
        score: true,
    },
];

/// The preset with this id.
pub fn preset_by_id(id: &str) -> Option<&'static LayoutPreset> {
    LAYOUT_PRESETS.iter().find(|p| p.id == id)
}

/// One role on one display.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RoleAssignment {
    /// The role.
    pub role: SurfaceRole,
    /// [`DisplayInfo::index`] of its display.
    pub display: usize,
    /// How its picture is turned onto the display.
    pub transform: RoleTransform,
}

/// A suggested layout: the preset and the role of each used display.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutSuggestion {
    /// The preset.
    pub preset: &'static LayoutPreset,
    /// Playfield first, then backglass, then score (as the preset uses them).
    pub assignments: ArrayVec<RoleAssignment, 3>,
}

impl LayoutSuggestion {
    /// The display of `role`, if assigned.
    pub fn display_of(&self, role: SurfaceRole) -> Option<usize> {
        self.assignments
            .iter()
            .find(|a| a.role == role)
            .map(|a| a.display)
    }

    /// The topology this suggestion describes: `"single"` is single-monitor
    /// mode with the default PiPs; the others are cabinet mode.
    pub fn topology_mode(&self) -> TopologyMode {
        let playfield = self.display_of(SurfaceRole::Playfield).unwrap_or(0);
        if self.preset.id == "single" {
            TopologyMode::SingleMonitor {
                display: playfield,
                backglass: DEFAULT_BACKGLASS_PIP,
                score: DEFAULT_SCORE_PIP,
            }
        } else {
            TopologyMode::Cabinet {
                playfield,
                backglass: self.display_of(SurfaceRole::Backglass),
                score: self.display_of(SurfaceRole::Score),
            }
        }
    }
}

/// The size key of a display for [`suggest_layout`]: its physical area in
/// mm² when `physical` (a non-finite or negative area counts as 0), else
/// its pixel area.
fn size_key(d: &DisplayReport, physical: bool) -> f64 {
    if physical {
        let [w, h] = d.physical_mm.unwrap_or([0.0, 0.0]);
        let a = f64::from(w) * f64::from(h);
        if a.is_finite() && a > 0.0 { a } else { 0.0 }
    } else {
        u64::from(d.info.bounds.w) as f64 * u64::from(d.info.bounds.h) as f64
    }
}

/// Suggests a layout for the connected `displays`:
///
/// 1. No displays: `None`.
/// 2. The size key of a display is its physical area when every display
///    reports a physical size, else its pixel area.
/// 3. Displays are ranked by size key, largest first (ties: the earlier in
///    the slice); the playfield is the largest, the backglass the second,
///    the score display the third; the rest are unassigned. A display whose
///    [`DisplayInfo::index`] repeats an earlier one is ignored.
/// 4. One display gives `"single"`, two `"cabinet2_*"`, three or more
///    `"cabinet3_*"`; `_portrait` when the playfield display is taller than
///    wide in pixels, else `_landscape`.
/// 5. Each assignment's transform is the preset's
///    [`LayoutPreset::default_transform`].
///
/// Deterministic; never panics.
pub fn suggest_layout(displays: &[DisplayReport]) -> Option<LayoutSuggestion> {
    // Unique displays by index, in slice order.
    let mut unique: Vec<(usize, &DisplayReport)> = Vec::with_capacity(displays.len());
    for (pos, d) in displays.iter().enumerate() {
        if !unique.iter().any(|(_, u)| u.info.index == d.info.index) {
            unique.push((pos, d));
        }
    }
    if unique.is_empty() {
        return None;
    }
    let physical = unique.iter().all(|(_, d)| d.physical_mm.is_some());
    let mut ranked: Vec<(f64, usize, &DisplayReport)> = unique
        .iter()
        .map(|&(pos, d)| (size_key(d, physical), pos, d))
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let playfield = ranked[0].2;
    let portrait = playfield.info.bounds.h > playfield.info.bounds.w;
    let id = match (ranked.len(), portrait) {
        (1, _) => "single",
        (2, false) => "cabinet2_landscape",
        (2, true) => "cabinet2_portrait",
        (_, false) => "cabinet3_landscape",
        (_, true) => "cabinet3_portrait",
    };
    let preset = preset_by_id(id)?;
    let roles = [
        SurfaceRole::Playfield,
        SurfaceRole::Backglass,
        SurfaceRole::Score,
    ];
    let assignments = roles
        .iter()
        .zip(ranked.iter())
        .take(preset.display_count())
        .map(|(&role, &(_, _, d))| RoleAssignment {
            role,
            display: d.info.index,
            transform: preset.default_transform(role),
        })
        .collect();
    Some(LayoutSuggestion {
        preset,
        assignments,
    })
}

/// The physical size `[width, height]` in mm of an EDID base block: bytes
/// 21 and 22 (`0x15`, `0x16`) are the horizontal and vertical screen size
/// in cm. `None` when the block is shorter than 128 bytes, its 8-byte
/// header is not `00 FF FF FF FF FF FF 00`, its checksum (the 128 bytes
/// summed modulo 256) is not 0, or either size is 0 (unknown or an aspect
/// ratio encoding). Never panics.
pub fn edid_physical_size_mm(edid: &[u8]) -> Option<[f32; 2]> {
    const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
    let block = edid.get(..128)?;
    if block[..8] != HEADER {
        return None;
    }
    if block.iter().fold(0u8, |s, b| s.wrapping_add(*b)) != 0 {
        return None;
    }
    let (w, h) = (block[21], block[22]);
    if w == 0 || h == 0 {
        return None;
    }
    Some([f32::from(w) * 10.0, f32::from(h) * 10.0])
}

/// Plans a cabinet topology from role assignments: the playfield window on
/// the playfield's display, a window per other assigned role, and a PiP on
/// the playfield window for each role without an assignment (as
/// [`plan_topology`] does in cabinet mode). Each window's
/// [`WindowPlan::transform`](super::WindowPlan::transform) is the
/// transform of its primary role. Only the first assignment of a role
/// counts; without a playfield assignment the playfield is the first
/// display of `displays`.
///
/// # Errors
/// The errors of [`plan_topology`], in its order: an empty display list,
/// an unknown display, a display assigned twice, invalid PiP geometry.
pub fn plan_assignments(
    displays: &[DisplayInfo],
    assignments: &[RoleAssignment],
) -> Result<TopologyPlan, TopologyError> {
    let first = displays.first().ok_or(TopologyError::NoDisplays)?;
    let find = |role| assignments.iter().find(|a| a.role == role);
    let playfield = find(SurfaceRole::Playfield);
    let backglass = find(SurfaceRole::Backglass);
    let score = find(SurfaceRole::Score);
    let mode = TopologyMode::Cabinet {
        playfield: playfield.map_or(first.index, |a| a.display),
        backglass: backglass.map(|a| a.display),
        score: score.map(|a| a.display),
    };
    let mut plan = plan_topology(displays, &mode)?;
    for w in &mut plan.windows {
        let a = match w.primary_role() {
            Some(SurfaceRole::Playfield) => playfield,
            Some(SurfaceRole::Backglass) => backglass,
            Some(SurfaceRole::Score) => score,
            None => None,
        };
        w.transform = a.map_or(RoleTransform::NONE, |a| a.transform);
    }
    Ok(plan)
}

/// Most displays [`parse_mock_displays`] accepts.
pub const MAX_MOCK_DISPLAYS: usize = 8;

/// Longest `PIN_MOCK_DISPLAYS` value [`parse_mock_displays`] reads (bytes).
pub const MAX_MOCK_DISPLAYS_LEN: usize = 1024;

/// Largest mocked display side (pixels).
const MAX_MOCK_SIDE: u32 = 32_768;

/// Largest mocked physical side (mm).
const MAX_MOCK_MM: f32 = 10_000.0;

/// Parses a `PIN_MOCK_DISPLAYS` value: comma-separated `WxH+X+Y` items
/// (each offset signed: `+X` or `-X`, also `+-X`), each optionally followed
/// by `@HZ` (refresh rate) and then `/PWxPH` (the physical size in mm),
/// e.g. `1080x1920+0+0/530x940,1280x1024+1080+0@60`.
/// The display index is the item's position; at most
/// [`MAX_MOCK_DISPLAYS`] items. Sides are `1..=32768` pixels, positions any
/// `i32`, the refresh rate finite in `(0, 1000]` (default 60), physical
/// sides finite in `(0, 10000]` mm. Content scale is 1.
///
/// # Errors
/// The reason the whole value is unusable (empty, too long, too many
/// items, or a malformed item).
pub fn parse_mock_displays(value: &str) -> Result<Vec<DisplayReport>, String> {
    if value.len() > MAX_MOCK_DISPLAYS_LEN {
        return Err(format!("longer than {MAX_MOCK_DISPLAYS_LEN} bytes"));
    }
    let value = value.trim();
    if value.is_empty() {
        return Err("empty".to_owned());
    }
    let items: Vec<&str> = value.split(',').map(str::trim).collect();
    if items.len() > MAX_MOCK_DISPLAYS {
        return Err(format!(
            "{} displays (at most {MAX_MOCK_DISPLAYS})",
            items.len()
        ));
    }
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            parse_mock_item(index, item).ok_or_else(|| format!("display {index}: {item:?}"))
        })
        .collect()
}

fn parse_mock_item(index: usize, item: &str) -> Option<DisplayReport> {
    let (rest, physical) = match item.split_once('/') {
        Some((r, p)) => (r, Some(p)),
        None => (item, None),
    };
    let (geom, hz) = match rest.split_once('@') {
        Some((g, h)) => (g, Some(h)),
        None => (rest, None),
    };
    // The size ends at the first sign: `WxH+X+Y`, `WxH-X+Y`, ...
    let at = geom.find(['+', '-'])?;
    let (size, pos) = geom.split_at(at);
    let (w, h) = size.split_once('x')?;
    let w: u32 = parse_digits(w)?;
    let h: u32 = parse_digits(h)?;
    if !(1..=MAX_MOCK_SIDE).contains(&w) || !(1..=MAX_MOCK_SIDE).contains(&h) {
        return None;
    }
    let (x, y) = split_position(pos)?;
    let refresh_hz = match hz {
        Some(s) => {
            let v: f32 = parse_decimal(s)?;
            if !(v > 0.0 && v <= 1000.0) {
                return None;
            }
            v
        }
        None => 60.0,
    };
    let physical_mm = match physical {
        Some(p) => {
            let (pw, ph) = p.split_once('x')?;
            let (pw, ph) = (parse_decimal(pw)?, parse_decimal(ph)?);
            let ok = |v: f32| v > 0.0 && v <= MAX_MOCK_MM;
            if !ok(pw) || !ok(ph) {
                return None;
            }
            Some([pw, ph])
        }
        None => None,
    };
    Some(DisplayReport {
        info: DisplayInfo {
            index,
            bounds: Rect::new(x, y, w, h),
            refresh_hz,
            content_scale: 1.0,
        },
        physical_mm,
    })
}

/// A signed `X` then a signed `Y` (`+0+0`, `-1080+0`, `+5-7`, `+-5+7`).
fn split_position(pos: &str) -> Option<(i32, i32)> {
    // X starts with its sign (and may carry a second one: `+-5`); the
    // separator is the next '+' or '-' after X's first digit.
    let bytes = pos.as_bytes();
    let first_digit = bytes.iter().position(u8::is_ascii_digit)?;
    let sep = (first_digit..bytes.len()).find(|&i| bytes[i] == b'+' || bytes[i] == b'-')?;
    let x = parse_signed(&pos[..sep])?;
    let y = parse_signed(&pos[sep..])?;
    Some((x, y))
}

fn parse_digits(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 10 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_signed(s: &str) -> Option<i32> {
    let (neg, digits) = match s.as_bytes().first()? {
        b'+' => (false, &s[1..]),
        b'-' => (true, &s[1..]),
        _ => (false, s),
    };
    // `+-5`: an explicit negative after the separator sign.
    let (neg, digits) = match digits.strip_prefix('-') {
        Some(d) if !neg => (true, d),
        _ => (neg, digits),
    };
    let v = i64::from(parse_digits(digits)?);
    i32::try_from(if neg { -v } else { v }).ok()
}

fn parse_decimal(s: &str) -> Option<f32> {
    let ok = !s.is_empty()
        && s.len() <= 16
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && s.bytes().filter(|b| *b == b'.').count() <= 1
        && s.bytes().any(|b| b.is_ascii_digit());
    if !ok {
        return None;
    }
    let v: f32 = s.parse().ok()?;
    v.is_finite().then_some(v)
}
