//! KP-020 / #100 Implementer integration tests: the camera presets on the
//! four shipped tables (SPEC §7.2 REQ-CAM-001, REQ-CAM-003, REQ-CAM-004,
//! REQ-CAM-007).
//!
//! Every check is analytic: keep-set points are projected through the
//! camera's `view_proj` in `f64` and must land inside NDC `|x|, |y| <= 0.98`
//! with clip `w > 0` (the 2 % margin of REQ-CAM-007). The keep-sets are
//! built here from the public [`MachineFrame`] fields as the brief defines
//! them, not from the rig's internals.
#![allow(clippy::needless_range_loop)]

#[path = "apex_support/mod.rs"]
mod apex_support;
#[path = "feature_lab_support/mod.rs"]
mod feature_lab_support;
#[path = "sky_deck_support/mod.rs"]
mod sky_deck_support;
mod support;

use pin_app::orchestrator::{
    CabinetCameraParams, CameraPreset, CameraRig, CustomCameraParams, MachineFrame, ScreenRotation,
    TableVisuals, validate_table,
};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::snapshot::BallState;
use pin_render::pbr::math::PbrCamera;
use std::path::PathBuf;
use std::sync::OnceLock;

type Mat4 = [[f32; 4]; 4];

/// The five aspects of REQ-CAM-007.
const ASPECTS: [(f32, &str); 5] = [
    (16.0 / 9.0, "16:9"),
    (16.0 / 10.0, "16:10"),
    (21.0 / 9.0, "21:9"),
    (4.0 / 3.0, "4:3"),
    (9.0 / 16.0, "9:16"),
];

/// REQ-CAM-007 margin: `|NDC| <= 1 - 0.02`.
const LIMIT: f64 = 0.98;

/// A shipped table's plan bounds and pitch (from its validated bundle).
#[derive(Clone, Debug)]
struct TableInfo {
    name: &'static str,
    plan: ([f32; 2], [f32; 2]),
    pitch_deg: f32,
}

fn tables() -> &'static [TableInfo] {
    static T: OnceLock<Vec<TableInfo>> = OnceLock::new();
    T.get_or_init(|| {
        let dirs: [(&'static str, PathBuf); 4] = [
            ("greybox", support::greybox_bundle().to_path_buf()),
            ("apex_circuit", apex_support::apex_bundle().to_path_buf()),
            (
                "sky_deck",
                sky_deck_support::sky_deck_bundle().to_path_buf(),
            ),
            ("feature_lab", feature_lab_support::bundle().to_path_buf()),
        ];
        dirs.into_iter()
            .map(|(name, dir)| {
                support::on_big_stack(move || {
                    let checked = validate_table(&dir).unwrap_or_else(|e| panic!("{name}: {e}"));
                    let v = TableVisuals::of(&checked);
                    TableInfo {
                        name,
                        plan: v.plan_bounds(),
                        pitch_deg: v.pitch_deg,
                    }
                })
            })
            .collect()
    })
}

fn cabinet() -> CabinetGeometry {
    CabinetGeometry::default_preset().expect("default cabinet preset")
}

fn frame_of(t: &TableInfo) -> MachineFrame {
    MachineFrame::from_table(t.plan, t.pitch_deg, &cabinet())
}

// ------------------------------------------------------------- maths (f64)

fn apply(m: &Mat4, p: [f64; 3]) -> [f64; 4] {
    let mut o = [0.0f64; 4];
    for r in 0..4 {
        o[r] = f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r]);
    }
    o
}

fn p64(p: [f32; 3]) -> [f64; 3] {
    p.map(f64::from)
}

/// Clip coordinates of a room point.
fn clip(cam: &PbrCamera, p: [f64; 3]) -> [f64; 4] {
    apply(&cam.view_proj(), p)
}

/// NDC `(x, y)` and clip `w`.
fn ndc(cam: &PbrCamera, p: [f64; 3]) -> ([f64; 2], f64) {
    let c = clip(cam, p);
    ([c[0] / c[3], c[1] / c[3]], c[3])
}

fn inside(cam: &PbrCamera, p: [f64; 3], limit: f64) -> bool {
    let (n, w) = ndc(cam, p);
    w > 0.0 && n[0].abs() <= limit && n[1].abs() <= limit
}

/// View depth of a room point (`-z` of the view transform).
fn depth(cam: &PbrCamera, p: [f64; 3]) -> f64 {
    -apply(&cam.view, p)[2]
}

fn corners(b: ([f32; 3], [f32; 3])) -> [[f64; 3]; 8] {
    core::array::from_fn(|i| {
        [
            f64::from(if i & 1 == 0 { b.0[0] } else { b.1[0] }),
            f64::from(if i & 2 == 0 { b.0[1] } else { b.1[1] }),
            f64::from(if i & 4 == 0 { b.0[2] } else { b.1[2] }),
        ]
    })
}

fn room(f: &MachineFrame, p: [f64; 3]) -> [f64; 3] {
    let o = apply(&f.room_from_table, p);
    [o[0], o[1], o[2]]
}

/// Room corners of the table-frame plan strip between table `y0` and `y1`.
fn strip(f: &MachineFrame, y0: f64, y1: f64) -> Vec<[f64; 3]> {
    let (lo, hi) = (f.plan.0, f.plan.1);
    let (x0, x1) = (f64::from(lo[0]), f64::from(hi[0]));
    vec![
        room(f, [x0, y0, 0.0]),
        room(f, [x1, y0, 0.0]),
        room(f, [x1, y1, 0.0]),
        room(f, [x0, y1, 0.0]),
    ]
}

