//! KP-020 / #100 Independent Tester: shared helpers of the camera spec tests
//! (`camera_spec_framing.rs`, `camera_spec_follow.rs`,
//! `camera_spec_transition.rs` include this file with `#[path]`).
//!
//! Everything here is computed from the public `MachineFrame` fields and the
//! normative keep-in-frame definitions of the brief (SPEC §7.2, REQ-CAM-001
//! and REQ-CAM-007), never from an implementation helper. Projections are
//! evaluated in f64 from the camera's `view` and `proj` matrices
//! (column-major `m[col][row]`).
//!
//! As a test target of its own this file has no tests: it only checks that
//! the helpers compile.
#![allow(dead_code)]
#![allow(clippy::needless_range_loop)]

use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame};
use pin_core::schema::LayoutManifest;
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::schema::table::TableManifest;
use pin_core::snapshot::BallState;
use pin_render::pbr::math::{Mat4, PbrCamera};
use std::path::Path;

/// Margin of REQ-CAM-007: a point is inside when |ndc x|, |ndc y| <= 0.98
/// and clip w > 0.
pub const KEEP: f64 = 0.98;
/// Table-frame ball centre height (radius 13.5 mm resting on the playfield).
pub const BALL_Z: f32 = 0.0135;

/// The five aspect ratios of REQ-CAM-007 with their names.
pub const ASPECTS: [(&str, f32); 5] = [
    ("16:9", 16.0 / 9.0),
    ("16:10", 16.0 / 10.0),
    ("21:9", 21.0 / 9.0),
    ("4:3", 4.0 / 3.0),
    ("9:16", 9.0 / 16.0),
];

/// The four shipped tables.
pub const TABLES: [&str; 4] = ["greybox", "apex_circuit", "sky_deck", "feature_lab"];

/// A shipped table's plan (table frame, metres) and `meta.pitch_deg`, read
/// from `tables/<name>/layout.toml` (`[playfield] width, length`, mm; the
/// playfield rectangle spans x 0..width, y 0..length) and
/// `tables/<name>/table.toml`.
pub fn table_plan(name: &str) -> (([f32; 2], [f32; 2]), f32) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(name);
    let layout = std::fs::read_to_string(dir.join("layout.toml")).expect("layout.toml");
    let layout = LayoutManifest::from_toml_str(&layout).expect("layout.toml parses");
    let table = std::fs::read_to_string(dir.join("table.toml")).expect("table.toml");
    let table = TableManifest::from_toml_str(&table).expect("table.toml parses");
    let w = layout.playfield.width / 1000.0;
    let l = layout.playfield.length / 1000.0;
    (([0.0, 0.0], [w, l]), table.meta.pitch_deg)
}

/// The default cabinet.
pub fn cabinet() -> CabinetGeometry {
    CabinetGeometry::default_preset().expect("default cabinet preset")
}

/// `MachineFrame::from_table` for a shipped table and the default cabinet.
pub fn table_frame(name: &str) -> MachineFrame {
    let (plan, pitch) = table_plan(name);
    MachineFrame::from_table(plan, pitch, &cabinet())
}

/// The grey box's machine frame.
pub fn greybox_frame() -> MachineFrame {
    table_frame("greybox")
}

/// A field-by-field copy of a machine frame (the brief does not promise
/// `Clone`; every field is pub and `Copy`).
pub fn copy_frame(f: &MachineFrame) -> MachineFrame {
    MachineFrame {
        room_from_table: f.room_from_table,
        plan: f.plan,
        cabinet_box: f.cabinet_box,
        backbox_box: f.backbox_box,
        score_display: f.score_display,
        left_side: f.left_side,
        right_side: f.right_side,
        front_rim: f.front_rim,
    }
}

// ------------------------------------------------------------------ maths

/// `m · [p, 1]` in f64.
pub fn apply(m: &Mat4, p: [f64; 3]) -> [f64; 4] {
    let mut o = [0.0f64; 4];
    for r in 0..4 {
        o[r] = f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r]);
    }
    o
}

/// `a · b` in f64 (column-major).
pub fn mul64(a: &Mat4, b: &Mat4) -> [[f64; 4]; 4] {
    let mut o = [[0.0f64; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += f64::from(a[k][r]) * f64::from(b[c][k]);
            }
            o[c][r] = s;
        }
    }
    o
}

/// The affine point `m · [p, 1]`.
pub fn xform(m: &Mat4, p: [f64; 3]) -> [f64; 3] {
    let o = apply(m, p);
    [o[0], o[1], o[2]]
}

