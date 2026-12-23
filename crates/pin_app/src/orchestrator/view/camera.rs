//! Frames and cameras of the table view (KP-019) and
//! the camera presets of the machine view (KP-020).
//!
//! # Frames
//!
//! * The **table frame** (the sim's world): metres, x across the playfield,
//!   y up the playfield toward its back edge, z along the playfield normal.
//! * The **room frame** (the PBR world): metres, x to the player's right,
//!   y away from the player (toward the back wall), z up, the floor at
//!   z = 0. Gravity is room −z.
//!
//! [`room_from_table_transform`] maps the first onto the second: a rotation
//! about +x by the playfield pitch, then a translation that puts the centre
//! of the playfield's front edge at `(0, 0, PLAYFIELD_FRONT_HEIGHT_M)`.
//! [`table_camera`] is the top-down camera of the table frame;
//! [`default_room_camera`] is the same camera expressed in the room, and
//! [`table_frame_camera`] maps any room camera back into the table frame.
//!
//! # Presets (KP-020)
//!
//! [`MachineFrame::from_table`] places the machine around the playfield:
//! the room-frame boxes of the cabinet (legs to the floor), its side panels
//! and the backbox, and the score-display window, from the plan bounds, the
//! pitch and the [`CabinetGeometry`]. [`CameraPreset`] lists the twelve
//! desktop presets ([`CameraPreset::DESKTOP`]) plus Custom
//! and Cabinet. Each desktop preset is one row of a data table (view
//! direction, field of view, keep-in-frame set, alignment); a closed-form
//! fit solver places the eye so every keep-set point projects inside NDC
//! `±(1 − CameraRig::MARGIN)` at any aspect, then backs off
//! so the near plane never cuts the cabinet or the backbox.
//!
//! [`CameraRig`] is the stateful layer: it follows the lowest live ball with
//! a critically damped spring advanced in closed form per 1 ms tick
//! (frame-rate independent), caps how fast the following
//! camera moves on screen, keeps the tracked ball in frame, blends preset
//! switches over [`CameraRig::TRANSITION_MS`] with a smootherstep ease, and produces a
//! **room**-frame [`PbrCamera`] for
//! [`TableRenderer::set_camera`](super::TableRenderer::set_camera). Custom
//! ([`CustomCameraParams`]) and Cabinet
//! ([`CabinetCameraParams`], an off-axis projection onto the playfield
//! plane for a flat monitor) are parameter-driven. Everything
//! here is pure, GPU-free and deterministic: time is snapshot tick time
//! only (R6) and `CameraRig::update` does not allocate. Design values and
//! their rationale:.

use super::Mat4;
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::snapshot::BallState;
use pin_render::debug::Camera;
use pin_render::pbr::PbrCamera;
use pin_render::pbr::math::{mul, transform_point};

/// Height of the centre of the playfield's front edge above the room floor
/// (m). A cabinet playfield's front edge sits at roughly waist height of a
/// standing adult; 0.80 m is used until the cabinet geometry (KP-032)
/// drives the attitude.
pub const PLAYFIELD_FRONT_HEIGHT_M: f32 = 0.80;

/// The pitch used when a table's `meta.pitch_deg` is unusable (degrees):
/// the `meta.pitch_deg` default.
pub const DEFAULT_PITCH_DEG: f32 = pin_core::schema::table::DEFAULT_PITCH_DEG;

/// Largest playfield pitch magnitude the renderer accepts (degrees); a
/// `meta.pitch_deg` outside `-45..=45` is replaced by
/// [`DEFAULT_PITCH_DEG`].
pub const MAX_ABS_PITCH_DEG: f32 = 45.0;

/// Whether `deg` is a usable playfield pitch: finite and within
/// `-MAX_ABS_PITCH_DEG..=MAX_ABS_PITCH_DEG`.
pub fn pitch_deg_is_valid(deg: f32) -> bool {
    deg.is_finite() && deg.abs() <= MAX_ABS_PITCH_DEG
}

/// `deg` when [`pitch_deg_is_valid`], [`DEFAULT_PITCH_DEG`] otherwise. A
/// table's `meta.pitch_deg` is untrusted input (R11).
pub fn sanitize_pitch_deg(deg: f32) -> f32 {
    if pitch_deg_is_valid(deg) {
        deg
    } else {
        DEFAULT_PITCH_DEG
    }
}

/// The rigid table → room transform (column-major `m[col][row]`).
///
/// A rotation about +x by `pitch_rad` (table `(0, 1, 0)` → room
/// `(0, cos p, sin p)`, table `(0, 0, 1)` → room `(0, −sin p, cos p)`, x
/// unchanged; table gravity `g·(0, −sin p, −cos p)` becomes room −z), then
/// the translation that puts the table point `front_edge_m` (the centre of
/// the playfield's front edge) at room `(0, 0, PLAYFIELD_FRONT_HEIGHT_M)`.
/// Computed in `f64` and narrowed once. A non-finite pitch is treated as 0
/// and non-finite coordinates of `front_edge_m` as 0.
///
/// The pitch is an argument (not read from a table) so the cabinet attitude
/// of KP-032 can feed it later.
pub fn room_from_table_transform(pitch_rad: f64, front_edge_m: [f64; 3]) -> Mat4 {
    let p = if pitch_rad.is_finite() {
        pitch_rad
    } else {
        0.0
    };
    let f = front_edge_m.map(|v| if v.is_finite() { v } else { 0.0 });
    let (s, c) = (libm::sin(p), libm::cos(p));
    // Rotation columns: R·x, R·y, R·z.
    let r = [[1.0, 0.0, 0.0], [0.0, c, s], [0.0, -s, c]];
    let rf: [f64; 3] =
        core::array::from_fn(|row| r[0][row] * f[0] + r[1][row] * f[1] + r[2][row] * f[2]);
    let t = [-rf[0], -rf[1], f64::from(PLAYFIELD_FRONT_HEIGHT_M) - rf[2]];
    let n = |v: f64| v as f32;
    [
        [n(r[0][0]), n(r[0][1]), n(r[0][2]), 0.0],
        [n(r[1][0]), n(r[1][1]), n(r[1][2]), 0.0],
        [n(r[2][0]), n(r[2][1]), n(r[2][2]), 0.0],
        [n(t[0]), n(t[1]), n(t[2]), 1.0],
    ]
}

/// The inverse of a rigid transform `m` (rotation block transposed,
/// translation `−Rᵀ·t`).
pub fn rigid_inverse(m: &Mat4) -> Mat4 {
    let mut o = [[0.0f32; 4]; 4];
    for c in 0..3 {
        for r in 0..3 {
            o[c][r] = m[r][c];
        }
    }
    let t = [m[3][0], m[3][1], m[3][2]];
    let inv_t = transform_dir(&o, t);
    o[3] = [-inv_t[0], -inv_t[1], -inv_t[2], 1.0];
    o
}

/// `m`'s linear part applied to the direction `v` (no translation).
pub fn transform_dir(m: &Mat4, v: [f32; 3]) -> [f32; 3] {
    core::array::from_fn(|r| m[0][r] * v[0] + m[1][r] * v[1] + m[2][r] * v[2])
}

/// The table transform of a validated playfield: [`room_from_table_transform`]
/// for `pitch_deg` (sanitised with [`sanitize_pitch_deg`]) and the centre
/// of the front edge `(mid x, min y, 0)` of the plan rectangle.
pub fn room_from_plan(pitch_deg: f32, plan: ([f32; 2], [f32; 2])) -> Mat4 {
    let deg = f64::from(sanitize_pitch_deg(pitch_deg));
    let (min, max) = plan;
    let cx = 0.5 * (f64::from(min[0]) + f64::from(max[0]));
    room_from_table_transform(deg.to_radians(), [cx, f64::from(min[1]), 0.0])
}

/// Eye, target, up (table frame) and fov, aspect, near, far of
/// [`table_camera`].
struct TableCameraFrame {
    eye: [f32; 3],
    target: [f32; 3],
    up: [f32; 3],
    fov: f32,
    aspect: f32,
    near: f32,
    far: f32,
}

fn table_camera_frame(min_xy: [f32; 2], max_xy: [f32; 2], aspect: f32) -> TableCameraFrame {
    let fov = 40f32.to_radians();
    let cx = 0.5 * (min_xy[0] + max_xy[0]);
    let cy = 0.5 * (min_xy[1] + max_xy[1]);
    let half_h = 0.5 * (max_xy[1] - min_xy[1]).abs().max(0.01) * 1.03;
    let half_w = 0.5 * (max_xy[0] - min_xy[0]).abs().max(0.01) * 1.03;
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    let half = half_h.max(half_w / aspect);
    let height = half / (0.5 * fov).tan();
    TableCameraFrame {
        eye: [cx, cy, height],
        target: [cx, cy, 0.0],
        up: [0.0, 1.0, 0.0],
        fov,
        aspect,
        near: 0.05,
        far: height + 1.0,
    }
}

/// The perspective camera over a table: looking straight down the table
/// normal at the centre of the plan bounds from a height that shows the
/// whole table at `aspect` (width / height) with a 3 % margin.
pub fn table_camera(min_xy: [f32; 2], max_xy: [f32; 2], aspect: f32) -> PbrCamera {
    let f = table_camera_frame(min_xy, max_xy, aspect);
    PbrCamera::look_at(f.eye, f.target, f.up, f.fov, f.aspect, f.near, f.far)
}

/// [`table_camera`] expressed in the room frame: its eye, target and up
/// mapped through `room_from_table` (the default camera of a
/// [`TableRenderer`](super::TableRenderer)).
pub fn default_room_camera(
    min_xy: [f32; 2],
    max_xy: [f32; 2],
    aspect: f32,
    room_from_table: &Mat4,
) -> PbrCamera {
    let f = table_camera_frame(min_xy, max_xy, aspect);
    PbrCamera::look_at(
        transform_point(room_from_table, f.eye),
        transform_point(room_from_table, f.target),
        transform_dir(room_from_table, f.up),
        f.fov,
        f.aspect,
        f.near,
        f.far,
    )
}

/// A room-frame camera expressed in the table frame: `view = room.view ·
/// room_from_table`, the eye mapped back into the table frame, every other
/// field unchanged. Projecting a table point through it gives the pixel the
/// room camera shows it at.
pub fn table_frame_camera(room: &PbrCamera, room_from_table: &Mat4) -> PbrCamera {
    PbrCamera {
        eye: transform_point(&rigid_inverse(room_from_table), room.eye),
        view: mul(&room.view, room_from_table),
        ..*room
    }
}

/// The debug-overlay camera of a room camera: `view_proj(room) ·
/// room_from_table`, so table-frame debug lines land on the pixels of the
/// PBR meshes (perspective included).
pub fn overlay_camera(room: &PbrCamera, room_from_table: &Mat4) -> Camera {
    Camera {
        view_proj: mul(&room.view_proj(), room_from_table),
    }
}

// ===========================================================================
// Camera presets (KP-020).
// ===========================================================================

type V3 = [f64; 3];

fn v_add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn v_sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn v_scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn v_dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn v_cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn v_norm(a: V3) -> Option<V3> {
    let l = libm::sqrt(v_dot(a, a));
    (l.is_finite() && l > 1e-12).then(|| v_scale(a, 1.0 / l))
}

fn v64(p: [f32; 3]) -> V3 {
    p.map(f64::from)
}

fn v32(p: V3) -> [f32; 3] {
    p.map(|v| v as f32)
}

/// `m · [p, 1]` in `f64` (column-major `m[col][row]`).
fn m_point(m: &Mat4, p: V3) -> V3 {
    core::array::from_fn(|r| {
        f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r])
    })
}

/// `m`'s linear part applied to the direction `d`, in `f64`.
fn m_dir(m: &Mat4, d: V3) -> V3 {
    core::array::from_fn(|r| {
        f64::from(m[0][r]) * d[0] + f64::from(m[1][r]) * d[1] + f64::from(m[2][r]) * d[2]
    })
}

fn box_corners(b: &([f32; 3], [f32; 3])) -> [V3; 8] {
    let (lo, hi) = (v64(b.0), v64(b.1));
    core::array::from_fn(|i| {
        [
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ]
    })
}

/// The plan used when a table's bounds are unusable: a standard-body
/// playfield (0.52 m × 1.07 m) at the table origin.
const DEFAULT_PLAN: ([f32; 2], [f32; 2]) = ([0.0, 0.0], [0.52, 1.07]);

/// Smallest plan extent per axis (m) and the largest coordinate magnitude
/// (m) a sanitised plan keeps.
const MIN_PLAN_EXTENT_M: f32 = 0.01;
const MAX_PLAN_COORD_M: f32 = 100.0;

/// A usable plan rectangle: per axis, non-finite bounds are replaced by
/// [`DEFAULT_PLAN`]'s, swapped bounds are swapped back, coordinates are
/// clamped to ±100 m and the extent is at least 1 cm. A finite, ordered
/// plan of at least 1 cm per axis is returned unchanged.
fn sanitize_plan(plan: ([f32; 2], [f32; 2])) -> ([f32; 2], [f32; 2]) {
    let mut lo = [0.0f32; 2];
    let mut hi = [0.0f32; 2];
    for k in 0..2 {
        let (mut a, mut b) = (plan.0[k], plan.1[k]);
        if !(a.is_finite() && b.is_finite()) {
            a = DEFAULT_PLAN.0[k];
            b = DEFAULT_PLAN.1[k];
        }
        if b < a {
            core::mem::swap(&mut a, &mut b);
        }
        a = a.clamp(-MAX_PLAN_COORD_M, MAX_PLAN_COORD_M);
        b = b.clamp(-MAX_PLAN_COORD_M, MAX_PLAN_COORD_M);
        if b - a < MIN_PLAN_EXTENT_M {
            b = a + MIN_PLAN_EXTENT_M;
        }
        lo[k] = a;
        hi[k] = b;
    }
    (lo, hi)
}

/// The machine as the cameras see it: the table → room
/// transform, the playfield plan and the room-frame boxes of the cabinet,
/// its side panels and the backbox, all derived from the table's plan
/// bounds, its pitch and the cabinet geometry
/// ([`MachineFrame::from_table`]). Every field is in the **room** frame
/// (metres) unless stated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MachineFrame {
    /// The rigid table → room transform (`room_from_plan` of the
    /// sanitised pitch and plan).
    pub room_from_table: Mat4,
    /// The playfield rectangle `(min_xy, max_xy)` in the **table** frame
    /// (sanitised: finite, ordered, at least 1 cm per axis).
    pub plan: ([f32; 2], [f32; 2]),
    /// Axis-aligned box `(min, max)` of the cabinet body and its legs; its
    /// floor-contact face is at z = 0.
    pub cabinet_box: ([f32; 3], [f32; 3]),
    /// Axis-aligned box `(min, max)` of the backbox, translite and speaker
    /// panel included.
    pub backbox_box: ([f32; 3], [f32; 3]),
    /// The four corners of the score-display window on the backbox front
    /// face: bottom-left, bottom-right, top-right, top-left.
    pub score_display: [[f32; 3]; 4],
    /// Axis-aligned box `(min, max)` of the left cabinet side panel (the
    /// side art).
    pub left_side: ([f32; 3], [f32; 3]),
    /// Axis-aligned box `(min, max)` of the right cabinet side panel.
    pub right_side: ([f32; 3], [f32; 3]),
    /// The lockdown bar's rear top edge: the two end points (left, right)
    /// of the horizontal line along room x at the bar's top height
    /// (`front_top`, the body's front top) and `lockdown_bar.depth` behind
    /// the body's front face, across the body width. The playfield is seen
    /// over this line from the player's side.
    pub front_rim: [[f32; 3]; 2],
}

/// `v` when it is finite and positive, `default` otherwise.
fn positive_or(v: f32, default: f64) -> f64 {
    if v.is_finite() && v > 0.0 {
        f64::from(v)
    } else {
        default
    }
}

/// `v` when it is finite, `default` otherwise.
fn finite_or(v: f32, default: f64) -> f64 {
    if v.is_finite() { f64::from(v) } else { default }
}

impl MachineFrame {
    /// The machine frame of a playfield `plan` (table frame, `(min_xy,
    /// max_xy)`, m) pitched by `pitch_deg` (sanitised like
    /// `room_from_plan`) in `cabinet`.
    ///
    /// The playfield is placed as the renderer places it (front-edge centre
    /// at room `(0, 0, 0.80)`); the cabinet is placed around it: across, the playfield's
    /// centreline is the cabinet's `mount.offset_x`; the body front face is
    /// `mount.inset` in front of the playfield's front edge and the body
    /// heights at the front are the cabinet's shifted so the playfield's
    /// front edge is at its mount height; the backbox and the body rear are
    /// placed relative to the playfield's **rear** edge by the cabinet's
    /// own offsets from its nominal playfield rear (`mount.inset +
    /// glass_panel.length · cos(mount.pitch_deg)`), so a longer or shorter
    /// plan or another pitch keeps the backbox behind and above the rear.
    /// The legs reach the floor (z = 0). The cabinet box also encloses the
    /// plan. Non-finite or non-positive cabinet values are replaced by the
    /// default preset's; no input produces a NaN.
    pub fn from_table(
        plan: ([f32; 2], [f32; 2]),
        pitch_deg: f32,
        cabinet: &CabinetGeometry,
    ) -> MachineFrame {
        let plan = sanitize_plan(plan);
        let m = room_from_plan(pitch_deg, plan);
        let (pmin, pmax) = (plan.0.map(f64::from), plan.1.map(f64::from));
        let cx = 0.5 * (pmin[0] + pmax[0]);
        let plan_room: [V3; 4] = [
            m_point(&m, [pmin[0], pmin[1], 0.0]),
            m_point(&m, [pmax[0], pmin[1], 0.0]),
            m_point(&m, [pmax[0], pmax[1], 0.0]),
            m_point(&m, [pmin[0], pmax[1], 0.0]),
        ];
        let rear = m_point(&m, [cx, pmax[1], 0.0]);
        let c = cabinet;
        let mm = 0.001;
        // Body, mount, glass and backbox dimensions (m), sanitised.
        let body_w = positive_or(c.body.width, 560.0) * mm;
        let body_l = positive_or(c.body.length, 1315.0);
        let front_h = positive_or(c.body.front_height, 400.0);
        let rear_h = positive_or(c.body.rear_height, 605.0);
        let wall = positive_or(c.body.wall_thickness, 19.0) * mm;
        let bar_h = finite_or(c.body.lockdown_bar.height, 20.0).max(0.0);
        let bar_d = positive_or(c.body.lockdown_bar.depth, 64.0) * mm;
        let rail_h = finite_or(c.body.side_rail.height, 15.0).max(0.0);
        let offset_x = finite_or(c.mount.offset_x, 0.0).clamp(-2000.0, 2000.0) * mm;
        let inset = finite_or(c.mount.inset, 30.0).clamp(0.0, 2000.0);
        let mount_h = finite_or(c.mount.height, 220.0);
        let mount_pitch = if c.mount.pitch_deg.is_finite() && c.mount.pitch_deg.abs() <= 45.0 {
            f64::from(c.mount.pitch_deg)
        } else {
            f64::from(DEFAULT_PITCH_DEG)
        }
        .to_radians();
        let glass_l = positive_or(c.glass_panel.length, 1092.0);
        let bb = &c.backbox;
        let bb_w = positive_or(bb.width, 730.0) * mm;
        let bb_h = positive_or(bb.height, 730.0) * mm;
        let bb_d = positive_or(bb.depth, 250.0) * mm;
        let bb_front_y = finite_or(bb.front_y, 1065.0);
        let bb_bottom = finite_or(bb.bottom_z, 710.0);
        let sd_w = positive_or(bb.score_display.width, 320.0) * mm;
        let sd_h = positive_or(bb.score_display.height, 80.0) * mm;
        let sd_cv = finite_or(bb.score_display.centre_v, 100.0) * mm;
        // Floor height (m) of a body-fixed point at cabinet y (mm), z (mm)
        // above the body bottom; the default body bottom (490 mm) when the
        // legs give no finite value.
        let floor = |y: f64, z: f64| -> f64 {
            let h = c.floor_height_mm(0.0, y, z);
            let h = if h.is_finite() && h.abs() < 1e5 {
                h
            } else {
                490.0 + z
            };
            h * mm
        };
        // All former profiles give heights at cabinet x=0. Enclose both
        // raised and lowered edges, pivoting about the playfield centre.
        let slope = (c.body_bottom_height_mm(1000., 0.) - c.body_bottom_height_mm(0., 0.)) * mm;
        let slope = if slope.is_finite() { slope } else { 0. };
        let pf_front = floor(inset, mount_h) + slope * offset_x;
        let delta = f64::from(PLAYFIELD_FRONT_HEIGHT_M) - pf_front;
        let rear_nom_y = (inset + glass_l * libm::cos(mount_pitch)) * mm;
        let rear_nom_z = pf_front + glass_l * mm * libm::sin(mount_pitch);
        // Cabinet (y mm, floor height m) relative to the playfield's rear.
        let at_rear = |y_mm: f64, z_floor: f64| -> (f64, f64) {
            (
                rear[1] + (y_mm * mm - rear_nom_y),
                rear[2] + (z_floor - rear_nom_z),
            )
        };
        let (bb_y0, bb_z0) = at_rear(bb_front_y, floor(bb_front_y, bb_bottom));
        let bb_x0 = -0.5 * bb_w - offset_x;
        let backbox_box = (
            [bb_x0, bb_y0, bb_z0 - 0.5 * bb_w * slope.abs()],
            [
                bb_x0 + bb_w,
                bb_y0 + bb_d,
                bb_z0 + bb_h + 0.5 * bb_w * slope.abs(),
            ],
        );
        let body_front_y = -inset * mm;
        let front_top = floor(0.0, front_h + bar_h) + delta;
        let front_bottom = floor(0.0, 0.0) + delta;
        let (body_rear_y, rear_top) = at_rear(body_l, floor(body_l, rear_h + rail_h));
        let (_, rear_bottom) = at_rear(body_l, floor(body_l, 0.0));
        let fold = |f: fn(f64, f64) -> f64, k: usize, init: f64| {
            plan_room.iter().fold(init, |a, p| f(a, p[k]))
        };
        let x0 = fold(f64::min, 0, -0.5 * body_w - offset_x);
        let x1 = fold(f64::max, 0, 0.5 * body_w - offset_x);
        let y0 = fold(f64::min, 1, body_front_y);
        let y1 = fold(f64::max, 1, body_rear_y);
        let z1 = fold(
            f64::max,
            2,
            front_top.max(rear_top) + 0.5 * body_w * slope.abs() - 0.02,
        ) + 0.02;
        let z1 = z1.max(0.05);
        let cabinet_box = ([x0, y0, 0.0], [x1, y1, z1]);
        let side_z0 = (front_bottom.min(rear_bottom) - 0.5 * body_w * slope.abs()).clamp(0.0, z1);
        let left_side = ([x0, y0, side_z0], [x0 + wall, y1, z1]);
        let right_side = ([x1 - wall, y0, side_z0], [x1, y1, z1]);
        let sd_x0 = bb_x0 + 0.5 * bb_w - 0.5 * sd_w;
        let sd_z0 = bb_z0 + sd_cv - 0.5 * sd_h;
        let mut score_display = [
            [sd_x0, bb_y0, sd_z0],
            [sd_x0 + sd_w, bb_y0, sd_z0],
            [sd_x0 + sd_w, bb_y0, sd_z0 + sd_h],
            [sd_x0, bb_y0, sd_z0 + sd_h],
        ];
        for corner in &mut score_display {
            corner[2] += slope * (corner[0] + offset_x);
        }
        // The bar's rear top edge, across the body (the bar spans the
        // interior; the body width is a superset), never behind the body.
        let rim_y = (body_front_y + bar_d).min(body_rear_y);
        let front_rim = [
            [
                -0.5 * body_w - offset_x,
                rim_y,
                front_top - 0.5 * body_w * slope,
            ],
            [
                0.5 * body_w - offset_x,
                rim_y,
                front_top + 0.5 * body_w * slope,
            ],
        ];
        let clean = |v: f64| if v.is_finite() { v as f32 } else { 0.0 };
        let b32 = |b: (V3, V3)| (b.0.map(clean), b.1.map(clean));
        MachineFrame {
            front_rim: front_rim.map(|p| p.map(clean)),
            room_from_table: m,
            plan,
            cabinet_box: b32(cabinet_box),
            backbox_box: b32(backbox_box),
            score_display: score_display.map(|p| p.map(clean)),
            left_side: b32(left_side),
            right_side: b32(right_side),
        }
    }

    /// Table point → room point (`f64`).
    fn room(&self, p: V3) -> V3 {
        m_point(&self.room_from_table, p)
    }