fn plan_len(f: &MachineFrame) -> (f64, f64, f64) {
    let (y0, y1) = (f64::from(f.plan.0[1]), f64::from(f.plan.1[1]));
    (y0, y1, y1 - y0)
}

fn playfield(f: &MachineFrame) -> Vec<[f64; 3]> {
    let (y0, y1, _) = plan_len(f);
    strip(f, y0, y1)
}

/// The REQ-CAM-001 keep-set of a static preset (room frame).
fn static_keep(f: &MachineFrame, p: CameraPreset) -> Vec<[f64; 3]> {
    let mut k = Vec::new();
    let bb = corners(f.backbox_box).to_vec();
    match p {
        CameraPreset::Standard => {
            k.extend(playfield(f));
            k.extend(bb);
        }
        CameraPreset::StandardLow => {
            k.extend(playfield(f));
            k.extend(f.score_display.map(p64));
        }
        CameraPreset::FullMachine => {
            k.extend(corners(f.cabinet_box));
            k.extend(bb);
        }
        CameraPreset::HighOverhead | CameraPreset::TopDown | CameraPreset::ClosePlayfield => {
            k.extend(playfield(f))
        }
        CameraPreset::LeftThreeQuarter => {
            k.extend(playfield(f));
            k.extend(corners(f.left_side));
        }
        CameraPreset::RightThreeQuarter => {
            k.extend(playfield(f));
            k.extend(corners(f.right_side));
        }
        CameraPreset::BackboxShowcase => {
            let (y0, y1, l) = plan_len(f);
            k.extend(bb);
            k.extend(strip(f, y0 + 2.0 * l / 3.0, y1));
        }
        _ => unreachable!("{p:?} is not static"),
    }
    k
}

/// The REQ-CAM-001 keep-set of a following preset with the tracked ball at
/// table `ball` (the settled state: follow point = ball).
fn follow_keep(f: &MachineFrame, p: CameraPreset, ball: [f64; 3]) -> Vec<[f64; 3]> {
    let (y0, y1, l) = plan_len(f);
    let mut k = vec![room(f, ball)];
    match p {
        CameraPreset::FlipperZone => k.extend(strip(f, y0, y0 + 0.30 * l)),
        CameraPreset::FollowClose => {
            // 64 points of the exact 300 mm circle (denser than the rig's).
            for i in 0..64 {
                let a = 2.0 * std::f64::consts::PI * f64::from(i) / 64.0;
                k.push(room(
                    f,
                    [ball[0] + 0.3 * a.cos(), ball[1] + 0.3 * a.sin(), ball[2]],
                ));
            }
        }
        CameraPreset::FollowWide => {
            let s0 = (ball[1] - l / 4.0).clamp(y0, y1 - l / 2.0);
            k.extend(strip(f, s0, s0 + l / 2.0));
            if ball[1] >= y0 + 2.0 * l / 3.0 {
                let (lo, hi) = (f.backbox_box.0, f.backbox_box.1);
                k.push(p64([lo[0], lo[1], lo[2]]));
                k.push(p64([hi[0], lo[1], lo[2]]));
            }
        }
        _ => unreachable!(),
    }
    k
}

/// The table positions a following preset is checked at: across the
/// table, near the flippers, mid-table, top third and the top corners.
fn ball_positions(f: &MachineFrame) -> Vec<[f64; 3]> {
    let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
    let mut v = Vec::new();
    for fx in [0.08, 0.5, 0.92] {
        for fy in [0.05, 0.2, 0.45, 0.7, 0.95] {
            v.push([
                lo[0] + fx * (hi[0] - lo[0]),
                lo[1] + fy * (hi[1] - lo[1]),
                0.0135,
            ]);
        }
    }
    v
}

fn ball_at(p: [f64; 3]) -> BallState {
    BallState {
        position_m: p.map(|v| v as f32),
        ..BallState::default()
    }
}

/// A rig on `preset` settled with the ball held at `p` (2 s of ticks).
fn settled_rig(f: &MachineFrame, preset: CameraPreset, aspect: f32, p: [f64; 3]) -> CameraRig {
    let mut rig = CameraRig::new(*f, preset, aspect);
    let b = [ball_at(p)];
    for t in 0..=2000u64 {
        rig.update(t * 16, &b);
    }
    rig
}

/// Asserts every keep point is inside the 2 % margin.
fn assert_keep(cam: &PbrCamera, keep: &[[f64; 3]], ctx: &str) {
    for p in keep {
        let (n, w) = ndc(cam, *p);
        assert!(
            w > 0.0 && n[0].abs() <= LIMIT && n[1].abs() <= LIMIT,
            "{ctx}: keep point {p:?} at NDC {n:?} (w {w})"
        );
    }
}