/// The linear part `R · d`.
pub fn xdir(m: &Mat4, d: [f64; 3]) -> [f64; 3] {
    let mut o = [0.0f64; 3];
    for r in 0..3 {
        o[r] = f64::from(m[0][r]) * d[0] + f64::from(m[1][r]) * d[1] + f64::from(m[2][r]) * d[2];
    }
    o
}

/// A table-frame point mapped into the room.
pub fn room(f: &MachineFrame, p: [f64; 3]) -> [f64; 3] {
    xform(&f.room_from_table, p)
}

/// f32 → f64 point.
pub fn p64(p: [f32; 3]) -> [f64; 3] {
    [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
}

pub fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

pub fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm(sub(a, b))
}

pub fn normalize(a: [f64; 3]) -> [f64; 3] {
    let n = norm(a);
    [a[0] / n, a[1] / n, a[2] / n]
}

/// Clip coordinates of a room point under `cam`.
pub fn clip(cam: &PbrCamera, p: [f64; 3]) -> [f64; 4] {
    let v = apply(&cam.view, p);
    let mut o = [0.0f64; 4];
    for r in 0..4 {
        o[r] = f64::from(cam.proj[0][r]) * v[0]
            + f64::from(cam.proj[1][r]) * v[1]
            + f64::from(cam.proj[2][r]) * v[2]
            + f64::from(cam.proj[3][r]) * v[3];
    }
    o
}

/// NDC (x, y) of a room point, or `None` when it is behind the eye
/// (clip w <= 0).
pub fn ndc(cam: &PbrCamera, p: [f64; 3]) -> Option<[f64; 2]> {
    let c = clip(cam, p);
    (c[3] > 0.0).then(|| [c[0] / c[3], c[1] / c[3]])
}

/// View-space depth (−z) of a room point.
pub fn depth(cam: &PbrCamera, p: [f64; 3]) -> f64 {
    -apply(&cam.view, p)[2]
}

/// The camera's forward direction in the room (−z row of the view rotation).
pub fn forward(cam: &PbrCamera) -> [f64; 3] {
    let v = &cam.view;
    normalize([
        -f64::from(v[0][2]),
        -f64::from(v[1][2]),
        -f64::from(v[2][2]),
    ])
}

/// Whether `p` is inside the frame with the REQ-CAM-007 margin.
pub fn inside_margin(cam: &PbrCamera, p: [f64; 3]) -> bool {
    matches!(ndc(cam, p), Some(n) if n[0].abs() <= KEEP && n[1].abs() <= KEEP)
}

/// Asserts every point of `pts` is inside with the margin; `what` names the
/// case.
pub fn assert_inside(cam: &PbrCamera, pts: &[[f64; 3]], what: &str) {
    for (i, p) in pts.iter().enumerate() {
        let c = clip(cam, *p);
        assert!(
            c[3] > 0.0 && (c[0] / c[3]).abs() <= KEEP && (c[1] / c[3]).abs() <= KEEP,
            "{what}: keep-set point {i} {p:?} not inside the 2 % margin: clip {c:?}, ndc ({}, {})",
            c[0] / c[3],
            c[1] / c[3]
        );
    }
}

/// Every float of the camera is finite.
pub fn camera_finite(cam: &PbrCamera) -> bool {
    cam.eye.iter().all(|v| v.is_finite())
        && cam.view.iter().flatten().all(|v| v.is_finite())
        && cam.proj.iter().flatten().all(|v| v.is_finite())
        && cam.fov_y.is_finite()
        && cam.aspect.is_finite()
        && cam.near.is_finite()
        && cam.far.is_finite()
}

/// Bit-for-bit equality of two cameras.
pub fn same_bits(a: &PbrCamera, b: &PbrCamera) -> bool {
    let f = |x: f32, y: f32| x.to_bits() == y.to_bits();
    a.eye.iter().zip(b.eye.iter()).all(|(x, y)| f(*x, *y))
        && a.view
            .iter()
            .flatten()
            .zip(b.view.iter().flatten())
            .all(|(x, y)| f(*x, *y))
        && a.proj
            .iter()
            .flatten()
            .zip(b.proj.iter().flatten())
            .all(|(x, y)| f(*x, *y))
        && f(a.fov_y, b.fov_y)
        && f(a.aspect, b.aspect)
        && f(a.near, b.near)
        && f(a.far, b.far)
}

/// Largest absolute difference of eye, view and fov between two cameras.
pub fn cam_diff(a: &PbrCamera, b: &PbrCamera) -> f64 {
    let mut d = 0.0f64;
    for i in 0..3 {
        d = d.max(f64::from((a.eye[i] - b.eye[i]).abs()));
    }
    for c in 0..4 {
        for r in 0..4 {
            d = d.max(f64::from((a.view[c][r] - b.view[c][r]).abs()));
        }
    }
    d.max(f64::from((a.fov_y - b.fov_y).abs()))
}

