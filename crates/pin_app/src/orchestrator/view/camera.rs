//! Frames and cameras of the table view (KP-019, SPEC §7.1 REQ-VIEW-001).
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

use super::Mat4;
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn det3(m: &Mat4) -> f32 {
        m[0][0] * (m[1][1] * m[2][2] - m[2][1] * m[1][2])
            - m[1][0] * (m[0][1] * m[2][2] - m[2][1] * m[0][2])
            + m[2][0] * (m[0][1] * m[1][2] - m[1][1] * m[0][2])
    }

    /// REQ-VIEW-001: the rotation is orthonormal with determinant +1, the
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
    fn req_view_001_room_transform_at_fixed_pitches() {
        for deg in [0.0, 6.5, 7.0, 10.0, -3.0] {
            check_room_transform(deg, [0.0, 0.0], [0.52, 1.07]);
            check_room_transform(deg, [-0.3, 0.2], [0.4, 1.4]);
        }
    }

    #[test]
    fn req_view_001_pitch_is_sanitised() {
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

    /// REQ-VIEW-001: the default room camera, mapped back into the table
    /// frame, is the top-down `table_camera`.
    #[test]
    fn req_view_001_default_camera_is_the_table_camera() {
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
        /// REQ-VIEW-001 property: over pitch in -45..=45 degrees and random
        /// plan rectangles the transform stays rigid, the front edge is at
        /// the stated height and the back edge rises by L·sin(pitch).
        #[test]
        fn req_view_001_room_transform_property(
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