/// Backbox intrusion (fraction of the frame height covered by the
/// backbox's projected extent) and whether its front-face centre is out of
/// frame.
fn backbox_intrusion(cam: &PbrCamera, f: &MachineFrame) -> (f64, bool) {
    let c = corners(f.backbox_box);
    let (mut y0, mut y1, mut x0, mut x1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in c {
        let (n, w) = ndc(cam, p);
        let (nx, ny) = if w > 0.0 {
            (n[0], n[1])
        } else {
            // Behind the eye: treat as far off screen upward.
            (0.0, 1e9)
        };
        y0 = y0.min(ny);
        y1 = y1.max(ny);
        x0 = x0.min(nx);
        x1 = x1.max(nx);
    }
    let overlap_x = x1 >= -1.0 && x0 <= 1.0;
    let intr = if overlap_x {
        ((y1.min(1.0) - y0.max(-1.0)) / 2.0).max(0.0)
    } else {
        0.0
    };
    let (lo, hi) = (p64(f.backbox_box.0), p64(f.backbox_box.1));
    let centre = [0.5 * (lo[0] + hi[0]), lo[1], 0.5 * (lo[2] + hi[2])];
    (intr, !inside(cam, centre, 1.0))
}

/// Item 4: no machine box straddles the near plane (all corners behind the
/// eye, or all at or beyond `near`), and near is at least 1 cm.
fn assert_near_clean(cam: &PbrCamera, f: &MachineFrame, ball: Option<[f64; 3]>, ctx: &str) {
    assert!(cam.near >= 0.01 - 1e-7, "{ctx}: near {}", cam.near);
    assert!(
        cam.far > cam.near && cam.far.is_finite(),
        "{ctx}: far {}",
        cam.far
    );
    let near = f64::from(cam.near);
    let mut sets: Vec<(&str, Vec<[f64; 3]>)> = vec![
        ("cabinet", corners(f.cabinet_box).to_vec()),
        ("backbox", corners(f.backbox_box).to_vec()),
        ("plan", playfield(f)),
    ];
    if let Some(b) = ball {
        let b = room(f, b);
        let mut s = Vec::new();
        for k in 0..3 {
            for d in [-0.0135, 0.0135] {
                let mut q = b;
                q[k] += d;
                s.push(q);
            }
        }
        sets.push(("ball", s));
    }
    for (name, pts) in sets {
        let d: Vec<f64> = pts.iter().map(|p| depth(cam, *p)).collect();
        let behind = d.iter().all(|v| *v <= 0.0);
        let beyond = d.iter().all(|v| *v >= near * (1.0 - 1e-5));
        assert!(
            behind || beyond,
            "{ctx}: {name} straddles the near plane {near}: depths {d:?}"
        );
    }
}

fn assert_finite(cam: &PbrCamera, ctx: &str) {
    let all = cam
        .view
        .iter()
        .chain(cam.proj.iter())
        .flatten()
        .copied()
        .chain(cam.eye)
        .chain([cam.fov_y, cam.aspect, cam.near, cam.far]);
    for v in all {
        assert!(v.is_finite(), "{ctx}: non-finite camera {cam:?}");
    }
}

fn backbox_out_preset(p: CameraPreset) -> bool {
    matches!(
        p,
        CameraPreset::HighOverhead
            | CameraPreset::TopDown
            | CameraPreset::ClosePlayfield
            | CameraPreset::FollowClose
    )
}

// ------------------------------------------------------------------ tests

/// REQ-CAM-001: twelve desktop presets in the table's order with its names;
/// Custom and Cabinet are not in the desktop cycle; the following presets
/// are #7, #8, #9.
#[test]
fn req_cam_001_desktop_order_and_names() {
    let names: Vec<&str> = CameraPreset::DESKTOP.iter().map(|p| p.name()).collect();
    assert_eq!(
        names,
        [
            "Standard",
            "Standard Low",
            "Full Machine",
            "High Overhead",
            "Top-Down",
            "Close Playfield",
            "Flipper Zone",
            "Follow Close",
            "Follow Wide",
            "Left Three-Quarter",
            "Right Three-Quarter",
            "Backbox Showcase",
        ]
    );
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Custom));
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Cabinet));
    assert_eq!(CameraPreset::Custom.name(), "Custom");
    assert_eq!(CameraPreset::Cabinet.name(), "Cabinet");
    let following: Vec<usize> = CameraPreset::DESKTOP
        .iter()
        .enumerate()
        .filter(|(_, p)| p.is_following())
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(following, [7, 8, 9]);
    assert!(!CameraPreset::Custom.is_following() && !CameraPreset::Cabinet.is_following());
}

/// REQ-CAM-001: each of the twelve presets is a distinct view (different
/// eye, view direction or field of view) on every table at 16:9.
#[test]
fn req_cam_001_twelve_distinct_views() {
    for t in tables() {
        let f = frame_of(t);
        let cams: Vec<PbrCamera> = CameraPreset::DESKTOP
            .iter()
            .map(|p| CameraRig::static_camera(&f, *p, 16.0 / 9.0))
            .collect();
        for i in 0..12 {
            for j in i + 1..12 {
                let (a, b) = (&cams[i], &cams[j]);
                let eye_d: f32 = (0..3).map(|k| (a.eye[k] - b.eye[k]).abs()).sum();
                // Forward direction = third row of the view rotation, negated.
                let dir_d: f32 = (0..3).map(|k| (a.view[k][2] - b.view[k][2]).abs()).sum();
                let fov_d = (a.fov_y - b.fov_y).abs();
                assert!(
                    eye_d > 0.05 || dir_d > 0.02 || fov_d > 0.02,
                    "{}: {} and {} are the same view",
                    t.name,
                    CameraPreset::DESKTOP[i].name(),
                    CameraPreset::DESKTOP[j].name()
                );
            }
        }
    }
}

/// REQ-CAM-007 / REQ-CAM-001: every static preset keeps its keep-set inside
/// the 2 % margin at the five aspects on the four tables; the near plane
/// never cuts machine geometry; no NaN; "backbox out of frame" presets keep
/// the backbox's intrusion within 5 % of the frame height with its
/// front-face centre outside.
#[test]
fn req_cam_007_static_presets_keep_in_frame_on_all_tables_and_aspects() {
    for t in tables() {
        let f = frame_of(t);
        for p in CameraPreset::DESKTOP.iter().filter(|p| !p.is_following()) {
            for (aspect, an) in ASPECTS {
                let ctx = format!("{} {} {an}", t.name, p.name());
                let cam = CameraRig::static_camera(&f, *p, aspect);
                assert_finite(&cam, &ctx);
                assert_keep(&cam, &static_keep(&f, *p), &ctx);
                assert_near_clean(&cam, &f, None, &ctx);
                // The rig starts settled on the same camera.
                let rig = CameraRig::new(f, *p, aspect);
                assert_eq!(rig.camera(), cam, "{ctx}: rig vs static_camera");
                if backbox_out_preset(*p) {
                    let (intr, centre_out) = backbox_intrusion(&cam, &f);
                    assert!(intr <= 0.05, "{ctx}: backbox intrudes {intr}");
                    assert!(centre_out, "{ctx}: backbox front-face centre in frame");
                }
            }
        }
    }
}