    /// The plan as `f64` `(min, max)` with its length along table y.
    fn plan64(&self) -> ([f64; 2], [f64; 2], f64) {
        let lo = self.plan.0.map(f64::from);
        let hi = self.plan.1.map(f64::from);
        (lo, hi, hi[1] - lo[1])
    }

    /// The room-frame corners of the table-frame plan rectangle between
    /// table `y0` and `y1` (z = 0), anticlockwise from the front left.
    fn plan_strip(&self, y0: f64, y1: f64) -> [V3; 4] {
        let (lo, hi, _) = self.plan64();
        [
            self.room([lo[0], y0, 0.0]),
            self.room([hi[0], y0, 0.0]),
            self.room([hi[0], y1, 0.0]),
            self.room([lo[0], y1, 0.0]),
        ]
    }

    /// The playfield's unit normal (table +z) in the room.
    fn normal(&self) -> V3 {
        v_norm(m_dir(&self.room_from_table, [0.0, 0.0, 1.0])).unwrap_or([0.0, 0.0, 1.0])
    }

    /// The `(y, z)` (room, m) of the lockdown bar's rear top edge
    /// ([`MachineFrame::front_rim`]; it runs along room x).
    fn rim_yz(&self) -> [f64; 2] {
        [
            f64::from(self.front_rim[0][1]),
            f64::from(self.front_rim[0][2]),
        ]
    }

    /// The rule point of the lockdown-bar rule (room): the plan centreline
    /// at [`RIM_RULE_FRACTION`] of the plan length from the front edge.
    fn rim_rule_point(&self) -> V3 {
        let (lo, hi, l) = self.plan64();
        self.room([0.5 * (lo[0] + hi[0]), lo[1] + RIM_RULE_FRACTION * l, 0.0])
    }

    /// The angle (deg above horizontal, in the room's y–z plane) of the
    /// line from the rule point ([`Self::rim_rule_point`]) over the bar's
    /// rear top edge: an eye on the player's side sees the rule point (and
    /// every playfield point beyond it) over the bar exactly when its sight
    /// line to the rule point is steeper than this. `None` when the rule
    /// point is under or in front of the edge (no eye on the player's side
    /// sees it) or the edge is not above it (nothing to clear).
    fn rim_angle_deg(&self) -> Option<f64> {
        let [ry, rz] = self.rim_yz();
        let p = self.rim_rule_point();
        let (dy, dz) = (p[1] - ry, rz - p[2]);
        if dy > 0.0 && dz > 0.0 {
            let a = libm::atan2(dz, dy).to_degrees();
            a.is_finite().then_some(a)
        } else {
            None
        }
    }

    /// The table-plane rest point of the ball-following presets: the
    /// centre of the flipper zone (plan centre across, `0.15 L` up).
    fn rest_point(&self) -> V3 {
        let (lo, hi, l) = self.plan64();
        [
            0.5 * (lo[0] + hi[0]),
            lo[1] + 0.5 * FLIPPER_ZONE_FRACTION * l,
            0.0,
        ]
    }
}

/// Fraction of the plan length, from its front edge, that is the flipper
/// zone (flippers, slings and inlanes; #7).
const FLIPPER_ZONE_FRACTION: f64 = 0.30;

/// Radius around the tracked ball that Follow Close keeps in frame (m,
/// #8).
pub const FOLLOW_CLOSE_RADIUS_M: f32 = 0.300;

/// Radius of the follow window of Follow Close (m): the frame holds a
/// ring of this radius around the follow point (it contains the
/// [`FOLLOW_CLOSE_RADIUS_M`] keep ring).
const FOLLOW_WINDOW_CLOSE_M: f64 = 0.55;

/// A draining ball can hand focus to a launch already halfway up the
/// playfield. Leave room for that ball to keep climbing while the spring
/// catches up, with the lower flippers still visible.
const FOLLOW_WINDOW_FLIPPER_ZONE_M: f64 = 0.60;

/// Minimum radius of the follow window of Follow Wide (m).
const FOLLOW_WINDOW_WIDE_M: f64 = 0.6;

/// Number of points sampled on the Follow Close ring (a circumscribed
/// polygon, so the true circle is inside its projection).
const RING_POINTS: usize = 16;

/// Ball radius the near plane allows for around a followed ball (m; larger
/// than a standard 27 mm ball's 13.5 mm).
const BALL_NEAR_RADIUS_M: f64 = 0.03;

/// Floor of the near plane (m, item 4 of the brief).
const MIN_NEAR_M: f64 = 0.01;

/// A camera preset.
///
/// The twelve desktop presets are [`CameraPreset::DESKTOP`] in the
/// order; [`Custom`](CameraPreset::Custom) is the
/// player-adjusted view and [`Cabinet`](CameraPreset::Cabinet) the flat
/// playfield monitor of a physical cabinet (neither is in the desktop
/// cycle).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraPreset {
    /// #1 (default): whole playfield and whole backbox.
    Standard,
    /// #2: whole playfield and the score display, from lower.
    StandardLow,
    /// #3: the whole machine including legs and floor contact.
    FullMachine,
    /// #4: whole playfield from high above; backbox out of frame.
    HighOverhead,
    /// #5: whole playfield along the playfield normal; backbox out of
    /// frame.
    TopDown,
    /// #6: whole playfield filling the window height; backbox out of frame.
    ClosePlayfield,
    /// #7 (ball-following): flippers, slings and inlanes always; follows
    /// the ball up the table.
    FlipperZone,
    /// #8 (ball-following): the ball and 300 mm around it; backbox out of
    /// frame.
    FollowClose,
    /// #9 (ball-following): the ball and half the playfield; the backbox
    /// enters when the ball is in the top third.
    FollowWide,
    /// #10: whole playfield and the left cabinet side art.
    LeftThreeQuarter,
    /// #11: whole playfield and the right cabinet side art.
    RightThreeQuarter,
    /// #12: whole backbox and the top third of the playfield.
    BackboxShowcase,
    /// The player-adjusted view ([`CustomCameraParams`]).
    Custom,
    /// The flat playfield monitor of a cabinet ([`CabinetCameraParams`]).
    Cabinet,
}

impl CameraPreset {
    /// The twelve desktop presets in the F1–F12 order (#1 .. #12).
    /// Neither Custom nor Cabinet is in it.
    pub const DESKTOP: [CameraPreset; 12] = [
        CameraPreset::Standard,
        CameraPreset::StandardLow,
        CameraPreset::FullMachine,
        CameraPreset::HighOverhead,
        CameraPreset::TopDown,
        CameraPreset::ClosePlayfield,
        CameraPreset::FlipperZone,
        CameraPreset::FollowClose,
        CameraPreset::FollowWide,
        CameraPreset::LeftThreeQuarter,
        CameraPreset::RightThreeQuarter,
        CameraPreset::BackboxShowcase,
    ];

    /// The display name (table).
    pub fn name(self) -> &'static str {
        match self {
            CameraPreset::Standard => "Standard",
            CameraPreset::StandardLow => "Standard Low",
            CameraPreset::FullMachine => "Full Machine",
            CameraPreset::HighOverhead => "High Overhead",
            CameraPreset::TopDown => "Top-Down",
            CameraPreset::ClosePlayfield => "Close Playfield",
            CameraPreset::FlipperZone => "Flipper Zone",
            CameraPreset::FollowClose => "Follow Close",
            CameraPreset::FollowWide => "Follow Wide",
            CameraPreset::LeftThreeQuarter => "Left Three-Quarter",
            CameraPreset::RightThreeQuarter => "Right Three-Quarter",
            CameraPreset::BackboxShowcase => "Backbox Showcase",
            CameraPreset::Custom => "Custom",
            CameraPreset::Cabinet => "Cabinet",
        }
    }

    /// Whether the preset follows the lowest live ball (Flipper Zone,
    /// Follow Close, Follow Wide).
    pub fn is_following(self) -> bool {
        matches!(
            self,
            CameraPreset::FlipperZone | CameraPreset::FollowClose | CameraPreset::FollowWide
        )
    }

    /// The preset's row of [`PRESET_DEFS`] (desktop presets only).
    fn def(self) -> Option<&'static PresetDef> {
        CameraPreset::DESKTOP
            .iter()
            .position(|p| *p == self)
            .map(|i| &PRESET_DEFS[i])
    }
}

/// The view direction of a preset.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ViewDir {
    /// Room-frame direction: `yaw_deg` turns the view from room +y toward
    /// +x (the eye moves to the player's left), `pitch_deg` tilts it down
    /// from horizontal.
    Room { yaw_deg: f64, pitch_deg: f64 },
    /// Along the playfield normal (table −z), table +y up the screen.
    PlayfieldNormal,
}

/// The "must keep in frame" set of a preset (table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeepSet {
    /// Whole playfield and whole backbox.
    PlayfieldBackbox,
    /// Whole playfield and the score-display window.
    PlayfieldScore,
    /// Cabinet (with legs and floor contact) and backbox.
    Machine,
    /// Whole playfield.
    Playfield,
    /// The flipper zone and the tracked ball.
    FlipperZone,
    /// The tracked ball and the ring of [`FOLLOW_CLOSE_RADIUS_M`] around
    /// the follow point.
    FollowRing,
    /// The tracked ball and the full-width plan strip of length L/2 centred
    /// on the follow point; the backbox's lower front edge when the follow
    /// point is in the top third.
    FollowHalf,
    /// Whole playfield and the left side panel.
    PlayfieldLeftSide,
    /// Whole playfield and the right side panel.
    PlayfieldRightSide,
    /// Whole backbox and the top third of the playfield.
    BackboxTopThird,
}

/// Vertical placement of the fitted keep-set when the frame has room to
/// spare vertically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Align {
    /// Centred.
    Centre,
    /// The keep-set's top touches the top margin (pushes the backbox, which
    /// projects above the playfield, out of the frame).
    Top,
    /// The follow point at the frame centre (following presets): the frame
    /// is the smallest one centred on it that holds the keep-set.
    Follow,
}

/// One row of the preset table (presets are data).
#[derive(Clone, Copy, Debug, PartialEq)]
struct PresetDef {
    view: ViewDir,
    fov_deg: f64,
    keep: KeepSet,
    align: Align,
    /// The lockdown-bar rule ([`MachineFrame::rim_angle_deg`]): `None` for
    /// the presets it does not cover (Full Machine, Backbox Showcase) and
    /// for views along the playfield normal; otherwise the angle (deg) by
    /// which the centre ray of the view may be shallower than the line from
    /// the rule point over the bar's rear top edge (negative: steeper by
    /// that much). It sets the floor of the view's pitch
    /// ([`preset_view`]).
    rim_deg: Option<f64>,
}

const fn room_def(
    yaw_deg: f64,
    pitch_deg: f64,
    fov_deg: f64,
    keep: KeepSet,
    align: Align,
    rim_deg: Option<f64>,
) -> PresetDef {
    PresetDef {
        view: ViewDir::Room { yaw_deg, pitch_deg },
        fov_deg,
        keep,
        align,
        rim_deg,
    }
}

/// The twelve desktop presets, in [`CameraPreset::DESKTOP`] order. The eye
/// distance (and lateral and vertical position) is not stored: the fit
/// solver derives it per machine and aspect from the keep-set.
const PRESET_DEFS: [PresetDef; 12] = [
    // Wider glass-to-backbox coverage lets the eye sit closer to player
    // height. The centre ray can be shallower while the bottom of the
    // frame still looks over the lockdown bar (the rim solver remains active).
    room_def(
        0.0,
        24.0,
        72.0,
        KeepSet::PlayfieldBackbox,
        Align::Centre,
        Some(27.5),
    ),
    room_def(
        0.0,
        20.0,
        58.0,
        KeepSet::PlayfieldScore,
        Align::Centre,
        Some(20.5),
    ),
    // Look from the plunger side to keep the returning ball clear of
    // the central VUK guide in the low, whole-machine view.
    room_def(-22.0, 18.0, 36.0, KeepSet::Machine, Align::Centre, None),
    room_def(0.0, 66.0, 38.0, KeepSet::Playfield, Align::Top, Some(7.5)),
    PresetDef {
        view: ViewDir::PlayfieldNormal,
        fov_deg: 34.0,
        keep: KeepSet::Playfield,
        align: Align::Top,
        rim_deg: None,
    },
    room_def(0.0, 39.0, 39.0, KeepSet::Playfield, Align::Top, Some(7.5)),
    room_def(
        0.0,
        45.0,
        44.0,
        KeepSet::FlipperZone,
        Align::Follow,
        Some(-2.0),
    ),
    room_def(
        0.0,
        64.0,
        56.0,
        KeepSet::FollowRing,
        Align::Follow,
        Some(6.0),
    ),
    room_def(
        0.0,
        48.0,
        48.0,
        KeepSet::FollowHalf,
        Align::Follow,
        Some(-2.0),
    ),
    room_def(
        32.0,
        30.0,
        46.0,
        KeepSet::PlayfieldLeftSide,
        Align::Centre,
        Some(8.0),
    ),
    room_def(
        -32.0,
        30.0,
        46.0,
        KeepSet::PlayfieldRightSide,
        Align::Centre,
        Some(8.0),
    ),
    room_def(
        0.0,
        6.0,
        40.0,
        KeepSet::BackboxTopThird,
        Align::Centre,
        None,
    ),
];

/// Fraction of the plan length, from its front edge, from which on the
/// presets of the lockdown-bar rule see the playfield over the bar (#114
/// fix 1; nearer the front edge the playfield is under the bar).
const RIM_RULE_FRACTION: f64 = 0.10;

/// Largest pitch (deg below horizontal) the lockdown-bar floor gives a
/// room view.
const MAX_RIM_PITCH_DEG: f64 = 80.0;

/// The clearance (m) by which the raise step of the lockdown-bar rule
/// ([`rim_raise`]) passes the sight line to the rule point above the bar's
/// rear top edge.
const RIM_CLEARANCE_M: f64 = 0.010;

/// The view direction of `def` on `frame`: its row's, with the pitch of a
/// room view raised to the lockdown-bar floor when [`PresetDef::rim_deg`]
/// is set. The floor is the pitch whose centre ray, seen in the room's
/// vertical y–z plane (the bar's edge runs along x), is `rim_deg` shallower
/// than the line over the bar ([`MachineFrame::rim_angle_deg`]): `tan α =
/// tan(pitch) / cos(yaw)`. Capped at [`MAX_RIM_PITCH_DEG`] (never below the
/// row's pitch). Closed form; depends only on the frame, so a rig's view
/// direction is constant.
fn preset_view(frame: &MachineFrame, def: &PresetDef) -> ViewDir {
    match (def.view, def.rim_deg, frame.rim_angle_deg()) {
        (ViewDir::Room { yaw_deg, pitch_deg }, Some(rim), Some(theta)) => {
            let alpha = (theta - rim).clamp(0.0, MAX_RIM_PITCH_DEG);
            let floor =
                libm::atan(libm::tan(alpha.to_radians()) * libm::cos(yaw_deg.to_radians()).abs())
                    .to_degrees();
            let floor = floor.min(MAX_RIM_PITCH_DEG);
            ViewDir::Room {
                yaw_deg,
                pitch_deg: if floor.is_finite() {
                    pitch_deg.max(floor)
                } else {
                    pitch_deg
                },
            }
        }
        (v, _, _) => v,
    }
}

/// The camera basis of `def` on `frame` ([`preset_view`]).
fn preset_basis(frame: &MachineFrame, def: &PresetDef) -> Basis {
    Basis::of(frame, preset_view(frame, def))
}

/// A right-handed camera basis: forward `f`, right `r`, up `u` (room).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Basis {
    f: V3,
    r: V3,
    u: V3,
}

impl Basis {
    /// The basis looking along `f` with `hint` as the approximate up.
    fn new(f: V3, hint: V3) -> Basis {
        let f = v_norm(f).unwrap_or([0.0, 1.0, 0.0]);
        let r = v_norm(v_cross(f, hint))
            .or_else(|| v_norm(v_cross(f, [0.0, 1.0, 0.0])))
            .unwrap_or([1.0, 0.0, 0.0]);
        Basis {
            f,
            r,
            u: v_cross(r, f),
        }
    }

    fn of(frame: &MachineFrame, view: ViewDir) -> Basis {
        match view {
            ViewDir::Room { yaw_deg, pitch_deg } => {
                let (sy, cy) = (
                    libm::sin(yaw_deg.to_radians()),
                    libm::cos(yaw_deg.to_radians()),
                );
                let (sp, cp) = (
                    libm::sin(pitch_deg.to_radians()),
                    libm::cos(pitch_deg.to_radians()),
                );
                Basis::new([cp * sy, cp * cy, -sp], [0.0, 0.0, 1.0])
            }
            ViewDir::PlayfieldNormal => Basis::new(
                v_scale(frame.normal(), -1.0),
                m_dir(&frame.room_from_table, [0.0, 1.0, 0.0]),
            ),
        }
    }
}

/// Upper bound on the size of a keep-set.
const MAX_KEEP: usize = 48;

/// A keep-set: a fixed-size point list (no allocation).
#[derive(Clone, Copy, Debug)]
struct Pts {
    p: [V3; MAX_KEEP],
    n: usize,
}

impl Pts {
    fn new() -> Pts {
        Pts {
            p: [[0.0; 3]; MAX_KEEP],
            n: 0,
        }
    }

    fn push(&mut self, v: V3) {
        if self.n < MAX_KEEP {
            self.p[self.n] = v;
            self.n += 1;
        }
    }

    fn extend(&mut self, vs: &[V3]) {
        for v in vs {
            self.push(*v);
        }
    }

    fn as_slice(&self) -> &[V3] {
        &self.p[..self.n]
    }
}

/// Where a following preset looks: the smoothed table-plane follow point,
/// the height of the plane through the tracked ball (table z) and the
/// tracked ball itself (table frame), when there is one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FollowAt {
    s: [f64; 2],
    z: f64,
    ball: Option<V3>,
    /// The table-plane velocity of the follow point (m/s).
    v: [f64; 2],
}

impl FollowAt {
    fn rest(frame: &MachineFrame) -> FollowAt {
        let r = frame.rest_point();
        FollowAt {
            s: [r[0], r[1]],
            z: r[2],
            ball: None,
            v: [0.0; 2],
        }
    }
}

/// The keep-set of `keep` (room frame).
///
/// With `window = Some(aspect)`, a following preset's set also holds its
/// follow window (a framing aid, not part of the rule) for a
/// frame of that aspect ([`follow_window_radii`]).
fn keep_points(frame: &MachineFrame, keep: KeepSet, at: &FollowAt, window: Option<f64>) -> Pts {
    let mut pts = Pts::new();
    let (lo, hi, l) = frame.plan64();
    let playfield = frame.plan_strip(lo[1], hi[1]);
    let ball = at.ball.map(|b| frame.room(b));
    match keep {
        KeepSet::PlayfieldBackbox => {
            pts.extend(&playfield);
            pts.extend(&box_corners(&frame.backbox_box));
        }
        KeepSet::PlayfieldScore => {
            pts.extend(&playfield);
            pts.extend(&frame.score_display.map(v64));
        }
        KeepSet::Machine => {
            pts.extend(&box_corners(&frame.cabinet_box));
            pts.extend(&box_corners(&frame.backbox_box));
        }
        KeepSet::Playfield => pts.extend(&playfield),
        KeepSet::PlayfieldLeftSide => {
            pts.extend(&playfield);
            pts.extend(&box_corners(&frame.left_side));
        }
        KeepSet::PlayfieldRightSide => {
            pts.extend(&playfield);
            pts.extend(&box_corners(&frame.right_side));
        }
        KeepSet::BackboxTopThird => {
            pts.extend(&box_corners(&frame.backbox_box));
            pts.extend(&frame.plan_strip(lo[1] + 2.0 * l / 3.0, hi[1]));
        }
        KeepSet::FlipperZone => {
            pts.extend(&frame.plan_strip(lo[1], lo[1] + FLIPPER_ZONE_FRACTION * l));
        }
        KeepSet::FollowRing => {
            let r = f64::from(FOLLOW_CLOSE_RADIUS_M)
                / libm::cos(core::f64::consts::PI / RING_POINTS as f64);
            for i in 0..RING_POINTS {
                let a = 2.0 * core::f64::consts::PI * i as f64 / RING_POINTS as f64;
                pts.push(frame.room([
                    at.s[0] + r * libm::cos(a),
                    at.s[1] + r * libm::sin(a),
                    at.z,
                ]));
            }
        }
        KeepSet::FollowHalf => {
            let half = 0.5 * l;
            let y0 = (at.s[1] - 0.5 * half).clamp(lo[1], hi[1] - half);
            let strip = frame.plan_strip(y0, y0 + half);
            pts.extend(&strip);
            // The backbox's lower front edge, pulled in continuously as the
            // follow point climbs from L/2 to the top third (2L/3).
            let t = ((at.s[1] - (lo[1] + 0.5 * l)) / (l / 6.0)).clamp(0.0, 1.0);
            let w = t * t * (3.0 - 2.0 * t);
            if w > 0.0 {
                let (bl, bh) = (v64(frame.backbox_box.0), v64(frame.backbox_box.1));
                let edge = [[bl[0], bl[1], bl[2]], [bh[0], bl[1], bl[2]]];
                for (k, e) in edge.iter().enumerate() {
                    let base = strip[3 - k];
                    pts.push(v_add(base, v_scale(v_sub(*e, base), w)));
                }
            }
        }
    }
    let radius = match keep {
        KeepSet::FollowRing => FOLLOW_WINDOW_CLOSE_M,
        KeepSet::FlipperZone => FOLLOW_WINDOW_FLIPPER_ZONE_M,
        // Keep half a playfield diagonal available on wide and long tables.
        // A transfer can switch the tracked ball across both axes in one tick.
        KeepSet::FollowHalf => FOLLOW_WINDOW_WIDE_M.max(0.5 * libm::hypot(hi[0] - lo[0], l)),
        _ => 0.0,
    };
    if let (Some(aspect), true) = (window, radius > 0.0) {
        // The follow window: an ellipse around the aim (the
        // follow point, led for Follow Close), wide enough that the speed
        // cap rarely binds in play. Centred on the aim, it keeps the fit
        // distance independent of the lead.
        let [mut rx, ry] = follow_window_radii(keep, radius, aspect);
        let c = follow_aim(keep, at);
        if keep == KeepSet::FollowRing {
            // A drain can hand focus straight to the opposite shooter
            // lane. Near either side, include the far rail in the fit
            // without widening the view in the middle of the playfield.
            let x = c[0].clamp(lo[0], hi[0]);
            rx = rx.max((hi[0] - x).max(x - lo[0]));
        }
        let k = 1.0 / libm::cos(core::f64::consts::PI / RING_POINTS as f64);
        for i in 0..RING_POINTS {
            let a = 2.0 * core::f64::consts::PI * i as f64 / RING_POINTS as f64;
            pts.push(frame.room([
                c[0] + k * rx * libm::cos(a),
                c[1] + k * ry * libm::sin(a),
                at.z,
            ]));
        }
    }
    if let (Some(b), true) = (
        ball,
        matches!(
            keep,
            KeepSet::FlipperZone | KeepSet::FollowRing | KeepSet::FollowHalf
        ),
    ) {
        pts.push(b);
    }
    pts
}

/// Exponent of the aspect in Follow Close's window width on frames
/// narrower than square ([`follow_window_radii`]).
const PORTRAIT_WINDOW_EXPONENT: f64 = 0.4;

/// The follow window's radii `[across, along]` the table (m) for a frame
/// of `aspect` (width / height). Follow Close's window narrows across the
/// table on frames narrower than square (`radius · aspect^0.4` for
/// aspect < 1, never below the [`FOLLOW_CLOSE_RADIUS_M`] keep ring), so a
/// portrait frame, which the window's width fits, is not made about twice
/// as tall as a landscape one (that put the backbox in view and the ball
/// high in the frame); it stays wide enough that a new lowest ball across
/// the table rarely forces a jump. The other windows are circles. A
/// continuous function of the aspect, non-decreasing in it and between the
/// keep ring and `radius` (non-finite or non-positive aspect: 1).
fn follow_window_radii(keep: KeepSet, radius: f64, aspect: f64) -> [f64; 2] {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    match keep {
        KeepSet::FollowRing => {
            let across = (radius * libm::pow(aspect.min(1.0), PORTRAIT_WINDOW_EXPONENT))
                .max(f64::from(FOLLOW_CLOSE_RADIUS_M));
            [across.min(radius), radius]
        }
        _ => [radius, radius],
    }
}

/// How far ahead (s) of the follow point Follow Close aims, along the
/// follow point's own velocity: `1/ω`, which turns the aim's step response
/// into `1 − e^{−ωt}` (no overshoot) and halves its lag behind a ball
/// moving at constant speed (the ball stays in the central
/// 50 % during launches).
const FOLLOW_CLOSE_LEAD_S: f64 = 1.0 / FOLLOW_OMEGA;