// ------------------------------------------------------------ keep-sets

/// The 8 corners of an AABB.
pub fn box_corners(b: ([f32; 3], [f32; 3])) -> Vec<[f64; 3]> {
    let (lo, hi) = (p64(b.0), p64(b.1));
    let mut v = Vec::with_capacity(8);
    for i in 0..8 {
        v.push([
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ]);
    }
    v
}

/// The plan's min / max in f64.
pub fn plan64(f: &MachineFrame) -> ([f64; 2], [f64; 2]) {
    let (lo, hi) = f.plan;
    (
        [f64::from(lo[0]), f64::from(lo[1])],
        [f64::from(hi[0]), f64::from(hi[1])],
    )
}

/// The room-mapped corners of the table-frame strip x0..x1, y0..y1 (z = 0).
pub fn strip(f: &MachineFrame, x0: f64, x1: f64, y0: f64, y1: f64) -> Vec<[f64; 3]> {
    vec![
        room(f, [x0, y0, 0.0]),
        room(f, [x1, y0, 0.0]),
        room(f, [x0, y1, 0.0]),
        room(f, [x1, y1, 0.0]),
    ]
}

/// Whole playfield: the 4 plan corners.
pub fn whole_playfield(f: &MachineFrame) -> Vec<[f64; 3]> {
    let (lo, hi) = plan64(f);
    strip(f, lo[0], hi[0], lo[1], hi[1])
}

/// The room-mapped plan centre.
pub fn plan_centre(f: &MachineFrame) -> [f64; 3] {
    let (lo, hi) = plan64(f);
    room(f, [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, 0.0])
}

/// Plan length L.
pub fn plan_len(f: &MachineFrame) -> f64 {
    let (lo, hi) = plan64(f);
    hi[1] - lo[1]
}

/// The room point of a ball at table position `b`.
pub fn ball_room(f: &MachineFrame, b: &BallState) -> [f64; 3] {
    room(f, p64(b.position_m))
}

/// A ball at table-frame (x, y), resting (z = radius).
pub fn ball_at(x: f32, y: f32) -> BallState {
    BallState {
        position_m: [x, y, BALL_Z],
        ..BallState::default()
    }
}

/// The nine table-frame ball positions of a 3×3 grid inside the plan
/// (centres of the grid cells).
pub fn ball_grid(f: &MachineFrame) -> Vec<BallState> {
    let (lo, hi) = f.plan;
    let mut v = Vec::new();
    for j in 0..3 {
        for i in 0..3 {
            let fx = (2 * i + 1) as f32 / 6.0;
            let fy = (2 * j + 1) as f32 / 6.0;
            v.push(ball_at(
                lo[0] + fx * (hi[0] - lo[0]),
                lo[1] + fy * (hi[1] - lo[1]),
            ));
        }
    }
    v
}

/// The REQ-CAM-001 "must keep in frame" set of `preset` (room points), for
/// the tracked ball `ball` when the preset follows one.
pub fn keep_set(f: &MachineFrame, preset: CameraPreset, ball: Option<&BallState>) -> Vec<[f64; 3]> {
    let (lo, hi) = plan64(f);
    let l = hi[1] - lo[1];
    let mut v = Vec::new();
    match preset {
        CameraPreset::Standard => {
            v.extend(whole_playfield(f));
            v.extend(box_corners(f.backbox_box));
        }
        CameraPreset::StandardLow => {
            v.extend(whole_playfield(f));
            v.extend(f.score_display.iter().map(|p| p64(*p)));
        }
        CameraPreset::FullMachine => {
            v.extend(box_corners(f.cabinet_box));
            v.extend(box_corners(f.backbox_box));
        }
        CameraPreset::HighOverhead | CameraPreset::TopDown | CameraPreset::ClosePlayfield => {
            v.extend(whole_playfield(f));
        }
        CameraPreset::LeftThreeQuarter => {
            v.extend(whole_playfield(f));
            v.extend(box_corners(f.left_side));
        }
        CameraPreset::RightThreeQuarter => {
            v.extend(whole_playfield(f));
            v.extend(box_corners(f.right_side));
        }
        CameraPreset::BackboxShowcase => {
            v.extend(box_corners(f.backbox_box));
            v.extend(strip(f, lo[0], hi[0], lo[1] + 2.0 * l / 3.0, hi[1]));
        }
        CameraPreset::FlipperZone => {
            v.extend(strip(f, lo[0], hi[0], lo[1], lo[1] + 0.30 * l));
            v.push(ball_room(f, ball.expect("following preset needs a ball")));
        }
        CameraPreset::FollowClose => {
            let b = ball.expect("following preset needs a ball");
            v.push(ball_room(f, b));
            let (bx, by) = (f64::from(b.position_m[0]), f64::from(b.position_m[1]));
            for k in 0..24 {
                let a = std::f64::consts::TAU * f64::from(k) / 24.0;
                v.push(room(f, [bx + 0.300 * a.cos(), by + 0.300 * a.sin(), 0.0]));
            }
        }
        CameraPreset::FollowWide => {
            let b = ball.expect("following preset needs a ball");
            v.push(ball_room(f, b));
            let by = f64::from(b.position_m[1]);
            let y0 = (by - l / 4.0).min(hi[1] - l / 2.0).max(lo[1]);
            v.extend(strip(f, lo[0], hi[0], y0, y0 + l / 2.0));
            if by >= lo[1] + 2.0 * l / 3.0 {
                let (blo, bhi) = (p64(f.backbox_box.0), p64(f.backbox_box.1));
                v.push([blo[0], blo[1], blo[2]]);
                v.push([bhi[0], blo[1], blo[2]]);
            }
        }
        CameraPreset::Custom | CameraPreset::Cabinet => {
            panic!("no REQ-CAM-001 keep-set for {preset:?}")
        }
    }
    v
}