/// A ball can cross the top of the picture even with all four corners
/// of the print visible. Test the sphere against the top frustum plane
/// at the orbit, the raised return and the high rollback off the ramp.
#[test]
fn req_cam_007_playfield_views_keep_the_raised_ball_in_frame() {
    let f = frame_of(tables().iter().find(|t| t.name == "sky_deck").unwrap());
    for preset in [
        CameraPreset::HighOverhead,
        CameraPreset::TopDown,
        CameraPreset::ClosePlayfield,
    ] {
        for (aspect, label) in ASPECTS {
            let cam = CameraRig::static_camera(&f, preset, aspect);
            let plane = cam
                .view_proj()
                .map(|column| LIMIT * f64::from(column[3]) - f64::from(column[1]));
            let len = plane[..3].iter().map(|x| x * x).sum::<f64>().sqrt();
            for centre in [
                [0.295, 1.056, 0.0135],
                [0.347, 1.024, 0.0785],
                [0.292, 1.0265, 0.080],
                [0.175, 0.9855, 0.0965],
            ] {
                let [_, y, _, w] = clip(&cam, room(&f, centre));
                let clearance = (LIMIT * w - y) / len;
                assert!(
                    clearance >= 0.0135,
                    "{preset:?} {label} {centre:?} at {clearance}"
                );
            }
        }
    }
}

/// REQ-CAM-001 #6 Close Playfield: where the plan is height-limited it
/// spans at least 90 % of the frame height, otherwise at least 90 % of the
/// width.
#[test]
fn req_cam_001_close_playfield_fills_the_frame() {
    for t in tables() {
        let f = frame_of(t);
        for (aspect, an) in ASPECTS {
            let cam = CameraRig::static_camera(&f, CameraPreset::ClosePlayfield, aspect);
            let n: Vec<[f64; 2]> = playfield(&f).iter().map(|p| ndc(&cam, *p).0).collect();
            let span = |k: usize| {
                let lo = n.iter().map(|v| v[k]).fold(f64::MAX, f64::min);
                let hi = n.iter().map(|v| v[k]).fold(f64::MIN, f64::max);
                (hi - lo) / 2.0
            };
            let (sx, sy) = (span(0), span(1));
            assert!(
                sx.max(sy) >= 0.90,
                "{} {an}: Close Playfield spans {sx} x {sy}",
                t.name
            );
        }
    }
}

/// REQ-CAM-001 #10 / #11: the three-quarter views look from the named side
/// (the eye is on that side of the playfield centreline).
#[test]
fn req_cam_001_three_quarter_views_from_their_side() {
    for t in tables() {
        let f = frame_of(t);
        let l = CameraRig::static_camera(&f, CameraPreset::LeftThreeQuarter, 16.0 / 9.0);
        let r = CameraRig::static_camera(&f, CameraPreset::RightThreeQuarter, 16.0 / 9.0);
        assert!(l.eye[0] < -0.3, "{}: left eye {:?}", t.name, l.eye);
        assert!(r.eye[0] > 0.3, "{}: right eye {:?}", t.name, r.eye);
    }
}

/// REQ-CAM-001 #5: Top-Down looks along the playfield normal.
#[test]
fn req_cam_001_top_down_along_the_normal() {
    for t in tables() {
        let f = frame_of(t);
        let cam = CameraRig::static_camera(&f, CameraPreset::TopDown, 16.0 / 9.0);
        let n = [
            f64::from(f.room_from_table[2][0]),
            f64::from(f.room_from_table[2][1]),
            f64::from(f.room_from_table[2][2]),
        ];
        // View forward = -(third row of the view rotation).
        let fwd = [
            -f64::from(cam.view[0][2]),
            -f64::from(cam.view[1][2]),
            -f64::from(cam.view[2][2]),
        ];
        let dot = n[0] * fwd[0] + n[1] * fwd[1] + n[2] * fwd[2];
        assert!((dot + 1.0).abs() < 1e-5, "{}: forward·normal {dot}", t.name);
    }
}

/// REQ-CAM-007 for the following presets: settled with the ball at
/// positions across the table, each keeps its keep-set (ball, flipper zone,
/// 300 mm ring, half playfield and the backbox's lower front edge in the
/// top third) inside the 2 % margin at the five aspects on the four
/// tables; near plane clean; Follow Close keeps the backbox out.
#[test]
fn req_cam_007_following_presets_keep_in_frame() {
    for t in tables() {
        let f = frame_of(t);
        for p in CameraPreset::DESKTOP.iter().filter(|p| p.is_following()) {
            // The rest view (static_camera) holds its keep-set without a ball.
            for (aspect, an) in ASPECTS {
                let cam = CameraRig::static_camera(&f, *p, aspect);
                assert_finite(&cam, &format!("{} {} {an} rest", t.name, p.name()));
                for pos in ball_positions(&f) {
                    let ctx = format!("{} {} {an} ball {pos:?}", t.name, p.name());
                    let rig = settled_rig(&f, *p, aspect, pos);
                    let cam = rig.camera();
                    assert_finite(&cam, &ctx);
                    assert_keep(&cam, &follow_keep(&f, *p, pos), &ctx);
                    assert_near_clean(&cam, &f, Some(pos), &ctx);
                    if backbox_out_preset(*p) {
                        let (intr, centre_out) = backbox_intrusion(&cam, &f);
                        assert!(intr <= 0.05, "{ctx}: backbox intrudes {intr}");
                        assert!(centre_out, "{ctx}: backbox front-face centre in frame");
                    }
                }
            }
        }
    }
}