/// The table point a following preset centres its frame on: the follow
/// point, and for Follow Close the follow point led by
/// [`FOLLOW_CLOSE_LEAD_S`] × its velocity. Deterministic and tick-driven
/// (the velocity is the spring's own state); equal to the follow point
/// when it is at rest.
fn follow_aim(keep: KeepSet, at: &FollowAt) -> V3 {
    let k = if keep == KeepSet::FollowRing {
        FOLLOW_CLOSE_LEAD_S
    } else {
        0.0
    };
    [at.s[0] + k * at.v[0], at.s[1] + k * at.v[1], at.z]
}

/// Closest a fitted eye may be to its nearest keep point along the view
/// direction (m).
const MIN_FIT_DEPTH_M: f64 = 0.05;

/// The fit solver: the eye position, for the
/// fixed orientation `b` and the `lens` (vertical half-angle tangent,
/// aspect, margin), from which every point of `pts` projects inside NDC
/// `±(1 − margin)` on both axes, as close to the points as possible.
///
/// Each point gives four linear constraints on the eye (`|p_r − e_r| ≤
/// k_x (p_f − e_f)`, likewise for up), so the largest feasible `e_f` per
/// axis is closed form; the tighter axis sets `e_f`, the eye's right
/// coordinate centres the set across, and its up coordinate centres it or
/// (with [`Align::Top`]) puts its top on the top margin. Works for any
/// aspect > 0 with no special cases.
///
/// `solids` are point sets of solid boxes (the cabinet, then the backbox):
/// after the fit, the eye backs off along the view direction until each
/// box that would straddle the eye's plane is at least
/// [`NEAR_CLEARANCE_M`] in front of it (item 4: the near plane never cuts
/// machine geometry). Backing off keeps every keep point inside.
fn fit_eye(pts: &[V3], b: &Basis, lens: Lens, align: Align, centre: V3, solids: &[&[V3]]) -> V3 {
    let Lens {
        tan_half,
        aspect,
        margin,
    } = lens;
    let kx = (1.0 - margin) * tan_half * aspect;
    let ky = (1.0 - margin) * tan_half;
    if align == Align::Follow {
        return fit_eye_centred(pts, b, kx, ky, centre, solids);
    }
    let (mut a, mut bb, mut c, mut d) = (
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let mut min_f = f64::INFINITY;
    for p in pts {
        let (pr, pu, pf) = (v_dot(*p, b.r), v_dot(*p, b.u), v_dot(*p, b.f));
        a = a.max(pr - kx * pf);
        bb = bb.max(-pr - kx * pf);
        c = c.max(pu - ky * pf);
        d = d.max(-pu - ky * pf);
        min_f = min_f.min(pf);
    }
    if !(a.is_finite() && bb.is_finite() && c.is_finite() && d.is_finite()) {
        return [0.0, -2.0, 1.5];
    }
    let mut ef = (-(a + bb) / (2.0 * kx))
        .min(-(c + d) / (2.0 * ky))
        .min(min_f - MIN_FIT_DEPTH_M);
    push_back(&mut ef, b, solids);
    let er = 0.5 * (a - bb);
    let eu = match align {
        Align::Top => c + ky * ef,
        Align::Centre | Align::Follow => 0.5 * (c - d),
    };
    let e = v_add(v_add(v_scale(b.r, er), v_scale(b.u, eu)), v_scale(b.f, ef));
    if e.iter().all(|v| v.is_finite()) {
        e
    } else {
        [0.0, -2.0, 1.5]
    }
}

/// [`fit_eye`] with the eye on the line through `centre` along the view
/// direction (so `centre` projects to the frame centre), at the smallest
/// distance `D` for which every point is inside: per point and axis
/// `D ≥ |p_r − c_r| / k − (p_f − c_f)`.
fn fit_eye_centred(pts: &[V3], b: &Basis, kx: f64, ky: f64, centre: V3, solids: &[&[V3]]) -> V3 {
    let (cr, cu, cf) = (v_dot(centre, b.r), v_dot(centre, b.u), v_dot(centre, b.f));
    let mut dist = MIN_FIT_DEPTH_M;
    for p in pts {
        let (pr, pu, pf) = (v_dot(*p, b.r), v_dot(*p, b.u), v_dot(*p, b.f));
        let ahead = pf - cf;
        dist = dist
            .max((pr - cr).abs() / kx - ahead)
            .max((pu - cu).abs() / ky - ahead)
            .max(MIN_FIT_DEPTH_M - ahead);
    }
    let mut ef = cf - dist;
    push_back(&mut ef, b, solids);
    let e = v_add(v_add(v_scale(b.r, cr), v_scale(b.u, cu)), v_scale(b.f, ef));
    if e.iter().all(|v| v.is_finite()) {
        e
    } else {
        [0.0, -2.0, 1.5]
    }
}

/// Backs the eye's forward coordinate `ef` off until each solid box that
/// would straddle the eye's plane is at least [`NEAR_CLEARANCE_M`] in front
/// of it.
fn push_back(ef: &mut f64, b: &Basis, solids: &[&[V3]]) {
    for solid in solids {
        let lo = solid
            .iter()
            .map(|p| v_dot(*p, b.f))
            .fold(f64::INFINITY, f64::min);
        let hi = solid
            .iter()
            .map(|p| v_dot(*p, b.f))
            .fold(f64::NEG_INFINITY, f64::max);
        if hi > *ef && lo < *ef + NEAR_CLEARANCE_M {
            *ef = lo - NEAR_CLEARANCE_M;
        }
    }
}

/// Follow Close lowers its frame for the backbox at most so far that the
/// follow point projects at this NDC height (the ball stays
/// in the central 50 %, |NDC| ≤ 0.5, with headroom for the smoothing lag).
const FOLLOW_CLOSE_MAX_LOWER_NDC: f64 = 0.45;

/// Follow Close keeps the backbox's lowest projected point at or above
/// this NDC height: it may intrude at most `(1 − 0.92) / 2` = 4 % of the
/// frame height (the "backbox out of frame" tolerance is 5 %).
const BACKBOX_EXCLUSION_NDC: f64 = 0.92;

/// The lens of a fit: vertical half-angle tangent, aspect (width /
/// height) and the NDC margin to keep.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lens {
    tan_half: f64,
    aspect: f64,
    margin: f64,
}

/// Smallest depth of a solid box's corners in front of a fitted eye (m).
const NEAR_CLEARANCE_M: f64 = 0.05;

/// Mean depth of `pts` in front of `eye` along `f`, at least 0.1 m (the
/// look-at distance of a fitted pose).
fn mean_depth(pts: &[V3], eye: V3, f: V3) -> f64 {
    if pts.is_empty() {
        return 1.0;
    }
    let sum: f64 = pts.iter().map(|p| v_dot(v_sub(*p, eye), f)).sum();
    let d = sum / pts.len() as f64;
    if d.is_finite() { d.max(0.1) } else { 1.0 }
}

/// A camera pose: what transitions blend. `shift` is the
/// off-axis offset of the projection centre in NDC (`proj[2][0]`,
/// `proj[2][1]`; zero except for the Cabinet preset).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    eye: [f32; 3],
    target: [f32; 3],
    up: [f32; 3],
    fov: f32,
    shift: [f32; 2],
}

impl Pose {
    fn of(eye: V3, b: &Basis, dist: f64, fov: f64, shift: [f64; 2]) -> Pose {
        Pose {
            eye: v32(eye),
            target: v32(v_add(eye, v_scale(b.f, dist))),
            up: v32(b.u),
            fov: fov as f32,
            shift: shift.map(|v| v as f32),
        }
    }

    /// `(1 − s)·a + s·b` per component: exactly `a` at `s = 0` and exactly
    /// `b` at `s = 1`.
    fn lerp(a: &Pose, b: &Pose, s: f32) -> Pose {
        let l = |x: f32, y: f32| (1.0 - s) * x + s * y;
        let l3 = |x: [f32; 3], y: [f32; 3]| core::array::from_fn(|k| l(x[k], y[k]));
        Pose {
            eye: l3(a.eye, b.eye),
            target: l3(a.target, b.target),
            up: l3(a.up, b.up),
            fov: l(a.fov, b.fov),
            shift: [l(a.shift[0], b.shift[0]), l(a.shift[1], b.shift[1])],
        }
    }
}

/// The near and far planes of a camera at `eye` looking along `f`
/// (item 4): near is 0.9 × the smallest positive depth of any corner of the
/// cabinet box, the backbox, the plan and (when given) the ball ± its
/// radius, never below 1 cm; far is beyond every corner of the room (floor
/// and back wall) and the machine.
fn near_far(frame: &MachineFrame, eye: V3, f: V3, ball: Option<V3>) -> (f32, f32) {
    let mut min_pos = f64::INFINITY;
    let mut max_d = 0.0f64;
    let mut see = |p: V3| {
        let d = v_dot(v_sub(p, eye), f);
        if d.is_finite() {
            if d > 0.0 {
                min_pos = min_pos.min(d);
            }
            max_d = max_d.max(d);
        }
    };
    for p in box_corners(&frame.cabinet_box) {
        see(p);
    }
    for p in box_corners(&frame.backbox_box) {
        see(p);
    }
    let (lo, hi, _) = frame.plan64();
    for p in frame.plan_strip(lo[1], hi[1]) {
        see(p);
    }
    if let Some(b) = ball {
        see(v_sub(b, v_scale(f, BALL_NEAR_RADIUS_M)));
        see(v_add(b, v_scale(f, BALL_NEAR_RADIUS_M)));
    }
    // The room: the floor square centred under the playfield, the back
    // wall behind the back edge (scene.rs), as a superset box.
    let c = frame.room([0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.0]);
    let back = frame.room([0.5 * (lo[0] + hi[0]), hi[1], 0.0]);
    let h = 0.5 * f64::from(super::scene::ROOM_FLOOR_SIZE_M);
    let y1 = (c[1] + h).max(back[1] + f64::from(super::scene::ROOM_WALL_GAP_M));
    for i in 0..8 {
        see([
            if i & 1 == 0 { c[0] - h } else { c[0] + h },
            if i & 2 == 0 { c[1] - h } else { y1 },
            if i & 4 == 0 {
                0.0
            } else {
                f64::from(super::scene::ROOM_WALL_HEIGHT_M)
            },
        ]);
    }
    let near = if min_pos.is_finite() {
        (0.9 * min_pos).max(MIN_NEAR_M)
    } else {
        0.05
    };
    let far = (max_d * 1.05 + 0.5).max(near + 1.0);
    (near as f32, far as f32)
}

/// The renderable camera of `pose` at `aspect`, with near and far from
/// [`near_far`].
fn pose_camera(frame: &MachineFrame, pose: &Pose, aspect: f32, ball: Option<V3>) -> PbrCamera {
    let eye = v64(pose.eye);
    let f = v_norm(v_sub(v64(pose.target), eye)).unwrap_or([0.0, 1.0, 0.0]);
    let (near, far) = near_far(frame, eye, f, ball);
    let mut cam = PbrCamera::look_at(pose.eye, pose.target, pose.up, pose.fov, aspect, near, far);
    cam.proj[2][0] = pose.shift[0];
    cam.proj[2][1] = pose.shift[1];
    cam
}

/// Sanitised aspect: non-finite or non-positive → 1.0, then clamped to
/// `1e-3 ..= 1e3`.
fn sanitize_aspect(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 0.0 {
        aspect.clamp(1e-3, 1e3)
    } else {
        1.0
    }
}

/// The settled pose of a desktop preset `def` for the follow state `at`
/// and the eye the fit solver gives (`eye = None`) or a given eye.
fn desktop_pose(
    frame: &MachineFrame,
    def: &PresetDef,
    aspect: f32,
    at: &FollowAt,
    eye: Option<V3>,
) -> Pose {
    let b = preset_basis(frame, def);
    let pts = keep_points(frame, def.keep, at, Some(f64::from(aspect)));
    let eye = eye.unwrap_or_else(|| desktop_eye(frame, def, aspect, at));
    let dist = mean_depth(pts.as_slice(), eye, b.f);
    Pose::of(eye, &b, dist, def.fov_deg.to_radians(), [0.0; 2])
}

/// The fitted eye of a desktop preset (`f64`).
fn desktop_eye(frame: &MachineFrame, def: &PresetDef, aspect: f32, at: &FollowAt) -> V3 {
    let b = preset_basis(frame, def);
    let pts = keep_points(frame, def.keep, at, Some(f64::from(aspect)));
    let cabinet = box_corners(&frame.cabinet_box);
    let backbox = box_corners(&frame.backbox_box);
    let tan_half = libm::tan(0.5 * def.fov_deg.to_radians());
    let lens = Lens {
        tan_half,
        // Reserve extra width in portrait for the feet which extend
        // 64 mm beyond the body on each side. This changes fit only,
        // never the projection's true aspect.
        aspect: if def.keep == KeepSet::Machine {
            f64::from(aspect) * 0.82
        } else {
            f64::from(aspect)
        },
        // Keep some floor around the feet and their contact shadows.
        margin: if def.keep == KeepSet::Machine {
            0.09
        } else {
            f64::from(CameraRig::MARGIN)
        },
    };
    let eye = fit_eye(
        pts.as_slice(),
        &b,
        lens,
        def.align,
        frame.room(follow_aim(def.keep, at)),
        &[&cabinet, &backbox],
    );
    let solids: [&[V3]; 2] = [&cabinet, &backbox];
    let eye = if def.keep == KeepSet::FollowRing {
        follow_close_exclusion(frame, &b, lens, at, eye, &solids)
    } else {
        eye
    };
    if def.rim_deg.is_none() {
        return eye;
    }
    // The lockdown-bar rule (#114 fix 1): Follow Close also keeps the
    // backbox excluded while it rises.
    let rule = frame.room([0.0, rim_rule_y(frame, def.keep, at), 0.0]);
    let target = match def.align {
        Align::Centre => RimTarget {
            rule,
            centre: None,
            keep_out: None,
        },
        Align::Follow => RimTarget {
            rule,
            centre: Some(frame.room(follow_aim(def.keep, at))),
            keep_out: (def.keep == KeepSet::FollowRing).then_some(&backbox),
        },
        Align::Top => return eye,
    };
    rim_raise(frame, &b, lens, pts.as_slice(), eye, target)
}

/// The table y of the nearest playfield point of the keep-set of `keep`
/// that the lockdown-bar rule covers (#114 fix 1): the keep-set's nearest
/// plan y (the flipper zone's or the whole playfield's front edge, the near
/// edge of Follow Close's ring or of Follow Wide's strip, or the tracked
/// ball when it is nearer), never nearer than [`RIM_RULE_FRACTION`] of the
/// plan length from the front edge. Seen over the bar, every keep-set
/// playfield point beyond it and the ball (which is above the playfield)
/// are seen too.
fn rim_rule_y(frame: &MachineFrame, keep: KeepSet, at: &FollowAt) -> f64 {
    let (lo, hi, l) = frame.plan64();
    let rule = lo[1] + RIM_RULE_FRACTION * l;
    let ball_y = at.ball.map_or(f64::INFINITY, |b| b[1]);
    let near = match keep {
        KeepSet::FollowRing => (at.s[1] - f64::from(FOLLOW_CLOSE_RADIUS_M)).min(ball_y),
        KeepSet::FollowHalf => {
            let half = 0.5 * l;
            (at.s[1] - 0.5 * half)
                .clamp(lo[1], hi[1] - half)
                .min(ball_y)
        }
        _ => lo[1],
    };
    if near.is_finite() {
        near.max(rule)
    } else {
        rule
    }
}

/// Lowest NDC height to which the raise step of the lockdown-bar rule moves
/// a following preset's follow point (the ball stays in the
/// central 50 %, with headroom for the smoothing lag).
const RIM_FOLLOW_MAX_LOWER_NDC: f64 = 0.25;

/// What the raise step of the lockdown-bar rule ([`rim_raise`]) clears and
/// respects.
#[derive(Clone, Copy, Debug)]
struct RimTarget<'a> {
    /// The room point to see over the bar's rear top edge.
    rule: V3,
    /// A following preset's aim, kept at NDC y ≥
    /// −[`RIM_FOLLOW_MAX_LOWER_NDC`].
    centre: Option<V3>,
    /// Backbox corners kept at or above NDC y [`BACKBOX_EXCLUSION_NDC`]
    /// (Follow Close).
    keep_out: Option<&'a [V3; 8]>,
}

/// Longest back-off (m) of the raise step of the lockdown-bar rule.
const RIM_MAX_BACK_OFF_M: f64 = 2.0;

/// The raise step of the lockdown-bar rule (#114 fix 1): when `eye` does
/// not see the room point `target.rule` over the bar's rear top edge with
/// [`RIM_CLEARANCE_M`], move it up along the view's up axis (the keep-set
/// moves down the frame) by the distance `t` that clears the edge, after
/// backing it off along the view direction by the smallest distance `d` that
/// leaves room for that raise:
///
/// * every point of `pts` stays inside the margin (`t` is at most the
///   vertical slack the keep-set leaves, which grows by `k_y·d`);
/// * with `centre` (a following preset's aim), `centre` projects at NDC y
///   ≥ −[`RIM_FOLLOW_MAX_LOWER_NDC`];
/// * with `keep_out` (Follow Close's backbox corners), every corner in
///   front of the eye stays at or above NDC y [`BACKBOX_EXCLUSION_NDC`];
/// * `d` is at most [`RIM_MAX_BACK_OFF_M`]; when no `d` in range clears
///   the edge, the eye only rises by what the slack allows at `d = 0`.
///
/// Backing off and rising keep the near-plane clearance of the fit. Closed
/// form (each bound is linear in `d`); idempotent (an eye that clears is
/// returned unchanged); `eye` itself for non-finite results.
fn rim_raise(
    frame: &MachineFrame,
    b: &Basis,
    lens: Lens,
    pts: &[V3],
    eye: V3,
    target: RimTarget<'_>,
) -> V3 {
    let RimTarget {
        rule,
        centre,
        keep_out,
    } = target;
    let [ry, rz] = frame.rim_yz();
    let rz = rz + RIM_CLEARANCE_M;
    let (dy, dz) = (rule[1] - ry, rz - rule[2]);
    let len = libm::sqrt(dy * dy + dz * dz);
    if !(dy > 0.0 && dz > 0.0 && len.is_finite()) {
        return eye;
    }
    // Unit normal (y, z) of the sight line from `rule` over the edge
    // (raised by the clearance), toward the eyes that see over it.
    let n = [dz / len, dy / len];
    let gap = n[0] * (eye[1] - ry) + n[1] * (eye[2] - rz);
    let rate = n[0] * b.u[1] + n[1] * b.u[2];
    if !(gap < 0.0 && rate > 1e-9) {
        return eye;
    }
    // The raise needed after backing off by d: a0 + a1·d.
    let a0 = -gap / rate;
    let a1 = (n[0] * b.f[1] + n[1] * b.f[2]) / rate;
    let ky = (1.0 - lens.margin) * lens.tan_half;
    let (eu, ef) = (v_dot(eye, b.u), v_dot(eye, b.f));
    // The largest raise the bounds allow after backing off by d: each is
    // B0 + B1·d.
    let mut slack = f64::INFINITY;
    for p in pts {
        slack = slack.min(v_dot(*p, b.u) + ky * (v_dot(*p, b.f) - ef) - eu);
    }
    let mut bounds = [(f64::INFINITY, 0.0); 10];
    bounds[0] = (slack.max(0.0), ky);
    if let Some(c) = centre {
        let k = RIM_FOLLOW_MAX_LOWER_NDC * lens.tan_half;
        let c0 = v_dot(c, b.u) - eu + k * (v_dot(c, b.f) - ef);
        bounds[1] = (c0.max(0.0), k);
    }
    if let Some(backbox) = keep_out {
        // Each backbox corner in front stays at or above NDC y
        // BACKBOX_EXCLUSION_NDC.
        let ex = BACKBOX_EXCLUSION_NDC * lens.tan_half;
        for (slot, q) in bounds[2..].iter_mut().zip(backbox.iter()) {
            let depth = v_dot(*q, b.f) - ef;
            if depth > 0.0 {
                *slot = ((v_dot(*q, b.u) - eu - ex * depth).max(0.0), -ex);
            }
        }
    }
    // Smallest d in [0, max] with a0 + a1·d ≤ B0 + B1·d for every bound.
    let (mut lo, mut hi) = (0.0f64, RIM_MAX_BACK_OFF_M);
    for (b0, b1) in bounds {
        let (gap0, gain) = (b0 - a0, b1 - a1);
        if gain > 0.0 {
            lo = lo.max(-gap0 / gain);
        } else if gain < 0.0 {
            hi = hi.min(gap0 / -gain);
        } else if gap0 < 0.0 {
            hi = -1.0;
        }
    }
    let (d, t) = if lo <= hi {
        (lo, a0 + a1 * lo)
    } else {
        (0.0, bounds.iter().fold(a0, |t, b| t.min(b.0)))
    };
    let out = v_add(eye, v_add(v_scale(b.f, -d), v_scale(b.u, t.max(0.0))));
    if out.iter().all(|v| v.is_finite()) {
        out
    } else {
        eye
    }
}

/// For playfield shots Follow Close excludes the backbox (#8).
/// An elevated game at the backbox keeps its own play area in view. The
/// follow point stays near the frame centre, from the
/// centred fit `eye`:
///
/// 1. lower the frame (move the eye along −up, the content up), at most so
///    far that the follow point projects at NDC y
///    [`FOLLOW_CLOSE_MAX_LOWER_NDC`];
/// 2. if the backbox still reaches below NDC [`BACKBOX_EXCLUSION_NDC`],
///    move the eye forward along the view direction (zoom in) by the
///    smallest amount that clears it with that lowering, but never so far
///    that the ball and its 300 mm ring (with the lowering) leave the
///    margin or a solid box comes within [`NEAR_CLEARANCE_M`] of the eye;
/// 3. lower by exactly what the backbox then needs (within the bound of
///    step 1 whenever the zoom of step 2 was not limited; beyond it, on a
///    frame much narrower than 9:16 with the ball at the top, so the
///    backbox exclusion wins over centring), and never so far that the
///    ring leaves the margin.
///
/// Every step is closed form (linear constraints per point): no
/// iteration, no allocation, no per-aspect case.
fn follow_close_exclusion(
    frame: &MachineFrame,
    b: &Basis,
    lens: Lens,
    at: &FollowAt,
    eye: V3,
    solids: &[&[V3]],
) -> V3 {
    let tan_half = lens.tan_half;
    let kx = (1.0 - lens.margin) * tan_half * lens.aspect;
    let ky = (1.0 - lens.margin) * tan_half;
    let lower = FOLLOW_CLOSE_MAX_LOWER_NDC * tan_half;
    let ex = BACKBOX_EXCLUSION_NDC * tan_half;
    let (er, eu, ef) = (v_dot(eye, b.r), v_dot(eye, b.u), v_dot(eye, b.f));
    let centre = frame.room(follow_aim(KeepSet::FollowRing, at));
    // Depth of the follow point (the fit centres it, so its up coordinate
    // is the eye's).
    let dist = v_dot(centre, b.f) - ef;
    let backbox = box_corners(&frame.backbox_box);
    let ring = keep_points(frame, KeepSet::FollowRing, at, None);
    // 2. Smallest zoom that clears the backbox with the largest lowering:
    //    (u_q − eu) + lower·(D − z) ≥ ex·(d_q − z) per corner.
    let mut zoom = 0.0f64;
    for q in &backbox {
        let d = v_dot(*q, b.f) - ef;
        if d > 0.0 {
            let need = (ex * d - (v_dot(*q, b.u) - eu) - lower * dist) / (ex - lower);
            zoom = zoom.max(need);
        }
    }
    // The zoom limit: the ring (with the largest lowering) inside the
    // margin, at least MIN_FIT_DEPTH_M in front, and the solids clear.
    let mut limit = (dist - MIN_FIT_DEPTH_M).max(0.0);
    for p in ring.as_slice() {
        let d = v_dot(*p, b.f) - ef;
        let (pr, pu) = (v_dot(*p, b.r) - er, v_dot(*p, b.u) - eu);
        limit = limit
            .min(d - pr.abs() / kx)
            .min(d + pu / ky)
            .min((ky * d - pu - lower * dist) / (ky - lower))
            .min(d - MIN_FIT_DEPTH_M);
    }
    for solid in solids {
        let lo = solid
            .iter()
            .map(|p| v_dot(*p, b.f))
            .fold(f64::INFINITY, f64::min);
        if lo > ef {
            limit = limit.min(lo - NEAR_CLEARANCE_M - ef);
        }
    }
    let zoom = zoom.min(limit).max(0.0);
    // 3. The lowering the backbox needs at that zoom. When the zoom was
    //    not limited this is within the bound of step 1; when it was (a
    //    frame much narrower than 9:16 with the ball at the top), the
    //    backbox exclusion wins over centring, up to the ring's margin.
    let mut need = 0.0f64;
    for q in &backbox {
        let d = v_dot(*q, b.f) - ef - zoom;
        if d > 0.0 {
            need = need.max(ex * d - (v_dot(*q, b.u) - eu));
        }
    }
    // An elevated game can occupy the front of the backbox. When a live
    // ball is above the cabinet and its 300 mm neighbourhood reaches that
    // box, keep the zoom and centre the aim instead of panning the game
    // itself out of view. The regular spring and per-tick movement cap
    // still apply both on entry and on the return to the playfield.
    let in_backbox = at.ball.is_some_and(|ball| {
        let p = frame.room(ball);
        let (lo, hi) = (v64(frame.backbox_box.0), v64(frame.backbox_box.1));
        let r = f64::from(FOLLOW_CLOSE_RADIUS_M);
        p[2] > f64::from(frame.cabinet_box.1[2])
            && (0..3).all(|i| (lo[i] - r..=hi[i] + r).contains(&p[i]))
    });
    let mut drop = if in_backbox { 0.0 } else { need.max(0.0) };
    // Never so far that a ring point (or the ball) leaves the top margin.
    for p in ring.as_slice() {
        let d = v_dot(*p, b.f) - ef - zoom;
        drop = drop.min(ky * d - (v_dot(*p, b.u) - eu)).max(0.0);
    }
    let out = v_add(v_add(eye, v_scale(b.f, zoom)), v_scale(b.u, -drop));
    if out.iter().all(|v| v.is_finite()) {
        out
    } else {
        eye
    }
}