/// The backbox's front-face centre (the face nearest the player, min y).
pub fn backbox_front_centre(f: &MachineFrame) -> [f64; 3] {
    let (lo, hi) = (p64(f.backbox_box.0), p64(f.backbox_box.1));
    [(lo[0] + hi[0]) / 2.0, lo[1], (lo[2] + hi[2]) / 2.0]
}

/// How far (as a fraction of the frame height) the projected backbox
/// extent intrudes into the frame: the bounding rectangle of the projected
/// corners in front of the eye, clipped to the frame; the intrusion is the
/// smaller side of the clipped rectangle in frame-height units (0 when the
/// rectangle misses the frame or every corner is behind the eye).
pub fn backbox_intrusion(cam: &PbrCamera, f: &MachineFrame) -> f64 {
    let pts: Vec<[f64; 2]> = box_corners(f.backbox_box)
        .into_iter()
        .filter_map(|p| ndc(cam, p))
        .collect();
    if pts.is_empty() {
        return 0.0;
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in &pts {
        x0 = x0.min(p[0]);
        x1 = x1.max(p[0]);
        y0 = y0.min(p[1]);
        y1 = y1.max(p[1]);
    }
    let (cx0, cx1) = (x0.max(-1.0), x1.min(1.0));
    let (cy0, cy1) = (y0.max(-1.0), y1.min(1.0));
    if cx0 >= cx1 || cy0 >= cy1 {
        return 0.0;
    }
    // NDC width 2 is `aspect` frame heights; NDC height 2 is one.
    let w = (cx1 - cx0) / 2.0 * f64::from(cam.aspect);
    let h = (cy1 - cy0) / 2.0;
    w.min(h)
}

/// Asserts "backbox out of frame": the front-face centre projects outside
/// the frame and the backbox intrudes no more than 5 % of the frame height.
pub fn assert_backbox_out(cam: &PbrCamera, f: &MachineFrame, what: &str) {
    let c = backbox_front_centre(f);
    let outside = match ndc(cam, c) {
        None => true,
        Some(n) => n[0].abs() > 1.0 || n[1].abs() > 1.0,
    };
    assert!(
        outside,
        "{what}: backbox front-face centre {c:?} projects inside the frame at {:?}",
        ndc(cam, c)
    );
    let i = backbox_intrusion(cam, f);
    assert!(
        i <= 0.05,
        "{what}: the backbox intrudes {:.2} % of the frame height (> 5 %)",
        i * 100.0
    );
}

// ------------------------------------------------------------ rig driving

/// Advances `rig` from tick `from` (already latched) to `to` in steps of
/// `step` ms (the last step shortened to land on `to`), feeding `balls`.
pub fn advance(rig: &mut CameraRig, from: u64, to: u64, step: u64, balls: &[BallState]) {
    let mut t = from;
    while t < to {
        t = (t + step).min(to);
        rig.update(t, balls);
    }
}

/// A rig on `preset` with the ball held at `ball` for 3008 ms of 16 ms
/// frames (first update latches tick 0); returns it and the last tick.
pub fn settled(
    f: &MachineFrame,
    preset: CameraPreset,
    aspect: f32,
    ball: &BallState,
) -> (CameraRig, u64) {
    let mut rig = CameraRig::new(copy_frame(f), preset, aspect);
    let balls = [*ball];
    rig.update(0, &balls);
    advance(&mut rig, 0, 3008, 16, &balls);
    (rig, 3008)
}