/// REQ-CAM-001 #8 / REQ-CAM-005 / REQ-CAM-007 (#100 fix 1): the Follow
/// Close framing (portrait-aware follow window, lowering bounded by the
/// follow point's height in the frame, dolly in for the rest of the backbox
/// exclusion) on the four tables, with the ball settled on a 5 × 9 grid
/// that reaches the top edge of the plan, at the five aspects and an
/// aspect sweep 0.5 .. 2.5 (re-fitted with `set_aspect`): the ball and its
/// 300 mm ring inside the 2 % margin, the backbox out of frame (intrusion
/// ≤ 5 % of the frame height, front-face centre outside), the near plane
/// clean, and (from 9:16 up) the settled ball inside the central 50 %
/// (|NDC| ≤ 0.5).
#[test]
fn req_cam_001_follow_close_framing_sweep() {
    let mut aspects: Vec<(f32, String)> =
        ASPECTS.iter().map(|(a, n)| (*a, n.to_string())).collect();
    for i in 0..=10 {
        let a = 0.5 + 0.2 * i as f32;
        aspects.push((a, format!("{a:.1}")));
    }
    let p = CameraPreset::FollowClose;
    for t in tables() {
        let f = frame_of(t);
        let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
        for i in 0..5 {
            for j in 0..9 {
                let fx = 0.04 + 0.23 * f64::from(i);
                let y = lo[1] + 0.0135 + (hi[1] - lo[1] - 0.027) * f64::from(j) / 8.0;
                let pos = [lo[0] + fx * (hi[0] - lo[0]), y, 0.0135];
                let mut rig = CameraRig::new(f, p, 16.0 / 9.0);
                let b = [ball_at(pos)];
                for t in 0..=3000u64 {
                    rig.update(t, &b);
                }
                for (aspect, an) in &aspects {
                    rig.set_aspect(*aspect);
                    let ctx = format!("{} Follow Close {an} ball {pos:?}", t.name);
                    let cam = rig.camera();
                    assert_finite(&cam, &ctx);
                    assert_keep(&cam, &follow_keep(&f, p, pos), &ctx);
                    assert_near_clean(&cam, &f, Some(pos), &ctx);
                    let (intr, centre_out) = backbox_intrusion(&cam, &f);
                    assert!(intr <= 0.05, "{ctx}: backbox intrudes {intr}");
                    assert!(centre_out, "{ctx}: backbox front-face centre in frame");
                    // Centring is checked down to 9:16; on narrower frames
                    // the backbox exclusion may push the ball higher.
                    let (n, w) = ndc(&cam, room(&f, pos));
                    assert!(
                        *aspect < 9.0 / 16.0 || (w > 0.0 && n[0].abs() <= 0.5 && n[1].abs() <= 0.5),
                        "{ctx}: settled ball at NDC {n:?}, outside the central 50 %"
                    );
                }
            }
        }
    }
}

/// REQ-CAM-007: the fit holds at any aspect, not only the five listed
/// (no per-aspect special case): a sweep of aspects 0.3 .. 4.0.
#[test]
fn req_cam_007_aspect_sweep() {
    let t = &tables()[0];
    let f = frame_of(t);
    for i in 0..=37 {
        let aspect = 0.3 + 0.1 * i as f32;
        for p in CameraPreset::DESKTOP.iter().filter(|p| !p.is_following()) {
            let cam = CameraRig::static_camera(&f, *p, aspect);
            assert_keep(
                &cam,
                &static_keep(&f, *p),
                &format!("{} {aspect}", p.name()),
            );
        }
    }
}

// ------------------------------------------------------------- REQ-CAM-003

/// REQ-CAM-003: Custom maps distance, height, pitch, fov and lateral offset
/// as specified (eye at playfield-centre x + offset, front-edge y −
/// distance, z = height; view pitched down toward +y, no yaw).
#[test]
fn req_cam_003_custom_maps_its_parameters() {
    for t in tables() {
        let f = frame_of(t);
        let front = room(
            &f,
            [
                0.5 * f64::from(f.plan.0[0] + f.plan.1[0]),
                f64::from(f.plan.0[1]),
                0.0,
            ],
        );
        for (d, h, pitch, fov, lat) in [
            (1.1, 1.85, 30.0, 45.0, 0.0),
            (0.6, 1.4, 50.0, 30.0, 0.3),
            (2.5, 2.2, 20.0, 60.0, -0.5),
            (0.2, 0.5, -10.0, 90.0, 1.5),
        ] {
            let params = CustomCameraParams {
                distance_m: d,
                height_m: h,
                pitch_deg: pitch,
                fov_deg: fov,
                lateral_offset_m: lat,
            };
            let mut rig = CameraRig::new(f, CameraPreset::Custom, 16.0 / 9.0);
            rig.set_custom(params);
            assert_eq!(rig.custom(), params, "in range: unchanged");
            let cam = rig.camera();
            let want = [
                front[0] + f64::from(lat),
                front[1] - f64::from(d),
                f64::from(h),
            ];
            for k in 0..3 {
                assert!(
                    (f64::from(cam.eye[k]) - want[k]).abs() < 1e-5,
                    "{}: eye {:?} vs {want:?}",
                    t.name,
                    cam.eye
                );
            }
            assert!((cam.fov_y - fov.to_radians()).abs() < 1e-6);
            let fwd = [-cam.view[0][2], -cam.view[1][2], -cam.view[2][2]];
            let a = pitch.to_radians();
            for (k, w) in [0.0, a.cos(), -a.sin()].into_iter().enumerate() {
                assert!((fwd[k] - w).abs() < 1e-5, "forward {fwd:?} at {pitch}");
            }
            assert_finite(&cam, "custom");
            assert!(cam.near >= 0.01 && cam.far > cam.near);
        }
    }
}