/// Parameters of the Custom preset. Room frame:
/// the eye is at x = playfield centre x + `lateral_offset_m`, y = front
/// edge y − `distance_m`, z = `height_m`, and looks toward +y pitched down
/// by `pitch_deg` from horizontal (no yaw), with vertical field of view
/// `fov_deg`. [`CustomCameraParams::clamped`] keeps every field in its
/// documented range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CustomCameraParams {
    /// Horizontal distance of the eye in front of the playfield's front
    /// edge (m), [`Self::MIN_DISTANCE_M`] ..= [`Self::MAX_DISTANCE_M`].
    pub distance_m: f32,
    /// Eye height above the floor (m), [`Self::MIN_HEIGHT_M`] ..=
    /// [`Self::MAX_HEIGHT_M`].
    pub height_m: f32,
    /// Downward pitch of the view from horizontal (degrees),
    /// [`Self::MIN_PITCH_DEG`] ..= [`Self::MAX_PITCH_DEG`].
    pub pitch_deg: f32,
    /// Vertical field of view (degrees), [`Self::MIN_FOV_DEG`] ..=
    /// [`Self::MAX_FOV_DEG`].
    pub fov_deg: f32,
    /// Sideways offset of the eye from the playfield centreline (m, +x to
    /// the player's right), ±[`Self::MAX_LATERAL_M`].
    pub lateral_offset_m: f32,
}

impl CustomCameraParams {
    /// Smallest `distance_m`.
    pub const MIN_DISTANCE_M: f32 = 0.1;
    /// Largest `distance_m`.
    pub const MAX_DISTANCE_M: f32 = 4.0;
    /// Smallest `height_m`.
    pub const MIN_HEIGHT_M: f32 = 0.3;
    /// Largest `height_m`.
    pub const MAX_HEIGHT_M: f32 = 3.5;
    /// Smallest `pitch_deg` (looking slightly up).
    pub const MIN_PITCH_DEG: f32 = -20.0;
    /// Largest `pitch_deg` (almost straight down).
    pub const MAX_PITCH_DEG: f32 = 89.0;
    /// Smallest `fov_deg`.
    pub const MIN_FOV_DEG: f32 = 15.0;
    /// Largest `fov_deg`.
    pub const MAX_FOV_DEG: f32 = 100.0;
    /// Largest `lateral_offset_m` magnitude.
    pub const MAX_LATERAL_M: f32 = 2.0;

    /// Every field clamped to its range; a non-finite field is replaced by
    /// the [`Default`] value.
    pub fn clamped(self) -> Self {
        let d = Self::default();
        let c = |v: f32, def: f32, lo: f32, hi: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        CustomCameraParams {
            distance_m: c(
                self.distance_m,
                d.distance_m,
                Self::MIN_DISTANCE_M,
                Self::MAX_DISTANCE_M,
            ),
            height_m: c(
                self.height_m,
                d.height_m,
                Self::MIN_HEIGHT_M,
                Self::MAX_HEIGHT_M,
            ),
            pitch_deg: c(
                self.pitch_deg,
                d.pitch_deg,
                Self::MIN_PITCH_DEG,
                Self::MAX_PITCH_DEG,
            ),
            fov_deg: c(
                self.fov_deg,
                d.fov_deg,
                Self::MIN_FOV_DEG,
                Self::MAX_FOV_DEG,
            ),
            lateral_offset_m: c(
                self.lateral_offset_m,
                d.lateral_offset_m,
                -Self::MAX_LATERAL_M,
                Self::MAX_LATERAL_M,
            ),
        }
    }
}

impl Default for CustomCameraParams {
    /// A Standard-like view of a standard-body machine: 1.1 m in front of
    /// the playfield, eye 1.85 m above the floor, pitched 30° down, 45°
    /// field of view, centred.
    fn default() -> Self {
        CustomCameraParams {
            distance_m: 1.1,
            height_m: 1.85,
            pitch_deg: 30.0,
            fov_deg: 45.0,
            lateral_offset_m: 0.0,
        }
    }
}

fn custom_pose(frame: &MachineFrame, p: CustomCameraParams) -> Pose {
    let p = p.clamped();
    let (lo, hi, _) = frame.plan64();
    let front = frame.room([0.5 * (lo[0] + hi[0]), lo[1], 0.0]);
    let centre = frame.room([0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.0]);
    let eye = [
        front[0] + f64::from(p.lateral_offset_m),
        front[1] - f64::from(p.distance_m),
        f64::from(p.height_m),
    ];
    let a = f64::from(p.pitch_deg).to_radians();
    let b = Basis::new([0.0, libm::cos(a), -libm::sin(a)], [0.0, 0.0, 1.0]);
    let dist = v_dot(v_sub(centre, eye), b.f).max(0.1);
    Pose::of(eye, &b, dist, f64::from(p.fov_deg).to_radians(), [0.0; 2])
}

/// Rotation of the Cabinet preset's picture on its monitor: the picture of
/// [`Deg0`](ScreenRotation::Deg0) turned
/// clockwise on the screen by the given angle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenRotation {
    /// Table +y (toward the backbox) up the screen.
    Deg0,
    /// Turned 90° clockwise: table +y toward the screen's right.
    Deg90,
    /// Turned 180°: table +y down the screen.
    Deg180,
    /// Turned 270° clockwise (90° anticlockwise): table +y toward the
    /// screen's left.
    Deg270,
}

impl From<pin_render::topology::Rotation> for ScreenRotation {
    /// The same clockwise angle (#539 KP-242: a role rotation of the
    /// playfield is the Cabinet camera's screen rotation).
    fn from(r: pin_render::topology::Rotation) -> ScreenRotation {
        use pin_render::topology::Rotation as R;
        match r {
            R::Deg0 => ScreenRotation::Deg0,
            R::Deg90 => ScreenRotation::Deg90,
            R::Deg180 => ScreenRotation::Deg180,
            R::Deg270 => ScreenRotation::Deg270,
        }
    }
}

impl ScreenRotation {
    /// Screen right and up as table-plane directions `(right, up)` (unit
    /// vectors in the table's x/y plane).
    pub fn axes(self) -> ([f64; 2], [f64; 2]) {
        match self {
            ScreenRotation::Deg0 => ([1.0, 0.0], [0.0, 1.0]),
            ScreenRotation::Deg90 => ([0.0, 1.0], [-1.0, 0.0]),
            ScreenRotation::Deg180 => ([-1.0, 0.0], [0.0, -1.0]),
            ScreenRotation::Deg270 => ([0.0, -1.0], [1.0, 0.0]),
        }
    }
}

/// Parameters of the Cabinet preset: the player's
/// eye point in the **table** frame (m; z > 0 above the playfield plane)
/// and the picture's rotation on the monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CabinetCameraParams {
    /// The eye point, table frame (m). A non-finite value or a height
    /// `z <= 0` is replaced by the default.
    pub eye_table_m: [f32; 3],
    /// Rotation of the picture on the monitor.
    pub rotation: ScreenRotation,
}

impl CabinetCameraParams {
    /// Lowest eye height above the playfield plane (m).
    pub const MIN_EYE_HEIGHT_M: f32 = 0.05;
    /// Largest eye coordinate magnitude (m).
    pub const MAX_EYE_COORD_M: f32 = 10.0;

    /// The parameters with a usable eye: a non-finite coordinate or a
    /// height `<= 0` gives the default eye; otherwise the height is at
    /// least [`Self::MIN_EYE_HEIGHT_M`] and every coordinate within
    /// ±[`Self::MAX_EYE_COORD_M`].
    pub fn sanitized(self) -> Self {
        let e = self.eye_table_m;
        let eye = if e.iter().all(|v| v.is_finite()) && e[2] > 0.0 {
            [
                e[0].clamp(-Self::MAX_EYE_COORD_M, Self::MAX_EYE_COORD_M),
                e[1].clamp(-Self::MAX_EYE_COORD_M, Self::MAX_EYE_COORD_M),
                e[2].clamp(Self::MIN_EYE_HEIGHT_M, Self::MAX_EYE_COORD_M),
            ]
        } else {
            Self::default().eye_table_m
        };
        CabinetCameraParams {
            eye_table_m: eye,
            rotation: self.rotation,
        }
    }
}

impl Default for CabinetCameraParams {
    /// The eye 0.65 m above the playfield plane and 0.25 m in front of the
    /// front edge of a standard-body playfield at the table origin (x =
    /// 0.26 m, its centreline); no rotation.
    fn default() -> Self {
        CabinetCameraParams {
            eye_table_m: [0.26, -0.25, 0.65],
            rotation: ScreenRotation::Deg0,
        }
    }
}

/// The physical size of the flat playfield panel of a cabinet (#539
/// KP-242): its active area in metres, `width_m` along the screen's x
/// (as the OS presents the screen) and `height_m` along its y. With a
/// panel the Cabinet camera shows the playfield at true 1:1 scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CabinetPanel {
    /// Active-area width (m).
    pub width_m: f32,
    /// Active-area height (m).
    pub height_m: f32,
}

impl CabinetPanel {
    /// Smallest accepted side (m).
    pub const MIN_SIDE_M: f32 = 0.05;
    /// Largest accepted side (m).
    pub const MAX_SIDE_M: f32 = 5.0;

    /// The panel when both sides are finite and within
    /// [`Self::MIN_SIDE_M`]`..=`[`Self::MAX_SIDE_M`]; `None` otherwise.
    pub fn sanitized(self) -> Option<CabinetPanel> {
        let ok = |v: f32| v.is_finite() && (Self::MIN_SIDE_M..=Self::MAX_SIDE_M).contains(&v);
        (ok(self.width_m) && ok(self.height_m)).then_some(self)
    }

    /// The panel of a `[width, height]` size in mm ([`sanitized`](Self::sanitized)).
    pub fn from_mm(mm: [f32; 2]) -> Option<CabinetPanel> {
        CabinetPanel {
            width_m: mm[0] / 1000.0,
            height_m: mm[1] / 1000.0,
        }
        .sanitized()
    }
}

/// The playfield extent cut off at true scale (#539 KP-242): for a plan of
/// `plan_m = [width, length]` (table x and y, m) shown by the Cabinet
/// camera with `rotation` on a panel of `panel` at pixel `aspect` (width /
/// height), the metres of the plan beyond the visible window along the
/// screen's `[x, y]` (0 when it fits; the cut is split evenly between the
/// two edges). The visible window is `aspect · height_m` by `height_m`.
pub fn true_scale_crop_m(
    plan_m: [f32; 2],
    rotation: ScreenRotation,
    panel: CabinetPanel,
    aspect: f32,
) -> [f32; 2] {
    let aspect = sanitize_aspect(aspect);
    let (right, _) = rotation.axes();
    // The plan's extent along the screen axes.
    let (along_x, along_y) = if right[0] != 0.0 {
        (plan_m[0], plan_m[1])
    } else {
        (plan_m[1], plan_m[0])
    };
    let window = [aspect * panel.height_m, panel.height_m];
    let cut = |plan: f32, win: f32| {
        let d = plan - win;
        if d.is_finite() && d > 0.0 { d } else { 0.0 }
    };
    [cut(along_x, window[0]), cut(along_y, window[1])]
}

/// Flips `camera`'s picture horizontally: NDC x negated (the first row of
/// the projection), depth and y unchanged. Applying it twice restores the
/// camera exactly. A mirrored projection reverses the on-screen triangle
/// winding, so the app draws a mirrored Cabinet view by rendering the
/// unmirrored camera and flipping the finished image (the present path's
/// role-transform blit), never with a mirrored projection.
pub fn mirror_camera_x(camera: &mut PbrCamera) {
    for col in &mut camera.proj {
        col[0] = -col[0];
    }
}

/// Whether `camera`'s projection is mirrored (its x and y axes form a
/// left-handed pair on screen: `proj[0][0] · proj[1][1] < 0`).
pub fn camera_is_mirrored(camera: &PbrCamera) -> bool {
    camera.proj[0][0] * camera.proj[1][1] < 0.0
}

/// The Cabinet pose without a panel ([`cabinet_pose_with`]).
#[cfg(test)]
fn cabinet_pose(frame: &MachineFrame, p: CabinetCameraParams, aspect: f32) -> Pose {
    cabinet_pose_with(frame, p, None, aspect)
}

/// The Cabinet pose: the eye at `eye_table_m` looking along
/// the playfield normal, image plane = the playfield plane, an off-axis
/// frustum. Without a `panel`, its window on the plane is the plan
/// rectangle (rotated by `rotation`) scaled uniformly to fit `aspect` with
/// the margin and centred. With a `panel` (#539 KP-242, true scale) the
/// window is `aspect · height_m` by `height_m` metres centred on the plan
/// centre: plane distances equal on-screen distances, a larger plan is
/// cropped symmetrically, and the eye changes only the parallax of
/// geometry above the plane.
fn cabinet_pose_with(
    frame: &MachineFrame,
    p: CabinetCameraParams,
    panel: Option<CabinetPanel>,
    aspect: f32,
) -> Pose {
    let p = p.sanitized();
    let e = v64(p.eye_table_m);
    let (lo, hi, _) = frame.plan64();
    let (right, up) = p.rotation.axes();
    let mut rr = [f64::INFINITY, f64::NEG_INFINITY];
    let mut uu = [f64::INFINITY, f64::NEG_INFINITY];
    for (x, y) in [
        (lo[0], lo[1]),
        (hi[0], lo[1]),
        (hi[0], hi[1]),
        (lo[0], hi[1]),
    ] {
        let q = [x - e[0], y - e[1]];
        let (a, b) = (
            q[0] * right[0] + q[1] * right[1],
            q[0] * up[0] + q[1] * up[1],
        );
        rr = [rr[0].min(a), rr[1].max(a)];
        uu = [uu[0].min(b), uu[1].max(b)];
    }
    let aspect = f64::from(aspect);
    let keep = 1.0 - f64::from(CameraRig::MARGIN);
    let hh = match panel.and_then(CabinetPanel::sanitized) {
        Some(panel) => 0.5 * f64::from(panel.height_m),
        None => (0.5 * (uu[1] - uu[0])).max(0.5 * (rr[1] - rr[0]) / aspect) / keep,
    };
    let hw = aspect * hh;
    let (cr, cu) = (0.5 * (rr[0] + rr[1]), 0.5 * (uu[0] + uu[1]));
    let d = e[2];
    let m = &frame.room_from_table;
    let eye = m_point(m, e);
    let b = Basis::new(m_dir(m, [0.0, 0.0, -1.0]), m_dir(m, [up[0], up[1], 0.0]));
    let fov = 2.0 * libm::atan(hh / d);
    Pose::of(eye, &b, d, fov, [cr / hw, cu / hh])
}

/// Natural frequency of the follow spring (rad/s): a critically damped
/// spring settles to 2 % of a step in about `5.8 / ω` ≈ 0.24 s.
const FOLLOW_OMEGA: f64 = 24.0;

/// The design speed cap of a following camera: screen
/// displacement of playfield points per second, in frame heights; 2.8 %
/// of the frame height per 1/60 s (the requirement is 3 %; a 17 ms frame
/// then moves at most 2.86 %).
const CAP_FRAME_HEIGHTS_PER_S: f64 = 0.028 * 60.0;

/// The cap per 1 ms tick.
const CAP_PER_TICK: f64 = CAP_FRAME_HEIGHTS_PER_S * 0.001;

/// The tracked ball is kept inside NDC ±this (hard guarantee, inside the
/// 2 % margin).
const BALL_GUARANTEE_NDC: f64 = 0.975;

/// The debt a tick leaves when the move `c` the in-frame guarantee forced
/// exceeds its `allowance` (frame heights; `CameraRig::follow_tick`): the
/// excess `c − allowance`, at most [`MAX_MOVE_DEBT`], repaid by the next
/// ticks. A move larger than one 60 Hz frame's cap by itself
/// (`c > MAX_MOVE_DEBT`, or non-finite) is not owed: only a change of
/// tracked ball or a ball faster than the cap causes it, any frame that
/// contains it is the recorded extreme case, and the spring resumes at
/// once as it did before #456 (repaying it would only stall the camera
/// and, measured on the recorded re-targets, make that frame's jump
/// larger).
fn owed_debt(c: f64, allowance: f64) -> f64 {
    if c.is_finite() && c <= MAX_MOVE_DEBT {
        (c - allowance).clamp(0.0, MAX_MOVE_DEBT)
    } else {
        0.0
    }
}

/// The largest movement debt (frame heights) of the per-tick budget
/// (`CameraRig::follow_tick`): one 60 Hz frame's cap. A correction larger
/// than the allowance plus this (an extreme re-target) is forgiven beyond
/// it, so the spring step pauses at most about one frame after it.
const MAX_MOVE_DEBT: f64 = CAP_FRAME_HEIGHTS_PER_S / 60.0;

/// Updates longer than this many ticks advance the follow spring in closed
/// form for the excess and settle the following camera on its fit.
const MAX_STEPPED_TICKS: u64 = 4_000;

/// The follow state: the smoothed follow point (table
/// frame; its x, y are the table-plane point, its z the height of the plane
/// through the tracked ball), its velocity, its target and the tracked
/// ball.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Follow {
    pos: V3,
    vel: V3,
    target: V3,
    ball: Option<V3>,
}

impl Follow {
    /// Advances the critically damped spring by `h` seconds toward the
    /// held target in closed form (`decay = exp(−ω h)`):
    /// `y(h) = (y + (v + ω y) h) e^{−ωh}`, `v(h) = (v − ω (v + ω y) h) e^{−ωh}`.
    fn step(&mut self, h: f64, decay: f64) {
        for k in 0..3 {
            let y = self.pos[k] - self.target[k];
            let c = self.vel[k] + FOLLOW_OMEGA * y;
            self.pos[k] = self.target[k] + (y + c * h) * decay;
            self.vel[k] = (self.vel[k] - FOLLOW_OMEGA * c * h) * decay;
        }
    }

    fn at(&self) -> FollowAt {
        FollowAt {
            s: [self.pos[0], self.pos[1]],
            z: self.pos[2],
            ball: self.ball,
            v: [self.vel[0], self.vel[1]],
        }
    }
}

/// The lowest live ball (minimum table y; the first of equals), ignoring
/// balls with a non-finite position.
fn lowest_ball(balls: &[BallState]) -> Option<V3> {
    let mut best: Option<V3> = None;
    for b in balls {
        let p = v64(b.position_m);
        if p.iter().all(|v| v.is_finite()) && best.is_none_or(|q| p[1] < q[1]) {
            best = Some(p);
        }
    }
    best
}

/// NDC `(x, y)` of the room point `p` seen from `eye` with basis `b`, or
/// `None` when it is not in front of the eye.
fn ndc_of(b: &Basis, tan_half: f64, aspect: f64, eye: V3, p: V3) -> Option<[f64; 2]> {
    let q = v_sub(p, eye);
    let depth = v_dot(q, b.f);
    (depth > 1e-6).then(|| {
        [
            v_dot(q, b.r) / (depth * tan_half * aspect),
            v_dot(q, b.u) / (depth * tan_half),
        ]
    })
}

/// Largest screen displacement (fraction of the frame height) of the
/// playfield-plane points seen at a 9 × 9 grid of the frame from `from`
/// when the eye moves to `to` (same orientation and lens). Points that
/// leave the frame still count, so this bounds the displacement of the
/// points near the frame edges that stay in frame.
fn grid_shift(
    frame: &MachineFrame,
    b: &Basis,
    tan_half: f64,
    aspect: f64,
    from: V3,
    to: V3,
) -> f64 {
    let n = frame.normal();
    let p0 = frame.room([0.0, 0.0, 0.0]);
    let mut worst = 0.0f64;
    for i in 0..9 {
        for j in 0..9 {
            let g = [-1.0 + 0.25 * i as f64, -1.0 + 0.25 * j as f64];
            let dir = v_add(
                b.f,
                v_add(
                    v_scale(b.r, g[0] * tan_half * aspect),
                    v_scale(b.u, g[1] * tan_half),
                ),
            );
            let t = v_dot(v_sub(p0, from), n) / v_dot(dir, n);
            if !(t.is_finite() && t > 0.0) {
                continue;
            }
            let p = v_add(from, v_scale(dir, t));
            if let Some(q) = ndc_of(b, tan_half, aspect, to, p) {
                let dx = (q[0] - g[0]) * aspect;
                let dy = q[1] - g[1];
                worst = worst.max(0.5 * libm::sqrt(dx * dx + dy * dy));
            }
        }
    }
    worst
}

/// [`grid_shift`] both ways: the points of the old frame and those of the
/// new one.
fn screen_shift(
    frame: &MachineFrame,
    b: &Basis,
    tan_half: f64,
    aspect: f64,
    e0: V3,
    e1: V3,
) -> f64 {
    grid_shift(frame, b, tan_half, aspect, e0, e1)
        .max(grid_shift(frame, b, tan_half, aspect, e1, e0))
}

/// The largest `k` in `0..=1` (to [`CAP_BISECTIONS`] bisections, rounded
/// down) for which `shift(base + k · dir) <= cap`, given
/// `shift(base) <= cap`: 1 when the whole of `dir` fits.
fn cap_fraction(shift: &impl Fn(V3) -> f64, base: V3, dir: V3, cap: f64) -> f64 {
    if shift(v_add(base, dir)) <= cap {
        return 1.0;
    }
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..CAP_BISECTIONS {
        let k = 0.5 * (lo + hi);
        if shift(v_add(base, v_scale(dir, k))) <= cap {
            lo = k;
        } else {
            hi = k;
        }
    }
    lo
}

/// Bisection steps of [`cap_fraction`] (resolution 2⁻¹⁴ of the step).
const CAP_BISECTIONS: usize = 14;

/// An eased blend from `from`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Blend {
    from: Pose,
    elapsed_ms: u64,
}

/// The smootherstep ease `t³ (6t² − 15t + 10)` on `t` clamped to
/// `0..=1`: zero speed (and acceleration) at both ends, monotone.
fn ease(t: f64) -> f64 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        1.0
    };
    t * t * t * (t * (6.0 * t - 15.0) + 10.0)
}

/// The camera layer of the machine view: the current preset,
/// the ball-following state and preset transitions, producing a
/// **room**-frame [`PbrCamera`] for
/// [`TableRenderer::set_camera`](super::TableRenderer::set_camera).
///
/// Pure and deterministic: the state changes only through its methods and
/// depends only on the sequence of calls and of `(tick, balls)` given to
/// [`update`](Self::update) (never on wall-clock time, R6). `update` does
/// not allocate.
#[derive(Clone, Debug)]
pub struct CameraRig {
    frame: MachineFrame,
    aspect: f32,
    preset: CameraPreset,
    custom: CustomCameraParams,
    cabinet: CabinetCameraParams,
    /// The playfield panel of the Cabinet preset (#539; `None`: fit).
    cabinet_panel: Option<CabinetPanel>,
    /// Mirror the Cabinet preset's picture (#539).
    cabinet_mirror: bool,
    last_tick: Option<u64>,
    follow: Follow,
    /// Next target if the current lowest ball drains during multiball.
    handoff: Option<V3>,
    /// The (speed-capped) eye of the current following preset.
    follow_eye: V3,
    /// Movement the in-frame guarantee made beyond the per-tick allowance,
    /// still to be repaid (frame heights, `0..=MAX_MOVE_DEBT`;
    /// [`follow_tick`](Self::follow_tick)).
    move_debt: f64,
    blend: Option<Blend>,
    /// `exp(−ω · 1 ms)`.
    decay_1ms: f64,
}