/// REQ-CAM-003: out-of-range values are clamped to the documented range;
/// non-finite values give the default; no input produces a NaN camera.
#[test]
fn req_cam_003_custom_clamps_and_rejects_non_finite() {
    let f = frame_of(&tables()[0]);
    let d = CustomCameraParams::default();
    let huge = CustomCameraParams {
        distance_m: 1e9,
        height_m: 1e9,
        pitch_deg: 1e9,
        fov_deg: 1e9,
        lateral_offset_m: 1e9,
    }
    .clamped();
    assert_eq!(huge.distance_m, CustomCameraParams::MAX_DISTANCE_M);
    assert_eq!(huge.height_m, CustomCameraParams::MAX_HEIGHT_M);
    assert_eq!(huge.pitch_deg, CustomCameraParams::MAX_PITCH_DEG);
    assert_eq!(huge.fov_deg, CustomCameraParams::MAX_FOV_DEG);
    assert_eq!(huge.lateral_offset_m, CustomCameraParams::MAX_LATERAL_M);
    let tiny = CustomCameraParams {
        distance_m: -1e9,
        height_m: -1e9,
        pitch_deg: -1e9,
        fov_deg: -1e9,
        lateral_offset_m: -1e9,
    }
    .clamped();
    assert_eq!(tiny.distance_m, CustomCameraParams::MIN_DISTANCE_M);
    assert_eq!(tiny.height_m, CustomCameraParams::MIN_HEIGHT_M);
    assert_eq!(tiny.pitch_deg, CustomCameraParams::MIN_PITCH_DEG);
    assert_eq!(tiny.fov_deg, CustomCameraParams::MIN_FOV_DEG);
    assert_eq!(tiny.lateral_offset_m, -CustomCameraParams::MAX_LATERAL_M);
    let nan = CustomCameraParams {
        distance_m: f32::NAN,
        height_m: f32::INFINITY,
        pitch_deg: f32::NEG_INFINITY,
        fov_deg: f32::NAN,
        lateral_offset_m: f32::NAN,
    };
    assert_eq!(nan.clamped(), d);
    for p in [huge, tiny, nan] {
        let mut rig = CameraRig::new(f, CameraPreset::Custom, 16.0 / 9.0);
        rig.set_custom(p);
        assert_finite(&rig.camera(), "custom extreme");
    }
    // Default is a Standard-like view: it shows the whole playfield.
    let rig = CameraRig::new(f, CameraPreset::Custom, 16.0 / 9.0);
    assert_keep(&rig.camera(), &playfield(&f), "custom default");
}

// ------------------------------------------------------------- REQ-CAM-004

const ROTATIONS: [ScreenRotation; 4] = [
    ScreenRotation::Deg0,
    ScreenRotation::Deg90,
    ScreenRotation::Deg180,
    ScreenRotation::Deg270,
];

fn cabinet_cam(f: &MachineFrame, eye: [f32; 3], rot: ScreenRotation, aspect: f32) -> PbrCamera {
    let mut rig = CameraRig::new(*f, CameraPreset::Cabinet, aspect);
    rig.set_cabinet(CabinetCameraParams {
        eye_table_m: eye,
        rotation: rot,
    });
    rig.camera()
}

fn eyes(f: &MachineFrame) -> Vec<[f32; 3]> {
    let cx = 0.5 * (f.plan.0[0] + f.plan.1[0]);
    vec![
        CabinetCameraParams::default().eye_table_m,
        [cx, -0.3, 0.7],
        [cx + 0.1, 0.4, 0.9],
        [cx, f.plan.1[1] * 0.5, 0.5],
    ]
}

/// REQ-CAM-004: the Cabinet preset maps the plan rectangle inside the
/// frame with the 2 % margin at the five aspects and all four rotations;
/// the fit is tight on one axis (≥ 95 % of the frame) and centred.
#[test]
fn req_cam_004_cabinet_plan_inside_with_margin() {
    for t in tables() {
        let f = frame_of(t);
        for eye in eyes(&f) {
            for rot in ROTATIONS {
                for (aspect, an) in ASPECTS {
                    let ctx = format!("{} {rot:?} {an} eye {eye:?}", t.name);
                    let cam = cabinet_cam(&f, eye, rot, aspect);
                    assert_finite(&cam, &ctx);
                    let pf = playfield(&f);
                    assert_keep(&cam, &pf, &ctx);
                    let n: Vec<[f64; 2]> = pf.iter().map(|p| ndc(&cam, *p).0).collect();
                    let ext = |k: usize| {
                        let lo = n.iter().map(|v| v[k]).fold(f64::MAX, f64::min);
                        let hi = n.iter().map(|v| v[k]).fold(f64::MIN, f64::max);
                        (lo, hi)
                    };
                    let (x, y) = (ext(0), ext(1));
                    assert!((x.0 + x.1).abs() < 1e-4, "{ctx}: x centred {x:?}");
                    assert!((y.0 + y.1).abs() < 1e-4, "{ctx}: y centred {y:?}");
                    assert!(
                        (x.1 - x.0).max(y.1 - y.0) >= 2.0 * 0.95,
                        "{ctx}: fit {x:?} {y:?}"
                    );
                    // The plan is a rectangle on screen (the image plane is
                    // the playfield plane): uniform scale, no distortion.
                    let w_px = (x.1 - x.0) * f64::from(aspect);
                    let h_px = y.1 - y.0;
                    let (pw, ph) = (
                        f64::from(f.plan.1[0] - f.plan.0[0]),
                        f64::from(f.plan.1[1] - f.plan.0[1]),
                    );
                    let want = match rot {
                        ScreenRotation::Deg0 | ScreenRotation::Deg180 => pw / ph,
                        _ => ph / pw,
                    };
                    assert!(
                        (w_px / h_px - want).abs() < 1e-4 * want.max(1.0),
                        "{ctx}: on-screen aspect {} vs {want}",
                        w_px / h_px
                    );
                    assert_near_clean_plan(&cam, &f, &ctx);
                }
            }
        }
    }
}

/// The playfield is never cut by the near plane in the Cabinet view.
fn assert_near_clean_plan(cam: &PbrCamera, f: &MachineFrame, ctx: &str) {
    for p in playfield(f) {
        assert!(depth(cam, p) >= f64::from(cam.near), "{ctx}: plan cut");
    }
}

/// REQ-CAM-004: a ball above the playfield plane shows parallax from the
/// eye point: it projects where the ray from the eye through it meets the
/// plane, not over the point beneath it; a point on the plane projects
/// exactly at its plan position.
#[test]
fn req_cam_004_cabinet_parallax() {
    let f = frame_of(&tables()[0]);
    let eye = [0.26f32, -0.25, 0.65];
    let cam = cabinet_cam(&f, eye, ScreenRotation::Deg0, 16.0 / 9.0);
    let ball = [0.40f64, 0.80, 0.05];
    let under = [ball[0], ball[1], 0.0];
    let (nb, _) = ndc(&cam, room(&f, ball));
    let (nu, _) = ndc(&cam, room(&f, under));
    // Ray from the eye through the ball, on to the plane z = 0.
    let e = p64(eye);
    let s = e[2] / (e[2] - ball[2]);
    let hit = [
        e[0] + (ball[0] - e[0]) * s,
        e[1] + (ball[1] - e[1]) * s,
        0.0,
    ];
    let (nh, _) = ndc(&cam, room(&f, hit));
    assert!(
        (nb[0] - nh[0]).abs() < 1e-5 && (nb[1] - nh[1]).abs() < 1e-5,
        "ball {nb:?} vs ray hit {nh:?}"
    );
    assert!(
        (nb[1] - nu[1]).abs() > 0.01,
        "no parallax: ball {nb:?} under {nu:?}"
    );
    // The image plane is the playfield: plan points map linearly.
    let (n0, _) = ndc(&cam, room(&f, [0.1, 0.2, 0.0]));
    let (n1, _) = ndc(&cam, room(&f, [0.2, 0.2, 0.0]));
    let (n2, _) = ndc(&cam, room(&f, [0.3, 0.2, 0.0]));
    assert!((n1[0] - 0.5 * (n0[0] + n2[0])).abs() < 1e-5);
}

/// REQ-CAM-004: the frustum is off-axis (asymmetric) when the eye is not
/// over the plan centre and symmetric when it is; `fov_y` is the
/// equivalent vertical field of view of the window on the plane.
#[test]
fn req_cam_004_cabinet_off_axis_frustum() {
    let f = frame_of(&tables()[0]);
    let (lo, hi) = f.plan;
    let centre = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.8];
    let sym = cabinet_cam(&f, centre, ScreenRotation::Deg0, 16.0 / 9.0);
    assert!(sym.proj[2][0].abs() < 1e-6 && sym.proj[2][1].abs() < 1e-6);
    let off = cabinet_cam(
        &f,
        [centre[0], -0.25, 0.65],
        ScreenRotation::Deg0,
        16.0 / 9.0,
    );
    assert!(
        off.proj[2][1].abs() > 0.1,
        "off-axis shift {:?}",
        off.proj[2]
    );
    for cam in [sym, off] {
        let f_y = 1.0 / (0.5 * cam.fov_y).tan();
        assert!((cam.proj[1][1] - f_y).abs() < 1e-4 * f_y);
        assert!((cam.proj[0][0] - f_y / cam.aspect).abs() < 1e-4 * f_y);
    }
}

/// REQ-CAM-004: Deg90 at aspect 1/a is the Deg0 picture at aspect a turned
/// 90° clockwise (`(x, y)` → `(y, −x)`); Deg180 turns it by 180°.
#[test]
fn req_cam_004_cabinet_rotation_turns_the_picture() {
    let f = frame_of(&tables()[0]);
    let eye = [0.3f32, -0.2, 0.7];
    for a in [16.0f32 / 9.0, 4.0 / 3.0, 9.0 / 16.0] {
        let c0 = cabinet_cam(&f, eye, ScreenRotation::Deg0, a);
        let c90 = cabinet_cam(&f, eye, ScreenRotation::Deg90, 1.0 / a);
        let c180 = cabinet_cam(&f, eye, ScreenRotation::Deg180, a);
        let c270 = cabinet_cam(&f, eye, ScreenRotation::Deg270, 1.0 / a);
        for p in [[0.1, 0.1, 0.0], [0.4, 0.9, 0.0], [0.2, 0.5, 0.04]] {
            let r = room(&f, p);
            let (n0, _) = ndc(&c0, r);
            let (n90, _) = ndc(&c90, r);
            let (n180, _) = ndc(&c180, r);
            let (n270, _) = ndc(&c270, r);
            let close =
                |u: [f64; 2], v: [f64; 2]| (u[0] - v[0]).abs() < 1e-4 && (u[1] - v[1]).abs() < 1e-4;
            assert!(close(n90, [n0[1], -n0[0]]), "{a}: {n0:?} vs Deg90 {n90:?}");
            assert!(
                close(n180, [-n0[0], -n0[1]]),
                "{a}: {n0:?} vs Deg180 {n180:?}"
            );
            assert!(
                close(n270, [-n0[1], n0[0]]),
                "{a}: {n0:?} vs Deg270 {n270:?}"
            );
        }
    }
}