impl CameraRig {
    /// Duration of a preset transition (ms of tick time, ≤ 300).
    pub const TRANSITION_MS: u32 = 250;

    /// Design margin of the fit solver: keep-set points project inside NDC
    /// `±(1 − MARGIN)` (asks for at least 0.02).
    pub const MARGIN: f32 = 0.03;

    /// A rig for `frame` showing `preset` at `aspect` (sanitised like
    /// [`set_aspect`](Self::set_aspect)), settled: no transition; a
    /// following preset starts at its rest point.
    pub fn new(frame: MachineFrame, preset: CameraPreset, aspect: f32) -> CameraRig {
        let rest = frame.rest_point();
        let mut rig = CameraRig {
            frame,
            aspect: sanitize_aspect(aspect),
            preset,
            custom: CustomCameraParams::default(),
            cabinet: CabinetCameraParams::default(),
            cabinet_panel: None,
            cabinet_mirror: false,
            last_tick: None,
            follow: Follow {
                pos: rest,
                vel: [0.0; 3],
                target: rest,
                ball: None,
            },
            handoff: None,
            follow_eye: [0.0; 3],
            move_debt: 0.0,
            blend: None,
            decay_1ms: libm::exp(-FOLLOW_OMEGA * 0.001),
        };
        rig.follow_eye = rig.desired_follow_eye();
        rig
    }

    /// The machine frame the rig was built for.
    pub fn frame(&self) -> &MachineFrame {
        &self.frame
    }

    /// The current (destination) preset.
    pub fn preset(&self) -> CameraPreset {
        self.preset
    }

    /// The aspect (width / height) the rig fits for.
    pub fn aspect(&self) -> f32 {
        self.aspect
    }

    /// Switches to `p` with an eased blend of [`Self::TRANSITION_MS`] from
    /// the camera as it is now (mid-transition: the blended camera). The
    /// same preset is a no-op.
    pub fn set_preset(&mut self, p: CameraPreset) {
        if p == self.preset {
            return;
        }
        let from = self.current_pose();
        self.preset = p;
        if p.is_following() {
            self.follow_eye = self.desired_follow_eye();
        }
        self.move_debt = 0.0;
        self.blend = Some(Blend {
            from,
            elapsed_ms: 0,
        });
    }

    /// Sets the aspect (width / height); non-finite or `<= 0` is 1.0. The
    /// preset re-fits immediately (no transition).
    pub fn set_aspect(&mut self, aspect: f32) {
        self.aspect = sanitize_aspect(aspect);
        self.follow_eye = self.desired_follow_eye();
        self.move_debt = 0.0;
    }

    /// Sets the Custom preset's parameters ([`CustomCameraParams::clamped`]);
    /// they take effect at once when Custom is the preset.
    pub fn set_custom(&mut self, p: CustomCameraParams) {
        self.custom = p.clamped();
    }

    /// The Custom preset's parameters (clamped).
    pub fn custom(&self) -> CustomCameraParams {
        self.custom
    }

    /// Sets the Cabinet preset's parameters
    /// ([`CabinetCameraParams::sanitized`]); they take effect at once when
    /// Cabinet is the preset.
    pub fn set_cabinet(&mut self, p: CabinetCameraParams) {
        self.cabinet = p.sanitized();
    }

    /// The Cabinet preset's parameters (sanitised).
    pub fn cabinet(&self) -> CabinetCameraParams {
        self.cabinet
    }

    /// Sets the playfield panel of the Cabinet preset (#539 KP-242): with a
    /// panel ([`CabinetPanel::sanitized`]; an unusable one counts as
    /// `None`) the Cabinet camera shows the playfield at true scale, with
    /// `None` it fits the playfield to the frame (the behaviour before
    /// #539). Takes effect at once when Cabinet is the preset.
    pub fn set_cabinet_panel(&mut self, panel: Option<CabinetPanel>) {
        self.cabinet_panel = panel.and_then(CabinetPanel::sanitized);
    }

    /// The Cabinet preset's playfield panel.
    pub fn cabinet_panel(&self) -> Option<CabinetPanel> {
        self.cabinet_panel
    }

    /// Mirrors the Cabinet preset's picture horizontally on the screen,
    /// after its rotation (#539 KP-242): [`camera`](Self::camera) negates
    /// NDC x while Cabinet is the preset. Takes effect at once.
    pub fn set_cabinet_mirror(&mut self, mirror: bool) {
        self.cabinet_mirror = mirror;
    }

    /// Whether the Cabinet preset's picture is mirrored.
    pub fn cabinet_mirror(&self) -> bool {
        self.cabinet_mirror
    }

    /// The panel of a `[width, height]` size in mm
    /// ([`CabinetPanel::from_mm`]; `None` when unusable), for
    /// [`set_cabinet_panel`](Self::set_cabinet_panel).
    pub fn panel_from_mm(mm: [f32; 2]) -> Option<CabinetPanel> {
        CabinetPanel::from_mm(mm)
    }

    /// The playfield cut off at true scale ([`true_scale_crop_m`]).
    pub fn true_scale_crop_m(
        plan_m: [f32; 2],
        rotation: ScreenRotation,
        panel: CabinetPanel,
        aspect: f32,
    ) -> [f32; 2] {
        true_scale_crop_m(plan_m, rotation, panel, aspect)
    }

    /// Flips `camera` horizontally ([`mirror_camera_x`]).
    pub fn mirror_camera_x(camera: &mut PbrCamera) {
        mirror_camera_x(camera);
    }

    /// Whether `camera`'s projection is mirrored ([`camera_is_mirrored`]).
    pub fn camera_is_mirrored(camera: &PbrCamera) -> bool {
        camera_is_mirrored(camera)
    }

    /// Whether the current camera is mirrored: Cabinet is the preset and
    /// its mirror is on.
    pub fn mirrored(&self) -> bool {
        self.preset == CameraPreset::Cabinet && self.cabinet_mirror
    }

    /// Advances the rig to snapshot `tick` with the snapshot's `balls`
    /// (table frame). One call per snapshot; `dt = tick − last tick` ms
    /// (the first call, or a tick that goes backwards, only latches the
    /// tick). The tracked ball is the lowest live ball (minimum table y);
    /// with no ball the follow point eases toward the rest point. The
    /// follow spring and the following camera's speed cap advance in 1 ms
    /// steps, so splitting an interval into more or fewer updates with the
    /// same balls gives the same camera. In each 1 ms tick a following
    /// preset keeps the tracked ball inside the frame (hard guarantee), and
    /// the spring step and the guarantee's correction together move the
    /// camera by at most the cap (2.8 % of the frame height per 1/60 s),
    /// except on an extreme tick where the correction alone exceeds the
    /// cap (a ball faster than the cap, or a change of tracked ball to a
    /// ball outside the kept area): then only that minimal correction is
    /// made (see `follow_tick`). A `dt = 0` update applies the guarantee
    /// once for its balls. Does not allocate.
    pub fn update(&mut self, tick: u64, balls: &[BallState]) {
        match lowest_ball(balls) {
            Some(b) => {
                self.follow.target = b;
                self.follow.ball = Some(b);
            }
            None => {
                self.follow.target = self.frame.rest_point();
                self.follow.ball = None;
            }
        }
        self.handoff = if balls.len() > 1 {
            balls
                .iter()
                .map(|b| v64(b.position_m))
                .filter(|p| Some(*p) != self.follow.ball && p.iter().all(|v| v.is_finite()))
                .min_by(|a, b| a[1].total_cmp(&b[1]))
        } else {
            None
        };
        let dt = match self.last_tick {
            Some(t) if tick > t => tick - t,
            _ => 0,
        };
        self.last_tick = Some(tick);
        if dt > 0 {
            // Ends with the per-tick in-frame guarantee.
            self.advance(dt);
        } else {
            // No tick elapsed but the balls may be new: apply the guarantee
            // here. (Repeating it after a tick's own pan is not a no-op in
            // floating point, so it is skipped then: bit-equal splits.) The
            // correction is owed to the next ticks' budget.
            let e0 = self.follow_eye;
            self.keep_ball_in_frame();
            if self.follow_eye != e0
                && let Some(def) = self.preset.def()
            {
                let c = self.eye_shift(def, e0, self.follow_eye);
                self.move_debt = (self.move_debt + c).clamp(0.0, MAX_MOVE_DEBT);
            }
        }
        if let Some(b) = &mut self.blend {
            b.elapsed_ms = b.elapsed_ms.saturating_add(dt);
            if b.elapsed_ms >= u64::from(Self::TRANSITION_MS) {
                self.blend = None;
            }
        }
    }

    /// The current camera (room frame): the preset's camera, or the blend
    /// toward it during a transition.
    /// While Cabinet is the preset with its mirror on
    /// ([`set_cabinet_mirror`](Self::set_cabinet_mirror)), NDC x is
    /// negated ([`mirror_camera_x`]).
    pub fn camera(&self) -> PbrCamera {
        let pose = self.current_pose();
        let ball = self.follow.ball.map(|b| self.frame.room(b));
        let mut cam = pose_camera(&self.frame, &pose, self.aspect, ball);
        if self.mirrored() {
            mirror_camera_x(&mut cam);
        }
        cam
    }

    /// Whether a preset transition is in progress.
    pub fn in_transition(&self) -> bool {
        self.blend.is_some()
    }

    /// The table-plane follow point (smoothed, table frame, m).
    pub fn follow_point(&self) -> [f32; 2] {
        [self.follow.pos[0] as f32, self.follow.pos[1] as f32]
    }

    /// The tracked ball (table frame, m), if any.
    pub fn tracked_ball(&self) -> Option<[f32; 3]> {
        self.follow.ball.map(v32)
    }

    /// The settled camera of `preset` on `frame` at `aspect`: a static
    /// preset's camera, a following preset's with its follow point at the
    /// rest point and no ball, Custom and Cabinet with default parameters.
    pub fn static_camera(frame: &MachineFrame, preset: CameraPreset, aspect: f32) -> PbrCamera {
        let aspect = sanitize_aspect(aspect);
        let pose = preset_pose(
            frame,
            preset,
            aspect,
            CustomCameraParams::default(),
            CabinetCameraParams::default(),
            &FollowAt::rest(frame),
            None,
        );
        pose_camera(frame, &pose, aspect, None)
    }

    fn desired_follow_eye(&self) -> V3 {
        match self.preset.def() {
            Some(def) if self.preset.is_following() => {
                let eye = desktop_eye(&self.frame, def, self.aspect, &self.follow.at());
                // Leave Follow Close's backbox exclusion intact. For the wider
                // views, ease back along the optical axis while two balls are
                // live. This preserves the primary aim and the fitted keep set.
                // No extra movement allowance is spent on the secondary ball.
                let Some(next) = self.handoff.filter(|_| def.keep != KeepSet::FollowRing) else {
                    return eye;
                };
                let b = preset_basis(&self.frame, def);
                let q = v_sub(self.frame.room(next), eye);
                let extent = v_dot(q, b.u)
                    .abs()
                    .max(v_dot(q, b.r).abs() / f64::from(self.aspect));
                let required = extent / (0.89 * libm::tan(0.5 * def.fov_deg.to_radians()));
                v_sub(eye, v_scale(b.f, (required - v_dot(q, b.f)).max(0.)))
            }
            _ => [0.0; 3],
        }
    }

    /// The destination pose of the current preset.
    fn dest_pose(&self) -> Pose {
        let eye = self.preset.is_following().then_some(self.follow_eye);
        preset_pose_with(
            &self.frame,
            self.preset,
            self.aspect,
            self.custom,
            (self.cabinet, self.cabinet_panel),
            &self.follow.at(),
            eye,
        )
    }

    fn current_pose(&self) -> Pose {
        let dest = self.dest_pose();
        match &self.blend {
            Some(b) => {
                let s = ease(b.elapsed_ms as f64 / f64::from(Self::TRANSITION_MS)) as f32;
                Pose::lerp(&b.from, &dest, s)
            }
            None => dest,
        }
    }

    /// Advances the follow spring and the capped following eye by `dt` ms:
    /// per 1 ms step the spring, then (following presets) one
    /// [`follow_tick`](Self::follow_tick), in which the spring step and the
    /// in-frame correction share the per-tick cap budget. An excess beyond
    /// [`MAX_STEPPED_TICKS`] is advanced in closed form, and the eye
    /// settles on its fit with the guarantee applied (uncapped).
    fn advance(&mut self, dt: u64) {
        let following = self.preset.is_following();
        let (excess, steps) = if dt > MAX_STEPPED_TICKS {
            (dt - MAX_STEPPED_TICKS, MAX_STEPPED_TICKS)
        } else {
            (0, dt)
        };
        if excess > 0 {
            let h = excess as f64 * 0.001;
            self.follow.step(h, libm::exp(-FOLLOW_OMEGA * h));
            if following {
                self.follow_eye = self.desired_follow_eye();
                self.keep_ball_in_frame();
                self.move_debt = 0.0;
            }
        }
        for _ in 0..steps {
            self.follow.step(0.001, self.decay_1ms);
            if following {
                // The capped step and the hard guarantee per tick (not per
                // update), so the result does not depend on how an interval
                // is split.
                self.follow_tick();
            }
        }
    }

    /// One 1 ms tick of the following eye (#456). The capped
    /// spring step and the in-frame guarantee's correction share one
    /// movement budget, measured as the screen displacement
    /// ([`screen_shift`]) from the eye at the start of the tick (`e0`) to
    /// the eye at its end.
    ///
    /// The budget is a leaky bucket in frame heights. Every tick adds
    /// [`CAP_PER_TICK`] and the tick's move is paid from it. A correction the
    /// allowance cannot pay leaves a debt (at most [`MAX_MOVE_DEBT`]) that
    /// the following ticks repay before the spring may move the eye again.
    /// The allowance of a tick is `A = CAP_PER_TICK − debt`:
    ///
    /// 1. `A > 0`: the spring step capped at `A` ([`cap_step`](Self::cap_step))
    ///    and then the guarantee ([`guaranteed_eye`](Self::guaranteed_eye)).
    ///    If the guarantee leaves the eye alone, or the two together still
    ///    move at most `A`, that is the tick (the common case; with no debt it
    ///    is the pre-#456 behaviour exactly).
    /// 2. Otherwise the correction alone from `e0`
    ///    (`ec = guaranteed_eye(e0)`, size `c`) is measured. If `c <= A`, the
    ///    correction is spent first and the spring step gets what is left
    ///    ([`budget_step`](Self::budget_step)): the tick moves at most `A`.
    /// 3. If `c > A` (also every tick with `A <= 0` that needs a
    ///    correction), the hard guarantee wins: the eye takes the smaller
    ///    move `m` of the minimal correction `ec` and (when `A > 0`) the
    ///    step of 1, the spring otherwise waits, and `m − A` becomes debt
    ///    ([`owed_debt`]; a move larger than one frame's cap by itself is the
    ///    extreme case and is not owed).
    ///
    /// So over any run of `n` ticks without such an extreme correction the
    /// eye moves at most `n · CAP_PER_TICK + debt_end − debt_start` (each
    /// tick moves at most `CAP_PER_TICK − debt_k + debt_(k+1)`; the debt cap
    /// only forgives more): a 60 Hz frame (16 or 17 ticks) moves at most
    /// 2.86 % of the frame height unless its corrections exceed the frame's
    /// budget, i.e. the ball itself moved on screen faster than the cap or
    /// the tracked ball changed to a ball outside the kept area, the extreme
    /// case of "Follow windows: the compromise". This holds whatever the
    /// update interval: a ball that moved for 17 ms but is seen at one tick
    /// is corrected at that tick and paid for over the next ticks. Every
    /// branch ends on an eye the guarantee holds for. Does not allocate.
    fn follow_tick(&mut self) {
        let Some(def) = self.preset.def() else {
            return;
        };
        let e0 = self.follow_eye;
        let allowance = CAP_PER_TICK - self.move_debt;
        // The spring step with the guarantee after it, and its move.
        let mut stepped: Option<(V3, f64)> = None;
        if allowance > 0.0 {
            self.cap_step(allowance);
            let e1 = self.guaranteed_eye(self.follow_eye);
            if e1 == self.follow_eye {
                self.move_debt = 0.0;
                return;
            }
            let m1 = self.eye_shift(def, e0, e1);
            if m1 <= allowance {
                self.follow_eye = e1;
                self.move_debt = 0.0;
                return;
            }
            stepped = Some((e1, m1));
            self.follow_eye = e0;
        }
        let ec = self.guaranteed_eye(e0);
        if ec == e0 {
            // No correction and no allowance: the eye waits, the debt is
            // repaid.
            self.move_debt = (-allowance).max(0.0);
            return;
        }
        let c = self.eye_shift(def, e0, ec);
        if c > allowance {
            // The hard guarantee overrides the cap: the smaller of the
            // minimal pan and the guaranteed spring step; the excess is
            // owed to the next ticks.
            let (eye, m) = match stepped {
                Some((e1, m1)) if m1 < c => (e1, m1),
                _ => (ec, c),
            };
            self.follow_eye = eye;
            self.move_debt = owed_debt(m, allowance);
            return;
        }
        self.follow_eye = self.budget_step(def, e0, ec, allowance);
        self.move_debt = 0.0;
    }

    /// The screen displacement (frame heights, [`screen_shift`]) of moving
    /// the following eye of preset `def` from `a` to `b`.
    fn eye_shift(&self, def: &PresetDef, a: V3, b: V3) -> f64 {
        let basis = preset_basis(&self.frame, def);
        let tan_half = libm::tan(0.5 * def.fov_deg.to_radians());
        screen_shift(&self.frame, &basis, tan_half, f64::from(self.aspect), a, b)
    }

    /// The tick's eye when the correction `ec` (the guarantee applied at
    /// the tick's start eye `e0`, within the allowance `cap_t`) is spent
    /// first: the largest part of the spring step from `ec` toward the fit
    /// such that, with the guarantee re-applied after it, the whole move
    /// from `e0` stays within `cap_t` (found by [`cap_fraction`]; Follow
    /// Close spends the remainder first on the pan and then on the dolly,
    /// as [`cap_step`](Self::cap_step) does). The result always satisfies
    /// the guarantee; it is `guaranteed_eye(ec)` when no part of the step
    /// fits.
    fn budget_step(&self, def: &PresetDef, e0: V3, ec: V3, cap_t: f64) -> V3 {
        let desired = self.desired_follow_eye();
        let b = preset_basis(&self.frame, def);
        let tan_half = libm::tan(0.5 * def.fov_deg.to_radians());
        let aspect = f64::from(self.aspect);
        let g = |v: V3| self.guaranteed_eye(v_add(ec, v));
        let shift = |v: V3| screen_shift(&self.frame, &b, tan_half, aspect, e0, g(v));
        let zero = [0.0; 3];
        let s0 = shift(zero);
        if s0.is_nan() || s0 > cap_t {
            return g(zero);
        }
        let step = v_sub(desired, ec);
        let v = if def.keep == KeepSet::FollowRing {
            let n = self.frame.normal();
            let dolly = v_scale(n, v_dot(step, n));
            let pan = v_sub(step, dolly);
            let kp = cap_fraction(&shift, zero, pan, cap_t);
            let base = v_scale(pan, kp);
            let kd = if kp < 1.0 {
                0.0
            } else {
                cap_fraction(&shift, base, dolly, cap_t)
            };
            v_add(base, v_scale(dolly, kd))
        } else {
            v_scale(step, cap_fraction(&shift, zero, step, cap_t))
        };
        g(v)
    }

    /// One 1 ms step of the following eye toward its fit, limited so that
    /// no playfield point moves on screen by more than `cap_t` frame
    /// heights (the tick's allowance, [`CAP_PER_TICK`] when there is no
    /// movement debt).
    ///
    /// When the whole step does not fit under the cap, the eye moves along
    /// the straight line toward its fit; except for Follow Close, which
    /// spends the cap first on the part of the step parallel to the
    /// playfield (the pan that keeps the ball centred) and only then on the
    /// part along the playfield normal (the dolly in that keeps the backbox
    /// out of frame near the top of the table). For a translation along the
    /// table, the part along the normal is zero and both rules agree.
    ///
    /// This is the first candidate of a tick: [`follow_tick`](Self::follow_tick)
    /// accepts it with the guarantee only while the two together stay within
    /// the allowance; otherwise the correction is spent first and the
    /// spring step gets the remaining budget ([`budget_step`](Self::budget_step)).
    fn cap_step(&mut self, cap_t: f64) {
        let Some(def) = self.preset.def() else {
            return;
        };
        let desired = self.desired_follow_eye();
        let e0 = self.follow_eye;
        let step = v_sub(desired, e0);
        if v_dot(step, step) <= 1e-24 {
            self.follow_eye = desired;
            return;
        }
        let b = preset_basis(&self.frame, def);
        let tan_half = libm::tan(0.5 * def.fov_deg.to_radians());
        let aspect = f64::from(self.aspect);
        // Screen displacement of moving the eye by `v` from `e0`.
        let shift = |v: V3| screen_shift(&self.frame, &b, tan_half, aspect, e0, v_add(e0, v));
        if shift(step) <= cap_t {
            self.follow_eye = desired;
            return;
        }
        if def.keep == KeepSet::FollowRing {
            let n = self.frame.normal();
            let dolly = v_scale(n, v_dot(step, n));
            let pan = v_sub(step, dolly);
            let kp = cap_fraction(&shift, [0.0; 3], pan, cap_t);
            let base = v_scale(pan, kp);
            let kd = if kp < 1.0 {
                0.0
            } else {
                cap_fraction(&shift, base, dolly, cap_t)
            };
            self.follow_eye = v_add(e0, v_add(base, v_scale(dolly, kd)));
            return;
        }
        let d = shift(step);
        let mut k = cap_t / d;
        for _ in 0..4 {
            let dk = shift(v_scale(step, k));
            if dk <= cap_t {
                break;
            }
            k *= 0.999 * cap_t / dk;
        }
        self.follow_eye = v_add(e0, v_scale(step, k));
    }

    /// The hard guarantee applied to the current eye with no
    /// cap: [`guaranteed_eye`](Self::guaranteed_eye). Used outside the
    /// per-tick budget only: for a `dt = 0` update (new balls, no tick) and
    /// after the closed-form settle of a long gap. Within a tick the
    /// correction shares the cap budget with the spring step
    /// ([`follow_tick`](Self::follow_tick)).
    fn keep_ball_in_frame(&mut self) {
        self.follow_eye = self.guaranteed_eye(self.follow_eye);
    }

    /// `eye` moved by the hard guarantee: when the tracked
    /// ball is outside NDC ±[`BALL_GUARANTEE_NDC`] of the following camera
    /// at `eye`, the eye panned (along the camera's right and up axes,
    /// which keeps the ball's depth) by exactly the amount that brings it
    /// back to that bound, the smallest such pan; `eye` unchanged when the
    /// ball is inside, there is no ball or the preset does not follow; the
    /// fit (which contains the ball) when the ball is behind or at the eye.
    fn guaranteed_eye(&self, eye: V3) -> V3 {
        let (Some(def), Some(ball)) = (self.preset.def(), self.follow.ball) else {
            return eye;
        };
        if !self.preset.is_following() {
            return eye;
        }
        let mut out = eye;
        let b = preset_basis(&self.frame, def);
        let tan_half = libm::tan(0.5 * def.fov_deg.to_radians());
        let aspect = f64::from(self.aspect);
        let ball = self.frame.room(ball);
        let q = v_sub(ball, eye);
        let depth = v_dot(q, b.f);
        if depth.is_nan() || depth <= MIN_FIT_DEPTH_M {
            // Behind or at the eye: settle on the fit, which contains it.
            return desktop_eye(&self.frame, def, self.aspect, &self.follow.at());
        }
        let lim = BALL_GUARANTEE_NDC;
        for (axis, half) in [(b.r, depth * tan_half * aspect), (b.u, depth * tan_half)] {
            let ndc = v_dot(q, axis) / half;
            if ndc.abs() > lim {
                let excess = (ndc - lim * ndc.signum()) * half;
                out = v_add(out, v_scale(axis, excess));
            }
        }
        out
    }
}

/// The pose of `preset`: desktop presets by the fit solver (a following
/// preset at `eye` when given), Custom and Cabinet from their parameters.
fn preset_pose(
    frame: &MachineFrame,
    preset: CameraPreset,
    aspect: f32,
    custom: CustomCameraParams,
    cabinet: CabinetCameraParams,
    at: &FollowAt,
    eye: Option<V3>,
) -> Pose {
    preset_pose_with(frame, preset, aspect, custom, (cabinet, None), at, eye)
}