/// REQ-CAM-004: a non-finite eye or one at or below the plane is replaced
/// by the default; Cabinet is never in the desktop cycle.
#[test]
fn req_cam_004_cabinet_sanitises_the_eye() {
    let f = frame_of(&tables()[0]);
    let d = CabinetCameraParams::default();
    for bad in [
        [f32::NAN, 0.0, 0.6],
        [0.2, f32::INFINITY, 0.6],
        [0.2, 0.0, 0.0],
        [0.2, 0.0, -1.0],
        [0.2, 0.0, f32::NAN],
    ] {
        let p = CabinetCameraParams {
            eye_table_m: bad,
            rotation: ScreenRotation::Deg90,
        }
        .sanitized();
        assert_eq!(p.eye_table_m, d.eye_table_m, "{bad:?}");
        assert_eq!(p.rotation, ScreenRotation::Deg90);
        let cam = cabinet_cam(&f, bad, ScreenRotation::Deg0, 16.0 / 9.0);
        assert_finite(&cam, "bad cabinet eye");
    }
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Cabinet));
}

// ------------------------------------------------------- untrusted inputs

/// R11 / item 9: an unusable pitch, non-finite or degenerate plan bounds
/// and absurd aspects never produce a NaN camera for any preset.
#[test]
fn req_cam_007_untrusted_inputs_never_nan() {
    let cab = cabinet();
    let plans = [
        ([f32::NAN, 0.0], [0.5, f32::INFINITY]),
        ([0.0, 0.0], [0.0, 0.0]),
        ([1.0, 1.0], [0.0, 0.0]),
        ([-1e30, -1e30], [1e30, 1e30]),
        ([0.0, 0.0], [0.52, 1.07]),
    ];
    for plan in plans {
        for pitch in [f32::NAN, 90.0, -45.0, 6.5, f32::INFINITY] {
            let f = MachineFrame::from_table(plan, pitch, &cab);
            for v in f
                .room_from_table
                .iter()
                .flatten()
                .chain(f.cabinet_box.0.iter())
                .chain(f.cabinet_box.1.iter())
                .chain(f.backbox_box.0.iter())
                .chain(f.backbox_box.1.iter())
                .chain(f.score_display.iter().flatten())
            {
                assert!(v.is_finite(), "frame {f:?}");
            }
            for p in CameraPreset::DESKTOP
                .iter()
                .chain([CameraPreset::Custom, CameraPreset::Cabinet].iter())
            {
                for aspect in [f32::NAN, 0.0, -1.0, 1e-9, 1e9, 16.0 / 9.0] {
                    let ctx = format!("{plan:?} {pitch} {} {aspect}", p.name());
                    assert_finite(&CameraRig::static_camera(&f, *p, aspect), &ctx);
                    let mut rig = CameraRig::new(f, *p, aspect);
                    rig.update(0, &[]);
                    rig.update(
                        16,
                        &[BallState {
                            position_m: [f32::NAN, 0.0, 0.0],
                            ..BallState::default()
                        }],
                    );
                    rig.update(32, &[ball_at([0.2, 0.3, 0.0135])]);
                    assert_finite(&rig.camera(), &ctx);
                }
            }
        }
    }
}

/// Item 2: the machine frame boxes are well formed for every cabinet
/// preset on every table: the cabinet box reaches the floor and encloses
/// the plan, the backbox is above the playfield's rear edge, the side
/// panels are on their sides and the score display is on the backbox
/// front face.
#[test]
fn machine_frame_is_well_formed() {
    for id in pin_core::schema::cabinet::preset_ids() {
        let cab = CabinetGeometry::preset(id).unwrap();
        for t in tables() {
            let f = MachineFrame::from_table(t.plan, t.pitch_deg, &cab);
            let (c0, c1) = f.cabinet_box;
            assert_eq!(c0[2], 0.0, "{id}: floor contact");
            for p in playfield(&f) {
                for k in 0..3 {
                    assert!(
                        p[k] >= f64::from(c0[k]) - 1e-6 && p[k] <= f64::from(c1[k]) + 1e-6,
                        "{id} {}: plan {p:?} outside cabinet {:?}",
                        t.name,
                        f.cabinet_box
                    );
                }
            }
            let rear = room(&f, [0.0, f64::from(f.plan.1[1]), 0.0]);
            assert!(
                f64::from(f.backbox_box.0[2]) > rear[2] + 0.1,
                "{id}: backbox low"
            );
            assert!(
                f.left_side.1[0] < 0.0 && f.right_side.0[0] > 0.0,
                "{id}: sides"
            );
            for c in f.score_display {
                assert_eq!(c[1], f.backbox_box.0[1]);
                assert!(c[2] > f.backbox_box.0[2] && c[2] < f.backbox_box.1[2]);
                assert!(c[0] > f.backbox_box.0[0] && c[0] < f.backbox_box.1[0]);
            }
        }
    }
}