/// [`preset_pose`] with the Cabinet preset's playfield panel (#539).
fn preset_pose_with(
    frame: &MachineFrame,
    preset: CameraPreset,
    aspect: f32,
    custom: CustomCameraParams,
    (cabinet, panel): (CabinetCameraParams, Option<CabinetPanel>),
    at: &FollowAt,
    eye: Option<V3>,
) -> Pose {
    match preset {
        CameraPreset::Custom => custom_pose(frame, custom),
        CameraPreset::Cabinet => cabinet_pose_with(frame, cabinet, panel, aspect),
        p => match p.def() {
            Some(def) => desktop_pose(frame, def, aspect, at, eye),
            None => custom_pose(frame, custom),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn det3(m: &Mat4) -> f32 {
        m[0][0] * (m[1][1] * m[2][2] - m[2][1] * m[1][2])
            - m[1][0] * (m[0][1] * m[2][2] - m[2][1] * m[0][2])
            + m[2][0] * (m[0][1] * m[1][2] - m[1][1] * m[0][2])
    }

    /// The rotation is orthonormal with determinant +1, the
    /// front-edge centre lands at `(0, 0, PLAYFIELD_FRONT_HEIGHT_M)`, the
    /// back edge is `L·sin p` higher and `L·cos p` further away, and table
    /// gravity becomes room −z.
    fn check_room_transform(pitch_deg: f32, min: [f32; 2], max: [f32; 2]) {
        let m = room_from_plan(pitch_deg, (min, max));
        let p = f64::from(pitch_deg).to_radians();
        for a in 0..3 {
            for b in 0..3 {
                let d: f32 = (0..3).map(|k| m[a][k] * m[b][k]).sum();
                let want = if a == b { 1.0 } else { 0.0 };
                assert!((d - want).abs() < 1e-6, "column {a}·{b} = {d}");
            }
        }
        assert!((det3(&m) - 1.0).abs() < 1e-6);
        let cx = 0.5 * (min[0] + max[0]);
        let front = transform_point(&m, [cx, min[1], 0.0]);
        for (k, want) in [0.0, 0.0, PLAYFIELD_FRONT_HEIGHT_M].into_iter().enumerate() {
            assert!((front[k] - want).abs() < 1e-5, "front {front:?}");
        }
        let back = transform_point(&m, [cx, max[1], 0.0]);
        let len = f64::from(max[1]) - f64::from(min[1]);
        let rise = f64::from(back[2] - front[2]);
        let run = f64::from(back[1] - front[1]);
        assert!(
            (rise - len * p.sin()).abs() < 1e-5,
            "rise {rise} at {pitch_deg}°"
        );
        assert!(
            (run - len * p.cos()).abs() < 1e-5,
            "run {run} at {pitch_deg}°"
        );
        let (s, c) = (p.sin() as f32, p.cos() as f32);
        let g = transform_dir(&m, [0.0, -s, -c]);
        for (k, want) in [0.0, 0.0, -1.0].into_iter().enumerate() {
            assert!((g[k] - want).abs() < 1e-6, "gravity {g:?}");
        }
    }

    #[test]
    fn room_transform_at_fixed_pitches() {
        for deg in [0.0, 6.5, 7.0, 10.0, -3.0] {
            check_room_transform(deg, [0.0, 0.0], [0.52, 1.07]);
            check_room_transform(deg, [-0.3, 0.2], [0.4, 1.4]);
        }
    }

    #[test]
    fn pitch_is_sanitised() {
        for bad in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            90.0,
            -90.0,
            45.01,
        ] {
            assert!(!pitch_deg_is_valid(bad));
            assert_eq!(sanitize_pitch_deg(bad), 6.5);
            assert_eq!(
                room_from_plan(bad, ([0.0; 2], [1.0; 2])),
                room_from_plan(6.5, ([0.0; 2], [1.0; 2]))
            );
        }
        for ok in [-45.0, -3.0, 0.0, 6.5, 45.0] {
            assert_eq!(sanitize_pitch_deg(ok), ok);
        }
        // Non-finite inputs of the raw transform never produce NaNs.
        let m = room_from_table_transform(f64::NAN, [f64::INFINITY, 0.0, f64::NAN]);
        assert!(m.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn rigid_inverse_undoes_the_transform() {
        let m = room_from_plan(6.5, ([0.0, 0.0], [0.52, 1.07]));
        let i = mul(&rigid_inverse(&m), &m);
        for (c, col) in i.iter().enumerate() {
            for (r, v) in col.iter().enumerate() {
                let want = if c == r { 1.0 } else { 0.0 };
                assert!((v - want).abs() < 1e-6, "{i:?}");
            }
        }
    }

    fn assert_cam_close(a: &PbrCamera, b: &PbrCamera, tol: f32) {
        for c in 0..4 {
            for r in 0..4 {
                assert!(
                    (a.view[c][r] - b.view[c][r]).abs() < tol,
                    "view {:?} vs {:?}",
                    a.view,
                    b.view
                );
                assert!((a.proj[c][r] - b.proj[c][r]).abs() < tol);
            }
        }
        for k in 0..3 {
            assert!(
                (a.eye[k] - b.eye[k]).abs() < tol,
                "eye {:?} vs {:?}",
                a.eye,
                b.eye
            );
        }
        assert_eq!(
            (a.fov_y, a.aspect, a.near, a.far),
            (b.fov_y, b.aspect, b.near, b.far)
        );
    }

    /// The default room camera, mapped back into the table
    /// frame, is the top-down `table_camera`.
    #[test]
    fn default_camera_is_the_table_camera() {
        for (min, max) in [
            ([0.0, 0.0], [0.52, 1.07]),
            ([-0.2, 0.1], [0.6, 1.3]),
            ([0.0, 0.0], [0.5, 0.5]),
        ] {
            for aspect in [0.5, 1.0, 16.0 / 9.0, 3.0] {
                for pitch in [0.0, 6.5, -3.0, 20.0] {
                    let m = room_from_plan(pitch, (min, max));
                    let room = default_room_camera(min, max, aspect, &m);
                    let back = table_frame_camera(&room, &m);
                    assert_cam_close(&back, &table_camera(min, max, aspect), 1e-5);
                }
            }
        }
    }

    #[test]
    fn overlay_camera_is_pbr_view_proj_times_room_from_table() {
        let m = room_from_plan(6.5, ([0.0, 0.0], [0.52, 1.07]));
        let room = PbrCamera::look_at(
            [0.0, -1.2, 1.5],
            [0.0, 0.5, 0.9],
            [0.0, 0.0, 1.0],
            0.8,
            1.5,
            0.05,
            20.0,
        );
        let o = overlay_camera(&room, &m);
        assert_eq!(o.view_proj, mul(&room.view_proj(), &m));
        // The table-frame camera projects table points to the same clip
        // coordinates.
        let t = table_frame_camera(&room, &m);
        let a = t.view_proj();
        for (x, y) in a.iter().flatten().zip(o.view_proj.iter().flatten()) {
            assert!((x - y).abs() < 1e-5, "{a:?} vs {:?}", o.view_proj);
        }
    }

    #[test]
    fn camera_sees_the_whole_table() {
        let cam = table_camera([0.0, 0.0], [0.52, 1.07], 0.5);
        let vp = cam.view_proj();
        for p in [[0.0, 0.0, 0.0], [0.52, 1.07, 0.0], [0.0, 1.07, 0.0]] {
            let clip: [f32; 4] = core::array::from_fn(|r| {
                vp[0][r] * p[0] + vp[1][r] * p[1] + vp[2][r] * p[2] + vp[3][r]
            });
            assert!(clip[3] > 0.0, "{p:?} behind the camera");
            let c = [clip[0] / clip[3], clip[1] / clip[3]];
            assert!(c[0].abs() <= 1.0 && c[1].abs() <= 1.0, "{p:?} -> {c:?}");
        }
    }

    proptest! {
        /// Property: over pitch in -45..=45 degrees and random
        /// plan rectangles the transform stays rigid, the front edge is at
        /// the stated height and the back edge rises by L·sin(pitch).
        #[test]
        fn room_transform_property(
            pitch in -45.0f32..=45.0,
            x0 in -1.0f32..1.0,
            y0 in -1.0f32..1.0,
            w in 0.05f32..1.0,
            l in 0.05f32..2.0,
        ) {
            check_room_transform(pitch, [x0, y0], [x0 + w, y0 + l]);
        }
    }
}

#[cfg(test)]
mod rig_tests {
    //! Unit and property tests of the KP-020 camera layer internals: the fit solver, the follow
    //! spring, the ease curve.
    use super::*;
    use proptest::prelude::*;

    fn frame(plan: ([f32; 2], [f32; 2]), pitch: f32) -> MachineFrame {
        MachineFrame::from_table(plan, pitch, &CabinetGeometry::default_preset().unwrap())
    }

    fn ndc(b: &Basis, tan_half: f64, aspect: f64, eye: V3, p: V3) -> [f64; 2] {
        ndc_of(b, tan_half, aspect, eye, p).expect("in front of the eye")
    }

    const ALIGNS: [Align; 3] = [Align::Centre, Align::Top, Align::Follow];

    proptest! {
        /// Property of the fit solver: for random point clouds,
        /// view directions, fields of view and aspects 0.3 .. 4, every
        /// point projects in front of the eye inside NDC ±(1 − margin),
        /// whatever the alignment.
        #[test]
        fn fit_solver_holds_every_point(
            pts in prop::collection::vec(prop::array::uniform3(-3.0f64..3.0), 1..24),
            yaw in -60.0f64..60.0,
            pitch in -10.0f64..85.0,
            fov in 15.0f64..100.0,
            aspect in 0.3f64..4.0,
            align in 0usize..3,
            centre_pick in 0usize..24,
        ) {
            let b = Basis::of(
                &frame(DEFAULT_PLAN, 6.5),
                ViewDir::Room { yaw_deg: yaw, pitch_deg: pitch },
            );
            let tan_half = libm::tan(0.5 * fov.to_radians());
            let centre = pts[centre_pick % pts.len()];
            let lens = Lens { tan_half, aspect, margin: 0.03 };
            let eye = fit_eye(&pts, &b, lens, ALIGNS[align], centre, &[]);
            for p in &pts {
                let depth = v_dot(v_sub(*p, eye), b.f);
                prop_assert!(depth >= MIN_FIT_DEPTH_M - 1e-9, "depth {depth}");
                let n = ndc(&b, tan_half, aspect, eye, *p);
                prop_assert!(n[0].abs() <= 0.97 + 1e-9 && n[1].abs() <= 0.97 + 1e-9, "{n:?}");
            }
            if ALIGNS[align] == Align::Follow {
                let n = ndc(&b, tan_half, aspect, eye, centre);
                prop_assert!(n[0].abs() < 1e-9 && n[1].abs() < 1e-9, "centre at {n:?}");
            }
        }

        /// Property on machines: random plan sizes, pitch
        /// −45 .. 45 and aspects 0.3 .. 4: every static desktop preset
        /// keeps its keep-set inside NDC ±0.98 with w > 0.
        #[test]
        fn static_presets_on_random_machines(
            w in 0.3f32..0.9,
            l in 0.6f32..1.8,
            x0 in -0.5f32..0.5,
            y0 in -0.5f32..0.5,
            pitch in -45.0f32..45.0,
            aspect in 0.3f32..4.0,
        ) {
            let f = frame(([x0, y0], [x0 + w, y0 + l]), pitch);
            for p in CameraPreset::DESKTOP {
                let def = p.def().unwrap();
                let at = FollowAt::rest(&f);
                let cam = CameraRig::static_camera(&f, p, aspect);
                let vp = cam.view_proj();
                for q in keep_points(&f, def.keep, &at, None).as_slice() {
                    let c = [0, 1, 2, 3].map(|r| {
                        f64::from(vp[0][r]) * q[0]
                            + f64::from(vp[1][r]) * q[1]
                            + f64::from(vp[2][r]) * q[2]
                            + f64::from(vp[3][r])
                    });
                    prop_assert!(c[3] > 0.0);
                    let (nx, ny) = (c[0] / c[3], c[1] / c[3]);
                    prop_assert!(nx.abs() <= 0.98 && ny.abs() <= 0.98, "{} {nx} {ny}", p.name());
                }
            }
        }

        /// Property of the follow spring: from any state, one
        /// closed-form step of `n` ms equals `n` steps of 1 ms (and any
        /// split of the interval) to 1e-9 m.
        #[test]
        fn spring_split_invariant(
            pos in prop::array::uniform3(-1.0f64..1.0),
            vel in prop::array::uniform3(-3.0f64..3.0),
            target in prop::array::uniform3(-1.0f64..1.0),
            splits in prop::collection::vec(1u32..40, 1..20),
        ) {
            let start = Follow { pos, vel, target, ball: None };
            let total: u32 = splits.iter().sum();
            let mut a = start;
            for s in &splits {
                let h = f64::from(*s) * 0.001;
                a.step(h, libm::exp(-FOLLOW_OMEGA * h));
            }
            let mut b = start;
            let h = f64::from(total) * 0.001;
            b.step(h, libm::exp(-FOLLOW_OMEGA * h));
            for k in 0..3 {
                prop_assert!((a.pos[k] - b.pos[k]).abs() < 1e-9);
                prop_assert!((a.vel[k] - b.vel[k]).abs() < 1e-8);
            }
        }

        /// Property: critically damped from rest, the follow
        /// point never passes its target and approaches it monotonically.
        #[test]
        fn spring_no_overshoot(
            pos in prop::array::uniform3(-1.0f64..1.0),
            target in prop::array::uniform3(-1.0f64..1.0),
        ) {
            let mut f = Follow { pos, vel: [0.0; 3], target, ball: None };
            let decay = libm::exp(-FOLLOW_OMEGA * 0.001);
            let mut prev = pos.map(|_| f64::INFINITY);
            for _ in 0..2000 {
                f.step(0.001, decay);
                for k in 0..3 {
                    let e = (f.pos[k] - target[k]) * (pos[k] - target[k]).signum();
                    prop_assert!(e >= -1e-12, "overshoot {e}");
                    prop_assert!(e <= prev[k] + 1e-12);
                    prev[k] = e;
                }
            }
        }

        /// Property of the ease: monotone on 0..=1, 0 and 1 at
        /// the ends.
        #[test]
        fn ease_monotone(a in 0.0f64..=1.0, b in 0.0f64..=1.0) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(ease(lo) <= ease(hi));
            prop_assert!((0.0..=1.0).contains(&ease(a)));
        }

        /// R11: any plan bounds and pitch give a finite machine frame and
        /// finite cameras.
        #[test]
        fn untrusted_plan_never_nan(
            a in prop::array::uniform2(prop::num::f32::ANY),
            b in prop::array::uniform2(prop::num::f32::ANY),
            pitch in prop::num::f32::ANY,
            aspect in prop::num::f32::ANY,
        ) {
            let f = frame((a, b), pitch);
            let plan = sanitize_plan((a, b));
            for k in 0..2 {
                prop_assert!(plan.1[k] - plan.0[k] >= MIN_PLAN_EXTENT_M * 0.99);
            }
            for p in CameraPreset::DESKTOP {
                let cam = CameraRig::static_camera(&f, p, aspect);
                prop_assert!(cam.view.iter().flatten().all(|v| v.is_finite()));
                prop_assert!(cam.proj.iter().flatten().all(|v| v.is_finite()));
            }
        }
    }

    /// The ease has zero speed at both ends and is exact at
    /// 0 and 1; non-finite input is treated as the end.
    #[test]
    fn ease_ends() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        assert_eq!(ease(-1.0), 0.0);
        assert_eq!(ease(2.0), 1.0);
        assert_eq!(ease(f64::NAN), 1.0);
        let h = 1e-4;
        assert!(ease(h) / h < 1e-6);
        assert!((1.0 - ease(1.0 - h)) / h < 1e-6);
    }

    /// A pose blend is exactly the start at 0 and exactly the
    /// end at 1.
    #[test]
    fn pose_lerp_exact_ends() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let a = preset_pose(
            &f,
            CameraPreset::Standard,
            1.5,
            CustomCameraParams::default(),
            CabinetCameraParams::default(),
            &FollowAt::rest(&f),
            None,
        );
        let b = cabinet_pose(&f, CabinetCameraParams::default(), 1.5);
        assert_eq!(Pose::lerp(&a, &b, 0.0), a);
        assert_eq!(Pose::lerp(&a, &b, 1.0), b);
    }

    /// Plans are sanitised per axis.
    #[test]
    fn sanitize_plan_cases() {
        assert_eq!(sanitize_plan(DEFAULT_PLAN), DEFAULT_PLAN);
        assert_eq!(
            sanitize_plan(([0.5, 1.0], [0.0, 0.0])),
            ([0.0, 0.0], [0.5, 1.0])
        );
        assert_eq!(
            sanitize_plan(([f32::NAN, 0.0], [1.0, 2.0])),
            ([0.0, 0.0], [0.52, 2.0])
        );
        let p = sanitize_plan(([0.3, 0.3], [0.3, 0.3]));
        assert!((p.1[0] - p.0[0] - MIN_PLAN_EXTENT_M).abs() < 1e-6);
    }

    /// The screen-shift measure is zero for no motion and grows with the
    /// eye's motion.
    #[test]
    fn screen_shift_measures_motion() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let def = CameraPreset::FollowClose.def().unwrap();
        let b = preset_basis(&f, def);
        let t = libm::tan(0.5 * def.fov_deg.to_radians());
        let e = desktop_eye(&f, def, 16.0 / 9.0, &FollowAt::rest(&f));
        assert!(screen_shift(&f, &b, t, 16.0 / 9.0, e, e) < 1e-12);
        let d1 = screen_shift(&f, &b, t, 16.0 / 9.0, e, v_add(e, [0.01, 0.0, 0.0]));
        let d2 = screen_shift(&f, &b, t, 16.0 / 9.0, e, v_add(e, [0.02, 0.0, 0.0]));
        assert!(d1 > 0.0 && d2 > 1.9 * d1, "{d1} {d2}");
    }

    proptest! {
        /// #8 (#100 fix 1): the follow window is
        /// a continuous, non-decreasing function of the aspect, between the
        /// 300 mm keep ring and its radius across the table, its radius
        /// along it, a circle from aspect 1 up, and never NaN.
        #[test]
        fn follow_window_radii_bounded_monotone(
            a in 0.001f64..10.0,
            b in 0.001f64..10.0,
        ) {
            let r = FOLLOW_WINDOW_CLOSE_M;
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let wl = follow_window_radii(KeepSet::FollowRing, r, lo);
            let wh = follow_window_radii(KeepSet::FollowRing, r, hi);
            prop_assert!(wl[0] <= wh[0]);
            for w in [wl, wh] {
                prop_assert!(w[0] >= f64::from(FOLLOW_CLOSE_RADIUS_M) && w[0] <= r);
                prop_assert_eq!(w[1], r);
            }
            if lo >= 1.0 {
                prop_assert_eq!(wl[0], r);
            }
            // Continuous: a small change of aspect gives a small change.
            let w2 = follow_window_radii(KeepSet::FollowRing, r, lo * 1.001);
            prop_assert!((w2[0] - wl[0]).abs() <= 1e-3 * r);
            prop_assert_eq!(follow_window_radii(KeepSet::FollowHalf, 0.6, lo), [0.6, 0.6]);
        }

        /// #100 fix 1: Follow Close's aim (the follow point led
        /// by `v/ω`) approaches a held target without passing it: from
        /// rest its error is exactly `Δ e^{−ωt}`.
        #[test]
        fn follow_aim_no_overshoot(
            pos in prop::array::uniform2(-1.0f64..1.0),
            target in prop::array::uniform2(-1.0f64..1.0),
        ) {
            let mut f = Follow {
                pos: [pos[0], pos[1], 0.0],
                vel: [0.0; 3],
                target: [target[0], target[1], 0.0],
                ball: None,
            };
            let decay = libm::exp(-FOLLOW_OMEGA * 0.001);
            let mut prev = [f64::INFINITY; 2];
            for _ in 0..1500 {
                f.step(0.001, decay);
                let aim = follow_aim(KeepSet::FollowRing, &f.at());
                for k in 0..2 {
                    let e = (aim[k] - target[k]) * (pos[k] - target[k]).signum();
                    prop_assert!(e >= -1e-12, "aim passed its target: {}", e);
                    prop_assert!(e <= prev[k] + 1e-12, "aim error grew");
                    prev[k] = e;
                }
            }
            // At rest the aim is the follow point.
            let at = FollowAt::rest(&frame(DEFAULT_PLAN, 6.5));
            prop_assert_eq!(follow_aim(KeepSet::FollowRing, &at), [at.s[0], at.s[1], at.z]);
        }

        /// #8 / (#100 fix 1): the
        /// settled Follow Close eye for a ball anywhere on a standard plan,
        /// at aspects 9:16 .. 2.4: the ball and its 300 mm ring inside NDC
        /// ±0.97 in front of the eye, the follow point centred across and
        /// at NDC y −0.25 ..= 0.45 (below the centre only by the
        /// lockdown-bar raise of #114 fix 1), every backbox
        /// corner in front of the eye at or above NDC y 0.92, and the
        /// cabinet and backbox clear of the eye.
        #[test]
        fn follow_close_exclusion_invariants(
            fx in 0.0f64..=1.0,
            fy in 0.0f64..=1.0,
            aspect in 0.5625f32..2.4,
        ) {
            let f = frame(DEFAULT_PLAN, 6.5);
            let (lo, hi, _) = f.plan64();
            let r = 0.0135;
            let ball = [
                lo[0] + r + fx * (hi[0] - lo[0] - 2.0 * r),
                lo[1] + r + fy * (hi[1] - lo[1] - 2.0 * r),
                r,
            ];
            let at = FollowAt { s: [ball[0], ball[1]], z: ball[2], ball: Some(ball), v: [0.0; 2] };
            let def = CameraPreset::FollowClose.def().unwrap();
            let eye = desktop_eye(&f, def, aspect, &at);
            let b = preset_basis(&f, def);
            let t = libm::tan(0.5 * def.fov_deg.to_radians());
            let a = f64::from(aspect);
            for p in keep_points(&f, KeepSet::FollowRing, &at, None).as_slice() {
                let n = ndc_of(&b, t, a, eye, *p);
                prop_assert!(n.is_some_and(|n| n[0].abs() <= 0.97 + 1e-9 && n[1].abs() <= 0.97 + 1e-9), "{:?}", n);
            }
            let c = ndc(&b, t, a, eye, f.room(ball));
            prop_assert!(c[0].abs() < 1e-9, "follow point across {}", c[0]);
            // Below the centre only by the lockdown-bar raise (#114 fix 1),
            // at most RIM_FOLLOW_MAX_LOWER_NDC: inside the central 50 %.
            prop_assert!(
                c[1] >= -RIM_FOLLOW_MAX_LOWER_NDC - 1e-9 && c[1] <= FOLLOW_CLOSE_MAX_LOWER_NDC + 1e-9,
                "follow point at {}",
                c[1]
            );
            for q in box_corners(&f.backbox_box) {
                let n = ndc_of(&b, t, a, eye, q);
                prop_assert!(n.is_none_or(|n| n[1] >= BACKBOX_EXCLUSION_NDC - 1e-9), "backbox corner at {:?}", n);
            }
            for solid in [box_corners(&f.cabinet_box), box_corners(&f.backbox_box)] {
                let d: Vec<f64> = solid.iter().map(|p| v_dot(v_sub(*p, eye), b.f)).collect();
                prop_assert!(d.iter().all(|v| *v >= NEAR_CLEARANCE_M - 1e-9) || d.iter().all(|v| *v <= 1e-9), "{:?}", d);
            }
        }

        /// #100 fix 1: `cap_fraction` returns the largest
        /// fraction (to its resolution) whose shift stays under the cap.
        #[test]
        fn cap_fraction_is_the_largest_under_the_cap(
            w in prop::array::uniform3(0.1f64..3.0),
            base in prop::array::uniform3(-0.01f64..0.01),
            dir in prop::array::uniform3(-1.0f64..1.0),
            cap in 0.001f64..0.1,
        ) {
            let shift = |v: V3| libm::sqrt((0..3).map(|k| (w[k] * v[k]).powi(2)).sum::<f64>());
            prop_assume!(shift(base) <= cap);
            let k = cap_fraction(&shift, base, dir, cap);
            prop_assert!((0.0..=1.0).contains(&k));
            prop_assert!(shift(v_add(base, v_scale(dir, k))) <= cap);
            if k < 1.0 {
                let res = 1.0 / f64::from(1u32 << CAP_BISECTIONS);
                prop_assert!(shift(v_add(base, v_scale(dir, k + 2.0 * res))) > cap);
            }
        }
    }

    /// #100 fix 1: Follow Close's capped eye moves at most
    /// `CAP_PER_TICK` frame heights per tick while it chases a ball that
    /// jumps to the top of the table (where the dolly in for the backbox
    /// is deferred behind the pan), and it ends on its fit.
    #[test]
    fn follow_close_cap_step_within_cap() {
        let f = frame(DEFAULT_PLAN, 6.5);
        for aspect in [16.0f32 / 9.0, 9.0 / 16.0] {
            let mut rig = CameraRig::new(f, CameraPreset::FollowClose, aspect);
            let def = CameraPreset::FollowClose.def().unwrap();
            let b = preset_basis(&f, def);
            let t = libm::tan(0.5 * def.fov_deg.to_radians());
            rig.follow.target = [0.1, 1.05, 0.0135];
            rig.follow.ball = Some(rig.follow.target);
            let mut bound = 0usize;
            for _ in 0..3000 {
                rig.follow.step(0.001, rig.decay_1ms);
                let e0 = rig.follow_eye;
                rig.cap_step(CAP_PER_TICK);
                let d = screen_shift(&f, &b, t, f64::from(aspect), e0, rig.follow_eye);
                assert!(
                    d <= CAP_PER_TICK * (1.0 + 1e-9),
                    "{aspect}: moved {d} in a tick"
                );
                bound += usize::from(d > 0.9 * CAP_PER_TICK);
            }
            assert!(bound > 10, "{aspect}: the cap never bound ({bound} ticks)");
            assert_eq!(rig.follow_eye, rig.desired_follow_eye());
        }
    }

    /// The rig's accessors report what it was given.
    #[test]
    fn rig_accessors() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let mut rig = CameraRig::new(f, CameraPreset::Cabinet, 0.0);
        assert_eq!(rig.frame(), &f);
        assert_eq!(rig.aspect(), 1.0);
        assert_eq!(rig.preset(), CameraPreset::Cabinet);
        let p = CabinetCameraParams {
            eye_table_m: [0.2, 0.1, 0.5],
            rotation: ScreenRotation::Deg270,
        };
        rig.set_cabinet(p);
        assert_eq!(rig.cabinet(), p);
        assert_eq!(rig.tracked_ball(), None);
        let rest = f.rest_point();
        assert_eq!(rig.follow_point(), [rest[0] as f32, rest[1] as f32]);
    }

    /// Regression (frame-rate independence of the in-frame
    /// guarantee): after the tracked ball teleports 0.7 m, advancing 1 ms
    /// at a time and 2 ms at a time give bit-equal cameras on every
    /// following preset and at 16:9 and 9:16, because the guarantee is
    /// applied per tick rather than once per update.
    #[test]
    fn teleport_one_vs_two_ms_updates_bit_equal() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let high = BallState {
            position_m: [0.26, 0.78, 0.0135],
            ..BallState::default()
        };
        let low = BallState {
            position_m: [0.26, 0.08, 0.0135],
            ..BallState::default()
        };
        for preset in [
            CameraPreset::FlipperZone,
            CameraPreset::FollowClose,
            CameraPreset::FollowWide,
        ] {
            for aspect in [16.0 / 9.0, 9.0 / 16.0] {
                let mut a = CameraRig::new(f, preset, aspect);
                a.update(0, &[high]);
                a.update(3_000, &[high]);
                let mut b = a.clone();
                for t in 3_001..=3_200u64 {
                    a.update(t, &[low]);
                    if t % 2 == 0 {
                        b.update(t, &[low]);
                    }
                    if t % 2 == 0 {
                        assert_eq!(
                            a.follow_eye,
                            b.follow_eye,
                            "{} {aspect} t={t}",
                            preset.name()
                        );
                        assert_eq!(a.follow, b.follow);
                    }
                }
            }
        }
    }

    proptest! {
        /// Property: for random ball jumps and random splits of
        /// the same interval into updates, the following camera's eye is
        /// identical (the spring, cap and in-frame guarantee all run per
        /// 1 ms tick).
        #[test]
        fn rig_split_invariant(
            from in prop::array::uniform2(0.0f32..1.0),
            to in prop::array::uniform2(0.0f32..1.0),
            splits in prop::collection::vec(1u64..30, 1..12),
            preset in 0usize..3,
            portrait in any::<bool>(),
        ) {
            let f = frame(DEFAULT_PLAN, 6.5);
            let ball = |p: [f32; 2]| BallState {
                position_m: [p[0] * 0.52, p[1] * 1.07, 0.0135],
                ..BallState::default()
            };
            let p = [CameraPreset::FlipperZone, CameraPreset::FollowClose, CameraPreset::FollowWide][preset];
            let aspect = if portrait { 9.0 / 16.0 } else { 16.0 / 9.0 };
            let mut a = CameraRig::new(f, p, aspect);
            a.update(0, &[ball(from)]);
            a.update(2_000, &[ball(from)]);
            let mut b = a.clone();
            let mut t = 2_000u64;
            for s in &splits {
                t += s;
                b.update(t, &[ball(to)]);
            }
            for k in 2_001..=t {
                a.update(k, &[ball(to)]);
            }
            prop_assert_eq!(a.follow_eye, b.follow_eye);
        }
    }

    /// The outcome of one checked [`CameraRig::follow_tick`].
    #[derive(Clone, Copy, Debug)]
    struct TickOutcome {
        /// The guarantee overrode the allowance (minimal correction).
        extreme: bool,
        /// The old order (spring step then correction) would have exceeded
        /// the allowance, but the budget split kept the tick within it.
        split: bool,
        /// The tick's move (frame heights).
        moved: f64,
    }

    /// Checks one [`CameraRig::follow_tick`] of `rig` (spring already
    /// stepped) against the budget rule (#456):
    /// - the tracked ball ends inside NDC ±[`BALL_GUARANTEE_NDC`];
    /// - with allowance `A = CAP_PER_TICK − debt`, either the tick moves at
    ///   most `A` and the debt becomes `max(0, −A)`, or the tick is the
    ///   minimal correction `ec` (size `c > A`) or the guaranteed spring
    ///   step, whichever moves less (`m <= c`), and the debt becomes
    ///   `min(m − A, MAX_MOVE_DEBT)`, or zero when `m > MAX_MOVE_DEBT`
    ///   (`owed_debt`);
    /// - the potential bound: the move is at most
    ///   `CAP_PER_TICK − debt_before + debt_after` unless the debt was capped
    ///   or forgiven.
    fn check_follow_tick(rig: &mut CameraRig, what: &str) -> TickOutcome {
        let def = rig.preset.def().unwrap();
        let b = preset_basis(&rig.frame, def);
        let t = libm::tan(0.5 * def.fov_deg.to_radians());
        let aspect = f64::from(rig.aspect);
        let e0 = rig.follow_eye;
        let debt0 = rig.move_debt;
        let allowance = CAP_PER_TICK - debt0;
        let ec = rig.guaranteed_eye(e0);
        let c = rig.eye_shift(def, e0, ec);
        let plain = {
            let mut p = rig.clone();
            if allowance > 0.0 {
                p.cap_step(allowance);
            }
            p.guaranteed_eye(p.follow_eye)
        };
        rig.follow_tick();
        let e1 = rig.follow_eye;
        let ball = rig.frame.room(rig.follow.ball.unwrap());
        let n = ndc(&b, t, aspect, e1, ball);
        assert!(
            n[0].abs() <= BALL_GUARANTEE_NDC + 1e-9 && n[1].abs() <= BALL_GUARANTEE_NDC + 1e-9,
            "{what}: ball at NDC {n:?} after the tick"
        );
        let d = screen_shift(&rig.frame, &b, t, aspect, e0, e1);
        let tol = 1e-9 * CAP_PER_TICK;
        let debt1 = rig.move_debt;
        assert!(
            (0.0..=MAX_MOVE_DEBT).contains(&debt1),
            "{what}: debt {debt1}"
        );
        let extreme = d.is_nan() || d > allowance + tol;
        if extreme {
            assert!(
                e1 == ec || (allowance > 0.0 && e1 == plain),
                "{what}: an over-allowance tick is the minimal correction or the guaranteed step"
            );
            assert!(c > allowance && d <= c, "{what}: moved {d}, correction {c}");
            let want = if d <= MAX_MOVE_DEBT {
                (d - allowance).clamp(0.0, MAX_MOVE_DEBT)
            } else {
                0.0
            };
            assert!(
                (debt1 - want).abs() <= 1e-15,
                "{what}: debt {debt1}, want {want}"
            );
        } else {
            let want = (-allowance).max(0.0);
            assert!(
                (debt1 - want).abs() <= 1e-15,
                "{what}: debt {debt1}, want {want}"
            );
        }
        if debt1 < MAX_MOVE_DEBT && d <= MAX_MOVE_DEBT {
            assert!(
                d <= CAP_PER_TICK - debt0 + debt1 + tol + 1e-15,
                "{what}: moved {d} with debt {debt0} -> {debt1}"
            );
        }
        let split = !extreme && allowance > 0.0 && rig.eye_shift(def, e0, plain) > allowance;
        TickOutcome {
            extreme,
            split,
            moved: d,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

        /// #456 property of the per-tick budget
        /// (`follow_tick`, `budget_step`, `guaranteed_eye`, the movement
        /// debt): a ball settled at a random point, then a random
        /// re-target (a jump anywhere in the plan, like a drain to a far
        /// ball) followed by a random drift seen every `every` ticks (as a
        /// 1 ms to 33 ms update interval would see it), on every following
        /// preset and at 16:9 and 9:16. Every tick satisfies
        /// `check_follow_tick` (ball inside NDC ±0.975, the allowance or the
        /// minimal correction, the potential bound).
        #[test]
        fn tick_budget_property(
            from in prop::array::uniform2(0.05f64..0.95),
            to in prop::array::uniform2(0.05f64..0.95),
            vel in prop::array::uniform2(-1.0f64..1.0),
            every in 1u32..34,
            preset in 0usize..3,
            portrait in any::<bool>(),
        ) {
            let f = frame(DEFAULT_PLAN, 6.5);
            let p = [CameraPreset::FlipperZone, CameraPreset::FollowClose, CameraPreset::FollowWide][preset];
            let aspect = if portrait { 9.0 / 16.0 } else { 16.0 / 9.0 };
            let at = |q: [f64; 2]| [q[0] * 0.52, q[1] * 1.07, 0.0135];
            let mut rig = CameraRig::new(f, p, aspect);
            let a = BallState { position_m: v32(at(from)), ..BallState::default() };
            rig.update(0, &[a]);
            rig.update(3_000, &[a]);
            let mut ball = at(to);
            let mut seen = ball;
            for k in 0..400u32 {
                if k % every == 0 {
                    seen = ball;
                }
                rig.follow.target = seen;
                rig.follow.ball = Some(seen);
                rig.follow.step(0.001, rig.decay_1ms);
                check_follow_tick(&mut rig, &format!("{} {aspect} tick {k}", p.name()));
                ball[0] = (ball[0] + vel[0] * 0.001).clamp(0.02, 0.50);
                ball[1] = (ball[1] + vel[1] * 0.001).clamp(0.02, 1.05);
            }
        }
    }

    /// #456: a drain re-target from a ball at the flippers to
    /// a ball near the top, which then drifts (up or down at 1 m/s, or diagonally)
    /// and is seen every 17 ms (so each frame's travel arrives at one
    /// tick), every 5 ms or every tick. On every following preset at 16:9
    /// and 9:16: every tick satisfies `check_follow_tick`; after the first
    /// two frames every
    /// 17-tick frame moves in total at most
    /// `17 · CAP_PER_TICK + debt_end − debt_start` (2.86 % of the frame
    /// height plus the change of debt); and the budget split and the
    /// over-allowance branch are both exercised.
    #[test]
    fn drain_retarget_ticks() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let (mut extremes, mut split) = (0usize, 0usize);
        for p in [
            CameraPreset::FlipperZone,
            CameraPreset::FollowClose,
            CameraPreset::FollowWide,
        ] {
            for aspect in [16.0f32 / 9.0, 9.0 / 16.0] {
                let low = BallState {
                    position_m: [0.22, 0.10, 0.0135],
                    ..BallState::default()
                };
                let mut rig = CameraRig::new(f, p, aspect);
                rig.update(0, &[low]);
                rig.update(3_000, &[low]);
                for (every, start_y, drift) in [
                    (17u32, 0.80, [0.0, 1.0]),
                    (1, 0.80, [0.0, 1.0]),
                    (1, 0.80, [0.6, 0.3]),
                    (5, 0.80, [-0.6, 0.6]),
                    // The widened Flipper Zone can absorb the 0.80 m handoff.
                    // Sample the budget split on approach and a larger correction
                    // on the return from the far orbit.
                    (17, 0.928, [0.0, 1.0]),
                    (17, 1.00, [0.0, -1.0]),
                ] {
                    let mut rig = rig.clone();
                    let mut ball: V3 = [0.05, start_y, 0.0135];
                    let mut seen = ball;
                    let (mut frame_moved, mut debt_start) = (0.0f64, rig.move_debt);
                    for k in 0..1700u32 {
                        if k % every == 0 {
                            seen = ball;
                        }
                        if k % 17 == 0 {
                            if k >= 34 {
                                let bound = 17.0 * CAP_PER_TICK + rig.move_debt - debt_start;
                                assert!(
                                    frame_moved <= bound * (1.0 + 1e-9),
                                    "{} {aspect} frame ending at tick {k}: moved {frame_moved} > {bound}",
                                    p.name()
                                );
                            }
                            frame_moved = 0.0;
                            debt_start = rig.move_debt;
                        }
                        rig.follow.target = seen;
                        rig.follow.ball = Some(seen);
                        rig.follow.step(0.001, rig.decay_1ms);
                        let what = format!("{} {aspect} tick {k}", p.name());
                        let o = check_follow_tick(&mut rig, &what);
                        frame_moved += o.moved;
                        extremes += usize::from(o.extreme);
                        split += usize::from(o.split);
                        ball[0] = (ball[0] + drift[0] * 0.001).clamp(0.02, 0.50);
                        ball[1] = (ball[1] + drift[1] * 0.001).clamp(0.02, 1.05);
                    }
                }
            }
        }
        assert!(extremes > 0, "no tick exercised the over-allowance branch");
        assert!(split > 0, "no tick exercised the budget split");
    }

    /// A drain at the foot of the table can hand off to another ball on
    /// a raised deck. The handoff should need no emergency correction.
    #[test]
    fn wide_multiball_handoff_stays_in_budget() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let low = BallState {
            position_m: [0.30, 0.05, 0.0135],
            ..BallState::default()
        };
        let high = BallState {
            position_m: [0.42, 0.84, 0.079],
            layer: 1,
            ..BallState::default()
        };
        for preset in [CameraPreset::FlipperZone, CameraPreset::FollowWide] {
            let mut rig = CameraRig::new(f, preset, 16. / 9.);
            rig.update(0, &[low, high]);
            rig.update(1500, &[high, low]);
            assert_eq!(rig.tracked_ball(), Some(low.position_m));
            let before = rig.follow_eye;
            rig.update(1517, &[high]);
            assert_eq!(rig.tracked_ball(), Some(high.position_m));
            assert!(rig.eye_shift(preset.def().unwrap(), before, rig.follow_eye) <= 0.03);
            assert_eq!(rig.move_debt, 0.);
        }
    }

    /// #456: the movement debt is bounded, repaid and cleared.
    /// An extreme re-target (a move larger than one frame's cap) is not
    /// owed; a debt of one frame's cap is repaid within
    /// `MAX_MOVE_DEBT / CAP_PER_TICK` ticks (one 60 Hz frame) with the ball
    /// held still; a preset or aspect change clears it.
    #[test]
    fn move_debt_bounded_and_repaid() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let low = BallState {
            position_m: [0.22, 0.10, 0.0135],
            ..BallState::default()
        };
        let high = BallState {
            position_m: [0.05, 1.0, 0.0135],
            ..BallState::default()
        };
        let mut rig = CameraRig::new(f, CameraPreset::FlipperZone, 16.0 / 9.0);
        rig.update(0, &[low]);
        rig.update(3_000, &[low]);
        let e0 = rig.follow_eye;
        rig.update(3_001, &[high]);
        let def = CameraPreset::FlipperZone.def().unwrap();
        assert!(rig.eye_shift(def, e0, rig.follow_eye) > MAX_MOVE_DEBT);
        assert_eq!(rig.move_debt, 0.0, "an extreme re-target is not owed");
        rig.update(4_000, &[high]);
        rig.move_debt = MAX_MOVE_DEBT;
        let e0 = rig.follow_eye;
        let ticks = (MAX_MOVE_DEBT / CAP_PER_TICK).ceil() as u64;
        rig.update(4_000 + ticks - 1, &[high]);
        assert!(rig.move_debt > 0.0);
        assert_eq!(rig.follow_eye, e0, "the eye waits while in debt");
        rig.update(4_000 + ticks, &[high]);
        assert_eq!(rig.move_debt, 0.0);
        rig.move_debt = 0.5 * MAX_MOVE_DEBT;
        rig.set_aspect(9.0 / 16.0);
        assert_eq!(rig.move_debt, 0.0);
        rig.move_debt = 0.5 * MAX_MOVE_DEBT;
        rig.set_preset(CameraPreset::FollowWide);
        assert_eq!(rig.move_debt, 0.0);
    }

    proptest! {
        /// (#456) sweep of `owed_debt`: in `0..=MAX_MOVE_DEBT`;
        /// the excess over the allowance when the move fits one frame's cap,
        /// zero for a larger or non-finite move and for a move within the
        /// allowance; monotone in the move up to the frame cap.
        #[test]
        fn owed_debt_sweep(
            c in 0.0f64..0.1,
            c2 in 0.0f64..0.1,
            debt in 0.0f64..=MAX_MOVE_DEBT,
        ) {
            let a = CAP_PER_TICK - debt;
            let d = owed_debt(c, a);
            prop_assert!((0.0..=MAX_MOVE_DEBT).contains(&d));
            if c > MAX_MOVE_DEBT {
                prop_assert_eq!(d, 0.0);
            } else {
                prop_assert_eq!(d, (c - a).clamp(0.0, MAX_MOVE_DEBT));
                if c2 <= MAX_MOVE_DEBT && c2 >= c {
                    prop_assert!(owed_debt(c2, a) >= d);
                }
            }
            if c <= a {
                prop_assert_eq!(d, 0.0);
            }
            prop_assert_eq!(owed_debt(f64::NAN, a), 0.0);
            prop_assert_eq!(owed_debt(f64::INFINITY, a), 0.0);
        }
    }

    /// A tick that goes backwards only re-latches; a long gap settles the
    /// following camera on its fit (closed-form spring for the excess).
    #[test]
    fn update_handles_backward_ticks_and_long_gaps() {
        let f = frame(DEFAULT_PLAN, 6.5);
        let ball = BallState {
            position_m: [0.4, 0.8, 0.0135],
            ..BallState::default()
        };
        let mut rig = CameraRig::new(f, CameraPreset::FollowClose, 16.0 / 9.0);
        rig.update(1_000, &[ball]);
        rig.update(10, &[ball]);
        let fp = rig.follow_point();
        rig.update(10 + 100_000, &[ball]);
        let settled = rig.follow_point();
        assert_ne!(fp, settled);
        assert!((settled[0] - 0.4).abs() < 1e-5 && (settled[1] - 0.8).abs() < 1e-5);
        let mut fresh = CameraRig::new(f, CameraPreset::FollowClose, 16.0 / 9.0);
        fresh.update(0, &[ball]);
        for t in 1..=5000 {
            fresh.update(t, &[ball]);
        }
        let (a, b) = (rig.camera(), fresh.camera());
        for k in 0..3 {
            assert!(
                (a.eye[k] - b.eye[k]).abs() < 1e-4,
                "{:?} vs {:?}",
                a.eye,
                b.eye
            );
        }
    }
}

#[cfg(test)]
mod rim_tests {
    //! Unit and property tests of the lockdown-bar rule (#114 fix 1): the machine frame's rim, the
    //! pitch
    //! floor and the raise step.
    use super::*;
    use proptest::prelude::*;

    fn presets() -> Vec<(&'static str, CabinetGeometry)> {
        pin_core::schema::cabinet::preset_ids()
            .iter()
            .map(|id| (*id, CabinetGeometry::preset(id).unwrap()))
            .collect()
    }

    const PLAN: ([f32; 2], [f32; 2]) = ([0.0, 0.0], [0.514, 1.07]);

    fn tgt(rule: V3, centre: Option<V3>) -> RimTarget<'static> {
        RimTarget {
            rule,
            centre,
            keep_out: None,
        }
    }

    /// `front_rim` is the lockdown bar's rear
    /// top edge of the cabinet geometry within 1 mm: `lockdown_bar.depth`
    /// behind the body's front face (which is `mount.inset` in front of the
    /// playfield's front edge at room y = 0), at the bar's top height
    /// relative to the playfield's front edge (room z 0.80), across the
    /// body width centred on `−mount.offset_x`.
    #[test]
    fn front_rim_matches_the_geometry() {
        for (id, c) in presets() {
            let f = MachineFrame::from_table(PLAN, 6.5, &c);
            let mm = 0.001;
            let inset = f64::from(c.mount.inset);
            let y = (f64::from(c.body.lockdown_bar.depth) - inset) * mm;
            let z = 0.80
                + (c.lockdown_bar_top_height_mm()
                    - c.floor_height_mm(
                        f64::from(c.mount.offset_x),
                        inset,
                        f64::from(c.mount.height),
                    ))
                    * mm;
            let hw = 0.5 * f64::from(c.body.width) * mm;
            let ox = f64::from(c.mount.offset_x) * mm;
            for (k, x) in [(0, -hw - ox), (1, hw - ox)] {
                let p = v64(f.front_rim[k]);
                for (got, want) in [(p[0], x), (p[1], y), (p[2], z)] {
                    assert!(
                        (got - want).abs() < 1e-3,
                        "{id}: rim end {k} {p:?} vs ({x}, {y}, {z})"
                    );
                }
            }
            // classic_standard: 200 mm above the front edge, 34 mm over the
            // playfield.
            if id == "classic_standard" {
                assert!((f64::from(f.front_rim[0][2]) - 1.00).abs() < 1e-3);
                assert!((f64::from(f.front_rim[0][1]) - 0.034).abs() < 1e-3);
            }
        }
    }

    proptest! {
        /// R11: hostile cabinet values never give a NaN rim
        /// or a non-finite preset camera.
        #[test]
        fn front_rim_never_nan(
            depth in prop::num::f32::ANY,
            bar_h in prop::num::f32::ANY,
            front_h in prop::num::f32::ANY,
            inset in prop::num::f32::ANY,
            mount_h in prop::num::f32::ANY,
            width in prop::num::f32::ANY,
            offset in prop::num::f32::ANY,
            pitch in prop::num::f32::ANY,
        ) {
            let mut c = CabinetGeometry::default_preset().unwrap();
            c.body.lockdown_bar.depth = depth;
            c.body.lockdown_bar.height = bar_h;
            c.body.front_height = front_h;
            c.mount.inset = inset;
            c.mount.height = mount_h;
            c.body.width = width;
            c.mount.offset_x = offset;
            let f = MachineFrame::from_table(PLAN, pitch, &c);
            prop_assert!(f.front_rim.iter().flatten().all(|v| v.is_finite()), "{:?}", f.front_rim);
            for p in CameraPreset::DESKTOP {
                let cam = CameraRig::static_camera(&f, p, 16.0 / 9.0);
                prop_assert!(cam.view.iter().flatten().all(|v| v.is_finite()), "{:?}", p);
            }
        }
    }

    /// The default preset with a 64 mm-deep bar: a non-positive or
    /// non-finite depth gives the same rim as 64 mm.
    #[test]
    fn front_rim_depth_fallback() {
        let base = MachineFrame::from_table(PLAN, 6.5, &CabinetGeometry::default_preset().unwrap());
        for d in [0.0, -5.0, f32::NAN, f32::INFINITY] {
            let mut c = CabinetGeometry::default_preset().unwrap();
            c.body.lockdown_bar.depth = d;
            let f = MachineFrame::from_table(PLAN, 6.5, &c);
            assert_eq!(f.front_rim, base.front_rim, "depth {d}");
        }
    }

    /// The pitch floor. On the default machine the rim angle
    /// is about 69°; the floor raises every covered room view's pitch to
    /// `θ − rim_deg` (in the y–z plane for the yawed three-quarter views),
    /// never lowers a row's pitch, leaves Full Machine, Backbox Showcase
    /// and Top-Down alone and never exceeds the cap.
    #[test]
    fn pitch_floor() {
        let f = MachineFrame::from_table(PLAN, 6.5, &CabinetGeometry::default_preset().unwrap());
        let theta = f.rim_angle_deg().expect("the bar is above the rule point");
        assert!((theta - 68.9).abs() < 0.5, "rim angle {theta}");
        for (p, def) in CameraPreset::DESKTOP.iter().zip(PRESET_DEFS.iter()) {
            let v = preset_view(&f, def);
            match (def.view, v, def.rim_deg) {
                (
                    ViewDir::Room {
                        pitch_deg: p0,
                        yaw_deg,
                    },
                    ViewDir::Room { pitch_deg: p1, .. },
                    Some(rim),
                ) => {
                    assert!(p1 >= p0 && p1 <= p0.max(MAX_RIM_PITCH_DEG), "{p:?}: {p1}");
                    let alpha =
                        libm::atan(libm::tan(p1.to_radians()) / libm::cos(yaw_deg.to_radians()))
                            .to_degrees();
                    assert!(
                        alpha >= theta - rim - 1e-9,
                        "{p:?}: centre ray {alpha} vs {}",
                        theta - rim
                    );
                }
                (a, b, _) => assert_eq!(a, b, "{p:?}"),
            }
        }
        // No bar above the rule point: no floor.
        let mut c = CabinetGeometry::default_preset().unwrap();
        c.body.front_height = 1.0;
        c.body.lockdown_bar.height = 0.0;
        let low = MachineFrame::from_table(PLAN, 6.5, &c);
        assert_eq!(low.rim_angle_deg(), None);
        for def in PRESET_DEFS.iter() {
            assert_eq!(preset_view(&low, def), def.view);
        }
    }

    /// Signed clearance (m, along z at the rim's y) of the segment eye →
    /// `p` over the rim; `None` when it does not cross the rim's plane.
    fn clearance(f: &MachineFrame, eye: V3, p: V3) -> Option<f64> {
        let [ry, rz] = f.rim_yz();
        (eye[1] < ry && p[1] > ry).then(|| {
            let s = (ry - eye[1]) / (p[1] - eye[1]);
            eye[2] + s * (p[2] - eye[2]) - rz
        })
    }

    /// The raise step leaves an eye that already clears the
    /// rim unchanged, raises a low eye to exactly the clearance when the
    /// keep-set leaves room (Standard's keep-set at 9:16, 50° pitch), is
    /// idempotent, and keeps every keep point inside the margin.
    #[test]
    fn rim_raise_clears_and_is_idempotent() {
        let f = MachineFrame::from_table(PLAN, 6.5, &CabinetGeometry::default_preset().unwrap());
        let def = &PRESET_DEFS[0];
        let b = Basis::of(
            &f,
            ViewDir::Room {
                yaw_deg: 0.0,
                pitch_deg: 50.0,
            },
        );
        let lens = Lens {
            tan_half: libm::tan(0.5 * 44f64.to_radians()),
            aspect: 9.0 / 16.0,
            margin: 0.03,
        };
        let at = FollowAt::rest(&f);
        let pts = keep_points(&f, def.keep, &at, None);
        let eye = fit_eye(pts.as_slice(), &b, lens, Align::Centre, [0.0; 3], &[]);
        let rule = f.rim_rule_point();
        // The centred 9:16 fit passes the rim by less than the clearance.
        assert!(
            clearance(&f, eye, rule).is_some_and(|c| c < 0.5 * RIM_CLEARANCE_M),
            "{:?}",
            clearance(&f, eye, rule)
        );
        let up = rim_raise(&f, &b, lens, pts.as_slice(), eye, tgt(rule, None));
        let c = clearance(&f, up, rule).unwrap();
        assert!((c - RIM_CLEARANCE_M).abs() < 1e-6, "clearance {c}");
        let again = rim_raise(&f, &b, lens, pts.as_slice(), up, tgt(rule, None));
        assert!(
            v_dot(v_sub(again, up), v_sub(again, up)) < 1e-18,
            "{up:?} -> {again:?}"
        );
        for p in pts.as_slice() {
            let n = ndc_of(&b, lens.tan_half, lens.aspect, up, *p).unwrap();
            assert!(
                n[0].abs() <= 0.97 + 1e-9 && n[1].abs() <= 0.97 + 1e-9,
                "{n:?}"
            );
        }
        // An eye high above already clears: unchanged, bit for bit.
        let high = [0.0, -0.2, 3.0];
        assert_eq!(
            rim_raise(&f, &b, lens, pts.as_slice(), high, tgt(rule, None)),
            high
        );
    }

    proptest! {
        /// Property of the raise step on random machines,
        /// views, lenses and keep-sets: finite, never lowers the sight line
        /// over the rim, idempotent within 1e-9 m, every keep point stays
        /// inside the margin, and a following centre stays at NDC y ≥
        /// −RIM_FOLLOW_MAX_LOWER_NDC when it started centred.
        #[test]
        fn rim_raise_property(
            w in 0.2f32..1.0,
            l in 0.4f32..2.0,
            pitch in -10.0f32..15.0,
            view_pitch in 10.0f64..85.0,
            yaw in -40.0f64..40.0,
            fov in 20.0f64..80.0,
            aspect in 0.3f64..4.0,
            row in 0usize..12,
            follow in prop::bool::ANY,
            sx in 0.0f64..1.0,
            sy in 0.0f64..1.0,
        ) {
            let f = MachineFrame::from_table(([0.0, 0.0], [w, l]), pitch, &CabinetGeometry::default_preset().unwrap());
            let def = &PRESET_DEFS[row];
            let b = Basis::of(&f, ViewDir::Room { yaw_deg: yaw, pitch_deg: view_pitch });
            let lens = Lens { tan_half: libm::tan(0.5 * fov.to_radians()), aspect, margin: 0.03 };
            let s = [f64::from(w) * sx, f64::from(l) * sy];
            let at = FollowAt { s, z: 0.0135, ball: Some([s[0], s[1], 0.0135]), v: [0.0; 2] };
            let pts = keep_points(&f, def.keep, &at, Some(aspect));
            let centre = f.room([s[0], s[1], 0.0135]);
            let align = if follow { Align::Follow } else { Align::Centre };
            let eye = fit_eye(pts.as_slice(), &b, lens, align, centre, &[]);
            let rule = f.room([0.0, rim_rule_y(&f, def.keep, &at), 0.0]);
            let c = follow.then_some(centre);
            let up = rim_raise(&f, &b, lens, pts.as_slice(), eye, tgt(rule, c));
            prop_assert!(up.iter().all(|v| v.is_finite()));
            if let (Some(c0), Some(c1)) = (clearance(&f, eye, rule), clearance(&f, up, rule)) {
                prop_assert!(c1 >= c0 - 1e-9, "clearance {c0} -> {c1}");
            }
            let again = rim_raise(&f, &b, lens, pts.as_slice(), up, tgt(rule, c));
            prop_assert!(v_dot(v_sub(again, up), v_sub(again, up)) < 1e-18, "{up:?} -> {again:?}");
            for p in pts.as_slice() {
                let n = ndc_of(&b, lens.tan_half, aspect, up, *p);
                prop_assert!(n.is_some_and(|n| n[0].abs() <= 0.97 + 1e-9 && n[1].abs() <= 0.97 + 1e-9), "{n:?}");
            }
            if follow {
                let n = ndc_of(&b, lens.tan_half, aspect, up, centre).unwrap();
                prop_assert!(n[1] >= -RIM_FOLLOW_MAX_LOWER_NDC - 1e-9, "{n:?}");
            }
        }
    }
}

/// #539 KP-242: the true-scale Cabinet camera (CONTRACTS C), its mirror and
/// the crop helper.
#[cfg(test)]
mod cabinet_scale_tests {
    use super::*;
    use proptest::prelude::*;

    fn frame(plan: ([f32; 2], [f32; 2])) -> MachineFrame {
        MachineFrame::from_table(plan, 6.5, &CabinetGeometry::default_preset().unwrap())
    }

    /// NDC of a table-frame point through `cam`.
    fn ndc(f: &MachineFrame, cam: &PbrCamera, p: V3) -> [f64; 3] {
        let q = f.room(p);
        let m = cam.view_proj();
        let c: [f64; 4] = core::array::from_fn(|r| {
            f64::from(m[0][r]) * q[0]
                + f64::from(m[1][r]) * q[1]
                + f64::from(m[2][r]) * q[2]
                + f64::from(m[3][r])
        });
        [c[0] / c[3], c[1] / c[3], c[2] / c[3]]
    }

    const PANEL_43: CabinetPanel = CabinetPanel {
        width_m: 0.9519,
        height_m: 0.5354,
    };
    const EYES: [[f32; 3]; 4] = [
        [0.26, -0.25, 0.65],
        [0.0, 0.5, 0.3],
        [0.5, 1.2, 1.5],
        [-0.3, -1.0, 0.1],
    ];
    const ROTATIONS: [ScreenRotation; 4] = [
        ScreenRotation::Deg0,
        ScreenRotation::Deg90,
        ScreenRotation::Deg180,
        ScreenRotation::Deg270,
    ];

    fn rig(f: MachineFrame, aspect: f32, eye: [f32; 3], r: ScreenRotation) -> CameraRig {
        let mut rig = CameraRig::new(f, CameraPreset::Cabinet, aspect);
        rig.set_cabinet(CabinetCameraParams {
            eye_table_m: eye,
            rotation: r,
        });
        rig.set_cabinet_panel(Some(PANEL_43));
        rig
    }

    /// Requirement 5 / acceptance 1 (CONTRACTS C): on a 3840 x 2160 panel of
    /// 0.9519 x 0.5354 m, for all four rotations, four eye points and both
    /// mirror settings: the plan centre projects to NDC (0, 0) within 1e-4,
    /// a plane point's NDC is `(2·dx/(aspect·H), 2·dy/H)` along the screen
    /// axes (mirror: x negated), and two plane points 0.500 m apart along
    /// the screen's right axis are 2017.0 px apart within 1 %.
    #[test]
    fn impl_cabinet_true_scale_4k_panel() {
        let (pw, ph) = (3840.0f64, 2160.0f64);
        let aspect = (pw / ph) as f32;
        let f = frame(DEFAULT_PLAN);
        let (lo, hi, _) = f.plan64();
        let c = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.0];
        let h = f64::from(PANEL_43.height_m);
        for r in ROTATIONS {
            for eye in EYES {
                for mirror in [false, true] {
                    let mut rig = rig(f, aspect, eye, r);
                    rig.set_cabinet_mirror(mirror);
                    let cam = rig.camera();
                    assert_eq!(CameraRig::camera_is_mirrored(&cam), mirror);
                    let o = ndc(&f, &cam, c);
                    assert!(
                        o[0].abs() < 1e-4 && o[1].abs() < 1e-4,
                        "{r:?} {eye:?}: {o:?}"
                    );
                    let (right, up) = r.axes();
                    let sx = if mirror { -1.0 } else { 1.0 };
                    for (a, b) in [(0.1, 0.0), (0.0, 0.2), (-0.15, 0.3), (0.2, -0.4)] {
                        let p = [
                            c[0] + a * right[0] + b * up[0],
                            c[1] + a * right[1] + b * up[1],
                            0.0,
                        ];
                        let n = ndc(&f, &cam, p);
                        let want = [sx * 2.0 * a / (f64::from(aspect) * h), 2.0 * b / h];
                        for k in 0..2 {
                            // 1 %, with an f32-precision floor at 0.
                            let tol = (0.01 * want[k].abs()).max(1e-4);
                            assert!(
                                (n[k] - want[k]).abs() <= tol,
                                "{r:?} {eye:?} {mirror}: ({a}, {b}) axis {k}: {} vs {}",
                                n[k],
                                want[k]
                            );
                        }
                    }
                    // 0.500 m along the screen's right axis.
                    let p0 = [c[0] - 0.25 * right[0], c[1] - 0.25 * right[1], 0.0];
                    let p1 = [c[0] + 0.25 * right[0], c[1] + 0.25 * right[1], 0.0];
                    let px = (ndc(&f, &cam, p1)[0] - ndc(&f, &cam, p0)[0]).abs() * 0.5 * pw;
                    let want: f64 = 0.500 / (0.9519 / 3840.0);
                    assert!((want - 2017.0).abs() < 0.1);
                    assert!((px - want).abs() <= 0.01 * want, "{r:?} {eye:?}: {px} px");
                }
            }
        }
    }

    /// KP-242 acceptance 1: measure both ends of a half-metre ruler on
    /// each physical panel, along both axes and diagonals. The expected
    /// screen directions are independent of the rig's rotation helper.
    #[test]
    fn impl_cabinet_4k_ruler_landscape_and_portrait() {
        use std::f64::consts::FRAC_1_SQRT_2 as D;
        let f = frame(DEFAULT_PLAN);
        let (lo, hi, _) = f.plan64();
        let cx = (lo[0] + hi[0]) * 0.5;
        let cy = (lo[1] + hi[1]) * 0.5;
        let portrait = CabinetPanel {
            width_m: 0.5354,
            height_m: 0.9519,
        };
        for (pw, ph, panel) in [(3840.0, 2160.0, PANEL_43), (2160.0, 3840.0, portrait)] {
            let w = f64::from(panel.width_m);
            let h = f64::from(panel.height_m);
            for (rot, right, up) in [
                (ScreenRotation::Deg0, [1.0, 0.0], [0.0, 1.0]),
                (ScreenRotation::Deg90, [0.0, 1.0], [-1.0, 0.0]),
                (ScreenRotation::Deg180, [-1.0, 0.0], [0.0, -1.0]),
                (ScreenRotation::Deg270, [0.0, -1.0], [1.0, 0.0]),
            ] {
                for eye in EYES {
                    for mirror in [false, true] {
                        let mut rig = rig(f, (pw / ph) as f32, eye, rot);
                        rig.set_cabinet_panel(Some(panel));
                        rig.set_cabinet_mirror(mirror);
                        let cam = rig.camera();
                        let centre = ndc(&f, &cam, [cx, cy, 0.0]);
                        assert!(centre[0].abs() < 1e-4 && centre[1].abs() < 1e-4);
                        for (x, y) in [(1.0, 0.0), (0.0, 1.0), (D, D), (-D, D)] {
                            let dx = x * right[0] + y * up[0];
                            let dy = x * right[1] + y * up[1];
                            let [a, b] = [-0.25, 0.25].map(|offset| {
                                let p = [cx + offset * dx, cy + offset * dy, 0.0];
                                let n = ndc(&f, &cam, p);
                                let mx = n[0] * w * 0.5;
                                let my = n[1] * h * 0.5;
                                let want_x = if mirror { -x } else { x } * offset;
                                assert!((mx - want_x).hypot(my - y * offset) <= 0.0025);
                                [mx, my]
                            });
                            let length = (b[0] - a[0]).hypot(b[1] - a[1]);
                            assert!((length - 0.5).abs() <= 0.005, "{rot:?} {eye:?}: {length}");
                            if y == 0.0 {
                                assert!((b[1] - a[1]).abs() * ph / h < 2.0);
                                let pixels = (b[0] - a[0]).abs() * pw / w;
                                assert!((pixels - 2017.0).abs() <= 20.17);
                            }
                        }
                        // A 5% error in entered dimensions must be detectable
                        // against the real panel's known pixel pitch.
                        rig.set_cabinet_panel(Some(CabinetPanel {
                            width_m: panel.width_m * 1.05,
                            height_m: panel.height_m * 1.05,
                        }));
                        let wrong = rig.camera();
                        let [a, b] = [-0.25, 0.25].map(|s| {
                            ndc(&f, &wrong, [cx + s * right[0], cy + s * right[1], 0.0])[0]
                        });
                        assert!(((b - a).abs() * 0.5 * w - 0.5).abs() > 0.005);
                    }
                }
            }
        }
    }

    /// Requirement 5: the eye changes only the parallax of geometry above
    /// the plane: a point on the plane projects identically from every eye,
    /// a point 5 cm above it does not.
    #[test]
    fn impl_cabinet_eye_changes_only_parallax() {
        let f = frame(DEFAULT_PLAN);
        let p = [0.1, 0.3, 0.0];
        let above = [0.1, 0.3, 0.05];
        let cams: Vec<_> = EYES
            .iter()
            .map(|e| rig(f, 0.5625, *e, ScreenRotation::Deg0).camera())
            .collect();
        let on: Vec<_> = cams.iter().map(|c| ndc(&f, c, p)).collect();
        let up: Vec<_> = cams.iter().map(|c| ndc(&f, c, above)).collect();
        for k in 1..EYES.len() {
            assert!((on[k][0] - on[0][0]).abs() < 1e-4 && (on[k][1] - on[0][1]).abs() < 1e-4);
            assert!((up[k][0] - up[0][0]).abs() + (up[k][1] - up[0][1]).abs() > 1e-3);
        }
    }

    /// Requirement 5: a plan larger than the panel is cropped symmetrically
    /// (no scaling): the plan's extreme corners project beyond ±1 by equal
    /// amounts; the crop helper agrees.
    #[test]
    fn impl_cabinet_crop_is_symmetric() {
        let f = frame(DEFAULT_PLAN);
        // A 0.3 x 0.4 m portrait panel at 3:4 pixels.
        let panel = CabinetPanel {
            width_m: 0.3,
            height_m: 0.4,
        };
        let mut rig = CameraRig::new(f, CameraPreset::Cabinet, 0.75);
        rig.set_cabinet_panel(Some(panel));
        let cam = rig.camera();
        let (lo, hi, _) = f.plan64();
        let bottom = ndc(&f, &cam, [lo[0], lo[1], 0.0]);
        let top = ndc(&f, &cam, [hi[0], hi[1], 0.0]);
        assert!((bottom[0] + top[0]).abs() < 1e-3 && (bottom[1] + top[1]).abs() < 1e-3);
        assert!(top[1] > 1.0 && top[0] > 1.0, "{top:?}");
        // Plan 0.52 x 1.07 on a 0.3 x 0.4 window: 0.22 and 0.67 m cut.
        let crop = true_scale_crop_m([0.52, 1.07], ScreenRotation::Deg0, panel, 0.75);
        assert!(
            (crop[0] - 0.22).abs() < 1e-4 && (crop[1] - 0.67).abs() < 1e-4,
            "{crop:?}"
        );
        // Rotated 90°: the plan's length runs across the screen.
        let crop = true_scale_crop_m([0.52, 1.07], ScreenRotation::Deg90, panel, 0.75);
        assert!(
            (crop[0] - 0.77).abs() < 1e-4 && (crop[1] - 0.12).abs() < 1e-4,
            "{crop:?}"
        );
        let fits = CabinetPanel {
            width_m: 2.0,
            height_m: 2.0,
        };
        assert_eq!(
            true_scale_crop_m([0.52, 1.07], ScreenRotation::Deg0, fits, 1.0),
            [0.0, 0.0]
        );
        assert_eq!(
            CameraRig::true_scale_crop_m([0.52, 1.07], ScreenRotation::Deg0, fits, 1.0),
            [0.0, 0.0]
        );
    }

    /// Requirement 5: without a panel the pose is today's fit-to-frame
    /// pose; an unusable panel counts as none.
    #[test]
    fn impl_cabinet_no_panel_is_todays_pose() {
        let f = frame(DEFAULT_PLAN);
        for aspect in [0.5625f32, 1.0, 16.0 / 9.0] {
            let today = CameraRig::static_camera(&f, CameraPreset::Cabinet, aspect);
            let mut rig = CameraRig::new(f, CameraPreset::Cabinet, aspect);
            assert_eq!(rig.camera(), today);
            rig.set_cabinet_panel(Some(PANEL_43));
            assert_ne!(rig.camera(), today);
            rig.set_cabinet_panel(None);
            assert_eq!(rig.camera(), today);
            assert_eq!(rig.cabinet_panel(), None);
            for bad in [
                CabinetPanel {
                    width_m: 0.0,
                    height_m: 0.5,
                },
                CabinetPanel {
                    width_m: f32::NAN,
                    height_m: 0.5,
                },
                CabinetPanel {
                    width_m: 0.5,
                    height_m: 6.0,
                },
            ] {
                rig.set_cabinet_panel(Some(bad));
                assert_eq!(rig.cabinet_panel(), None, "{bad:?}");
                assert_eq!(rig.camera(), today);
            }
            assert_eq!(
                cabinet_pose(&f, CabinetCameraParams::default(), aspect),
                cabinet_pose_with(&f, CabinetCameraParams::default(), None, aspect)
            );
        }
    }

    /// Requirement 5: mirroring negates NDC x only (y and depth unchanged,
    /// so depth ordering is kept), only for the Cabinet preset, and twice
    /// restores the camera exactly.
    #[test]
    fn impl_cabinet_mirror_flips_ndc_x_only() {
        let f = frame(DEFAULT_PLAN);
        let mut rig = CameraRig::new(f, CameraPreset::Cabinet, 0.5625);
        let plain = rig.camera();
        rig.set_cabinet_mirror(true);
        assert!(rig.cabinet_mirror() && rig.mirrored());
        let mirrored = rig.camera();
        for p in [[0.1, 0.2, 0.0], [0.4, 0.9, 0.03], [0.26, 0.5, 0.1]] {
            let a = ndc(&f, &plain, p);
            let b = ndc(&f, &mirrored, p);
            assert!((a[0] + b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6);
            assert!((a[2] - b[2]).abs() < 1e-6, "depth unchanged");
        }
        let mut back = mirrored;
        CameraRig::mirror_camera_x(&mut back);
        assert_eq!(back, plain);
        assert!(!CameraRig::camera_is_mirrored(&back));
        // Another preset ignores the mirror.
        rig.set_preset(CameraPreset::Standard);
        assert!(!rig.mirrored());
        assert!(!CameraRig::camera_is_mirrored(&rig.camera()));
    }

    /// Requirement 5: the panel and screen-rotation helpers.
    #[test]
    fn impl_cabinet_panel_and_rotation_helpers() {
        let p = CameraRig::panel_from_mm([951.9, 535.4]).unwrap();
        assert!((p.width_m - 0.9519).abs() < 1e-6 && (p.height_m - 0.5354).abs() < 1e-6);
        assert_eq!(CameraRig::panel_from_mm([0.0, 535.4]), None);
        assert_eq!(CameraRig::panel_from_mm([40.0, 535.4]), None);
        use pin_render::topology::Rotation as R;
        assert_eq!(ScreenRotation::from(R::Deg0), ScreenRotation::Deg0);
        assert_eq!(ScreenRotation::from(R::Deg90), ScreenRotation::Deg90);
        assert_eq!(ScreenRotation::from(R::Deg180), ScreenRotation::Deg180);
        assert_eq!(ScreenRotation::from(R::Deg270), ScreenRotation::Deg270);
        for r in ROTATIONS {
            let (x, y) = r.axes();
            assert!((x[0] * y[0] + x[1] * y[1]).abs() < 1e-12);
            // Right-handed on screen: right × up = +z.
            assert!((x[0] * y[1] - x[1] * y[0] - 1.0).abs() < 1e-12);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// Requirement 5 (proptest): for any valid eye, rotation, panel
        /// (both sides within 0.05..=5 m) and aspect, plane distances along the screen axes equal on-screen
        /// distances (vertical pitch) within 1 %, and the crop is never
        /// negative.
        #[test]
        fn impl_cabinet_true_scale_props(
            ex in -2.0f32..2.0, ey in -2.0f32..2.0, ez in 0.1f32..3.0,
            r in 0usize..4, hm in 0.2f32..1.6, aspect in 0.3f32..3.0, mirror in any::<bool>(),
            a in -0.2f64..0.2, b in -0.2f64..0.2,
        ) {
            let f = frame(DEFAULT_PLAN);
            let rot = ROTATIONS[r];
            let mut rig = CameraRig::new(f, CameraPreset::Cabinet, aspect);
            rig.set_cabinet(CabinetCameraParams { eye_table_m: [ex, ey, ez], rotation: rot });
            rig.set_cabinet_panel(Some(CabinetPanel { width_m: hm * aspect, height_m: hm }));
            rig.set_cabinet_mirror(mirror);
            let cam = rig.camera();
            let (lo, hi, _) = f.plan64();
            let c = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.0];
            let (right, up) = rot.axes();
            let p = [c[0] + a * right[0] + b * up[0], c[1] + a * right[1] + b * up[1], 0.0];
            let n = ndc(&f, &cam, p);
            let h = f64::from(hm);
            // On-screen metres = NDC · (window half size).
            let sx = n[0] * 0.5 * f64::from(rig.aspect()) * h * if mirror { -1.0 } else { 1.0 };
            let sy = n[1] * 0.5 * h;
            prop_assert!((sx - a).abs() <= 0.01 * a.abs().max(0.01), "x {} vs {} ({:?})", sx, a, n);
            prop_assert!((sy - b).abs() <= 0.01 * b.abs().max(0.01), "y {} vs {} ({:?})", sy, b, n);
            let crop = true_scale_crop_m(
                [0.52, 1.07], rot, CabinetPanel { width_m: hm * aspect, height_m: hm }, aspect,
            );
            prop_assert!(crop[0] >= 0.0 && crop[1] >= 0.0);
        }
    }
}
