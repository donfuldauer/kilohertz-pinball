//! KP-020 / #100 Independent Tester: framing of the camera presets
//! (docs/SPEC.md §7.2). REQ-CAM-001 (twelve distinct desktop presets and
//! their view directions), REQ-CAM-007 (every preset keeps its "must keep in
//! frame" set inside the view with a 2 % margin at 16:9, 16:10, 21:9, 4:3
//! and 9:16 on all four tables; the near plane never cuts geometry; backbox
//! out of frame where required; Close Playfield fills the height) and
//! REQ-CAM-004 (the Cabinet flat-monitor preset).
//!
//! Black-box: keep-sets are built from the public `MachineFrame` fields
//! (`camera_spec_common.rs`), projected analytically; GPU-free.
#![allow(clippy::needless_range_loop)]

#[path = "camera_spec_common.rs"]
mod common;

use common::*;
use pin_app::orchestrator::{
    CabinetCameraParams, CameraPreset, CameraRig, MachineFrame, ScreenRotation,
};
use pin_core::snapshot::BallState;
use pin_render::pbr::math::PbrCamera;
use proptest::prelude::*;

const NAMES: [&str; 14] = [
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
    "Custom",
    "Cabinet",
];

const ORDER: [CameraPreset; 12] = [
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

const BACKBOX_OUT: [CameraPreset; 4] = [
    CameraPreset::HighOverhead,
    CameraPreset::TopDown,
    CameraPreset::ClosePlayfield,
    CameraPreset::FollowClose,
];

// ------------------------------------------------------------ REQ-CAM-001

/// REQ-CAM-001: `DESKTOP` lists the twelve presets in table order with
/// their names; Custom and Cabinet are not in the desktop cycle; only the
/// three ball-following presets follow.
#[test]
fn req_cam_001_desktop_order_names_and_following() {
    assert_eq!(CameraPreset::DESKTOP.len(), 12);
    assert_eq!(CameraPreset::DESKTOP, ORDER);
    for (p, n) in ORDER.iter().zip(NAMES.iter()) {
        assert_eq!(p.name(), *n, "{p:?}");
    }
    assert_eq!(CameraPreset::Custom.name(), "Custom");
    assert_eq!(CameraPreset::Cabinet.name(), "Cabinet");
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Custom));
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Cabinet));
    let following: Vec<_> = ORDER.iter().filter(|p| p.is_following()).copied().collect();
    assert_eq!(
        following,
        vec![
            CameraPreset::FlipperZone,
            CameraPreset::FollowClose,
            CameraPreset::FollowWide
        ]
    );
    assert!(!CameraPreset::Custom.is_following());
    assert!(!CameraPreset::Cabinet.is_following());
}

/// REQ-CAM-001: the twelve static cameras at 16:9 are pairwise distinct
/// views (eye, view direction or field of view differ), on every table.
#[test]
fn req_cam_001_twelve_static_cameras_are_distinct() {
    for t in TABLES {
        let f = table_frame(t);
        let cams: Vec<PbrCamera> = ORDER
            .iter()
            .map(|p| CameraRig::static_camera(&f, *p, 16.0 / 9.0))
            .collect();
        for i in 0..12 {
            assert!(camera_finite(&cams[i]), "{t} {:?}", ORDER[i]);
            for j in (i + 1)..12 {
                let (a, b) = (&cams[i], &cams[j]);
                let eye = dist(p64(a.eye), p64(b.eye));
                let fwd = norm(sub(forward(a), forward(b)));
                let fov = f64::from((a.fov_y - b.fov_y).abs());
                assert!(
                    eye > 1e-3 || fwd > 1e-3 || fov > 1e-4,
                    "{t}: {:?} and {:?} are the same view (eye Δ {eye}, forward Δ {fwd}, fov Δ {fov})",
                    ORDER[i],
                    ORDER[j]
                );
            }
        }
    }
}

/// REQ-CAM-001: view directions. Top-Down looks along the playfield normal;
/// Standard shows the backbox above the playfield; Left / Right
/// Three-Quarter eyes are left / right of the playfield centre.
#[test]
fn req_cam_001_view_directions() {
    for t in TABLES {
        let f = table_frame(t);
        let a = 16.0 / 9.0;
        let normal_down = normalize(xdir(&f.room_from_table, [0.0, 0.0, -1.0]));
        let td = CameraRig::static_camera(&f, CameraPreset::TopDown, a);
        let fd = forward(&td);
        assert!(
            norm(sub(fd, normal_down)) < 1e-3,
            "{t}: Top-Down forward {fd:?} is not the playfield normal {normal_down:?}"
        );

        let st = CameraRig::static_camera(&f, CameraPreset::Standard, a);
        let (lo, hi) = (p64(f.backbox_box.0), p64(f.backbox_box.1));
        let bb = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        let nb = ndc(&st, bb).expect("Standard: backbox centre in front of the eye");
        let np = ndc(&st, plan_centre(&f)).expect("Standard: playfield centre in front");
        assert!(
            nb[1] > np[1],
            "{t}: Standard backbox centre ndc y {} not above the playfield centre {}",
            nb[1],
            np[1]
        );

        let cx = plan_centre(&f)[0];
        let l = CameraRig::static_camera(&f, CameraPreset::LeftThreeQuarter, a);
        let r = CameraRig::static_camera(&f, CameraPreset::RightThreeQuarter, a);
        assert!(
            f64::from(l.eye[0]) < cx,
            "{t}: Left Three-Quarter eye x {} not left of the playfield centre {cx}",
            l.eye[0]
        );
        assert!(
            f64::from(r.eye[0]) > cx,
            "{t}: Right Three-Quarter eye x {} not right of the playfield centre {cx}",
            r.eye[0]
        );
    }
}

// ------------------------------------------------------------ REQ-CAM-007

/// Checks the near / far planes and NaN freedom (REQ-CAM-007 "the near
/// plane never cuts geometry").
fn check_near_far(cam: &PbrCamera, f: &MachineFrame, what: &str) {
    assert!(camera_finite(cam), "{what}: non-finite camera {cam:?}");
    assert!(cam.near > 0.0, "{what}: near {}", cam.near);
    assert!(
        cam.far > cam.near,
        "{what}: far {} <= near {}",
        cam.far,
        cam.near
    );
    let near = f64::from(cam.near);
    let far = f64::from(cam.far);
    let mut sets = vec![
        ("cabinet_box", box_corners(f.cabinet_box)),
        ("backbox_box", box_corners(f.backbox_box)),
        ("plan", whole_playfield(f)),
    ];
    for (name, pts) in sets.drain(..) {
        let d: Vec<f64> = pts.iter().map(|p| depth(cam, *p)).collect();
        let all_behind = d.iter().all(|v| *v <= 0.0);
        if all_behind {
            continue;
        }
        for (i, v) in d.iter().enumerate() {
            assert!(
                *v >= near,
                "{what}: {name} corner {i} {:?} at depth {v} is cut by the near plane {near}",
                pts[i]
            );
            assert!(
                *v < far,
                "{what}: {name} corner {i} at depth {v} is beyond the far plane {far}"
            );
        }
    }
}

/// The REQ-CAM-007 checks of one camera of a static preset.
fn check_static(cam: &PbrCamera, f: &MachineFrame, p: CameraPreset, aspect: f32, what: &str) {
    assert_inside(cam, &keep_set(f, p, None), what);
    check_near_far(cam, f, what);
    if BACKBOX_OUT.contains(&p) {
        assert_backbox_out(cam, f, what);
    }
    if p == CameraPreset::ClosePlayfield {
        let pts: Vec<[f64; 2]> = whole_playfield(f)
            .into_iter()
            .map(|q| ndc(cam, q).expect("plan corner in front"))
            .collect();
        let span = |k: usize| {
            pts.iter().map(|n| n[k]).fold(f64::MIN, f64::max)
                - pts.iter().map(|n| n[k]).fold(f64::MAX, f64::min)
        };
        let (w, h) = (span(0), span(1));
        if aspect >= 1.0 {
            assert!(
                h >= 1.8,
                "{what}: Close Playfield spans {:.1} % of the frame height (< 90 %)",
                h * 50.0
            );
        } else {
            assert!(
                h >= 1.8 || w >= 1.8,
                "{what}: Close Playfield spans {:.1} % of the height and {:.1} % of the width (< 90 %)",
                h * 50.0,
                w * 50.0
            );
        }
    }
}

/// REQ-CAM-007 (issue acceptance criterion 1): every static desktop preset
/// keeps its keep-set inside with a 2 % margin at the five aspects on the
/// four tables, through `static_camera`, `CameraRig::new(..).camera()` and
/// after `set_aspect`; the near plane never cuts the cabinet, backbox or
/// playfield; High Overhead, Top-Down and Close Playfield keep the backbox
/// out of frame; Close Playfield fills the frame height.
#[test]
fn req_cam_007_static_presets_keep_in_frame_all_tables_and_aspects() {
    for t in TABLES {
        let f = table_frame(t);
        for p in ORDER.iter().copied().filter(|p| !p.is_following()) {
            for (an, a) in ASPECTS {
                let what = format!("{t} {p:?} {an}");
                let s = CameraRig::static_camera(&f, p, a);
                check_static(&s, &f, p, a, &format!("{what} static_camera"));
                let rig = CameraRig::new(copy_frame(&f), p, a);
                assert_eq!(rig.preset(), p);
                assert!(!rig.in_transition(), "{what}: new() starts at the preset");
                let c = rig.camera();
                assert!(
                    cam_diff(&c, &s) <= 1e-6,
                    "{what}: CameraRig::new().camera() differs from static_camera"
                );
                check_static(&c, &f, p, a, &format!("{what} new().camera()"));
                let mut rig = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
                rig.set_aspect(a);
                check_static(&rig.camera(), &f, p, a, &format!("{what} set_aspect"));
            }
        }
    }
}

/// REQ-CAM-007 / REQ-CAM-005: the three ball-following presets, settled on
/// a held ball at each of nine points of a 3×3 grid in the plan, keep their
/// keep-set (Flipper Zone: flipper zone + ball; Follow Close: ball + 300 mm
/// circle; Follow Wide: ball + half the playfield, + the backbox's lower
/// front edge when the ball is in the top third) inside with a 2 % margin
/// at the five aspects on the four tables; Follow Close keeps the backbox
/// out of frame; the near plane never cuts geometry.
#[test]
fn req_cam_007_following_presets_keep_in_frame_all_tables_and_aspects() {
    let mut failures: Vec<String> = Vec::new();
    let mut cases = 0usize;
    for t in TABLES {
        let f = table_frame(t);
        let grid = ball_grid(&f);
        for p in ORDER.iter().copied().filter(|p| p.is_following()) {
            for (an, a) in ASPECTS {
                for (k, ball) in grid.iter().enumerate() {
                    for via_set_aspect in [false, true] {
                        let what = format!(
                            "{t} {p:?} {an} ball {k} at {:?}{}",
                            ball.position_m,
                            if via_set_aspect { " (set_aspect)" } else { "" }
                        );
                        let mut rig = if via_set_aspect {
                            let mut r = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
                            r.set_aspect(a);
                            r
                        } else {
                            CameraRig::new(copy_frame(&f), p, a)
                        };
                        let balls = [*ball];
                        rig.update(0, &balls);
                        advance(&mut rig, 0, 3008, 16, &balls);
                        let cam = rig.camera();
                        // Every case is checked; failures are collected and
                        // reported together (the assertions are unchanged).
                        let checks: [&dyn Fn(); 3] = [
                            &|| assert_inside(&cam, &keep_set(&f, p, Some(ball)), &what),
                            &|| check_near_far(&cam, &f, &what),
                            &|| {
                                if BACKBOX_OUT.contains(&p) {
                                    assert_backbox_out(&cam, &f, &what);
                                }
                            },
                        ];
                        for check in checks {
                            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check));
                            if let Err(e) = r {
                                let m = e
                                    .downcast_ref::<String>()
                                    .cloned()
                                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                                    .unwrap_or_default();
                                failures.push(format!("{m} [eye {:?}]", cam.eye));
                            }
                        }
                        cases += 1;
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failed checks over {cases} following cases (REQ-CAM-007):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// ------------------------------------------------------------ REQ-CAM-004

/// The Cabinet camera for `params` at `aspect` (a rig on Cabinet given the
/// parameters and run past any blend).
fn cabinet_camera(f: &MachineFrame, params: CabinetCameraParams, aspect: f32) -> PbrCamera {
    let mut rig = CameraRig::new(copy_frame(f), CameraPreset::Cabinet, aspect);
    assert_eq!(rig.preset(), CameraPreset::Cabinet);
    rig.set_cabinet(params);
    let none: [BallState; 0] = [];
    rig.update(0, &none);
    advance(&mut rig, 0, 1000, 10, &none);
    assert!(!rig.in_transition());
    rig.camera()
}

/// Screen coordinates proportional to pixels (x scaled by the aspect so a
/// unit is the same length on both axes).
fn px(cam: &PbrCamera, p: [f64; 3]) -> [f64; 2] {
    let n = ndc(cam, p).expect("point in front of the Cabinet eye");
    [n[0] * f64::from(cam.aspect), n[1]]
}

/// REQ-CAM-004: the Cabinet flat-monitor preset on the four tables at the
/// five aspects and four rotations: the plan is inside with the 2 % margin,
/// undistorted (an axis-aligned rectangle with the plan's side ratio within
/// 1e-3), its long side vertical at Deg0 / Deg180 and horizontal at Deg90 /
/// Deg270; a point 0.1 m above the plane is displaced away from the eye's
/// foot (parallax); the preset is not in the desktop cycle.
#[test]
fn req_cam_004_cabinet_flat_monitor() {
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Cabinet));
    let rots = [
        ScreenRotation::Deg0,
        ScreenRotation::Deg90,
        ScreenRotation::Deg180,
        ScreenRotation::Deg270,
    ];
    for t in TABLES {
        let f = table_frame(t);
        let (lo, hi) = plan64(&f);
        let (w, l) = (hi[0] - lo[0], hi[1] - lo[1]);
        let eye = CabinetCameraParams::default().eye_table_m;
        for (an, a) in ASPECTS {
            for rot in rots {
                let what = format!("{t} Cabinet {an} {rot:?}");
                let cam = cabinet_camera(
                    &f,
                    CabinetCameraParams {
                        eye_table_m: eye,
                        rotation: rot,
                    },
                    a,
                );
                assert!(camera_finite(&cam), "{what}");
                assert_inside(&cam, &whole_playfield(&f), &what);
                let c00 = px(&cam, room(&f, [lo[0], lo[1], 0.0]));
                let c10 = px(&cam, room(&f, [hi[0], lo[1], 0.0]));
                let c01 = px(&cam, room(&f, [lo[0], hi[1], 0.0]));
                let c11 = px(&cam, room(&f, [hi[0], hi[1], 0.0]));
                let e = |a: [f64; 2], b: [f64; 2]| [b[0] - a[0], b[1] - a[1]];
                let len = |v: [f64; 2]| (v[0] * v[0] + v[1] * v[1]).sqrt();
                let (ex, ey) = (e(c00, c10), e(c00, c01));
                let (ex2, ey2) = (e(c01, c11), e(c10, c11));
                for (n, v) in [
                    ("x edge", ex),
                    ("y edge", ey),
                    ("x edge 2", ex2),
                    ("y edge 2", ey2),
                ] {
                    let minor = v[0].abs().min(v[1].abs());
                    assert!(
                        minor <= 1e-3 * len(v),
                        "{what}: projected plan {n} {v:?} not aligned to the screen axes"
                    );
                }
                assert!(
                    len(e(ex, ex2)) <= 1e-3 * len(ex) && len(e(ey, ey2)) <= 1e-3 * len(ey),
                    "{what}: projected plan is not a rectangle: {c00:?} {c10:?} {c01:?} {c11:?}"
                );
                let ratio = len(ey) / len(ex);
                assert!(
                    (ratio / (l / w) - 1.0).abs() <= 1e-3,
                    "{what}: projected side ratio {ratio} != plan ratio {}",
                    l / w
                );
                let long_vertical = ey[1].abs() > ey[0].abs();
                match rot {
                    ScreenRotation::Deg0 | ScreenRotation::Deg180 => assert!(
                        long_vertical,
                        "{what}: the plan's long side is not vertical ({ey:?})"
                    ),
                    ScreenRotation::Deg90 | ScreenRotation::Deg270 => assert!(
                        !long_vertical,
                        "{what}: the plan's long side is not horizontal ({ey:?})"
                    ),
                }

                // Parallax: a ball 0.1 m above a plan point is displaced on
                // the screen away from the eye's foot.
                let foot = px(&cam, room(&f, [f64::from(eye[0]), f64::from(eye[1]), 0.0]));
                for b in ball_grid(&f) {
                    let (bx, by) = (f64::from(b.position_m[0]), f64::from(b.position_m[1]));
                    let on = px(&cam, room(&f, [bx, by, 0.0]));
                    let up = px(&cam, room(&f, [bx, by, 0.1]));
                    let d = e(on, up);
                    let r = e(foot, on);
                    if len(r) < 1e-6 {
                        continue;
                    }
                    assert!(
                        len(d) > 1e-6,
                        "{what}: no parallax for a ball above ({bx}, {by})"
                    );
                    let cos = (d[0] * r[0] + d[1] * r[1]) / (len(d) * len(r));
                    assert!(
                        cos > 0.999,
                        "{what}: parallax at ({bx}, {by}) is not radially away from the eye's foot \
                         (displacement {d:?}, radial {r:?}, cos {cos})"
                    );
                }
            }
        }
    }
}

/// REQ-CAM-004 / R11: a non-finite eye point or one on or below the
/// playfield never panics and gives a finite camera.
#[test]
fn req_cam_004_cabinet_bad_eye_is_finite() {
    let f = greybox_frame();
    let bad = [
        [f32::NAN, 0.3, 0.8],
        [0.25, f32::INFINITY, 0.8],
        [0.25, 0.3, f32::NEG_INFINITY],
        [0.25, 0.3, f32::NAN],
        [0.25, 0.3, 0.0],
        [0.25, 0.3, -0.5],
        [1e30, -1e30, 1e30],
    ];
    for eye in bad {
        for rot in [ScreenRotation::Deg0, ScreenRotation::Deg90] {
            for (an, a) in ASPECTS {
                let cam = cabinet_camera(
                    &f,
                    CabinetCameraParams {
                        eye_table_m: eye,
                        rotation: rot,
                    },
                    a,
                );
                assert!(camera_finite(&cam), "eye {eye:?} {rot:?} {an}: {cam:?}");
                assert!(cam.near > 0.0 && cam.far > cam.near, "eye {eye:?}: {cam:?}");
            }
        }
    }
    let s = CameraRig::static_camera(&f, CameraPreset::Cabinet, 16.0 / 9.0);
    assert!(camera_finite(&s));
}

// ------------------------------------------------------------ property 7a

/// A machine frame for a random plan and pitch.
fn random_frame(x0: f32, y0: f32, w: f32, l: f32, pitch: f32) -> MachineFrame {
    MachineFrame::from_table(([x0, y0], [x0 + w, y0 + l]), pitch, &cabinet())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// REQ-CAM-007 property: for random aspects (0.3..4.0), plan sizes
    /// (w 0.2..1.0 m, l 0.4..2.0 m) and pitches (−45..45°), every static
    /// desktop preset keeps its keep-set inside with the 2 % margin and the
    /// camera is finite.
    #[test]
    fn req_cam_007_prop_static_presets_keep_in_frame(
        aspect in 0.3f32..4.0,
        w in 0.2f32..1.0,
        l in 0.4f32..2.0,
        pitch in -45.0f32..45.0,
        x0 in -0.5f32..0.5,
        y0 in -0.5f32..0.5,
    ) {
        let f = random_frame(x0, y0, w, l, pitch);
        for p in ORDER.iter().copied().filter(|p| !p.is_following()) {
            let cam = CameraRig::static_camera(&f, p, aspect);
            prop_assert!(camera_finite(&cam), "{:?}: {:?}", p, cam);
            for (i, q) in keep_set(&f, p, None).iter().enumerate() {
                let c = clip(&cam, *q);
                prop_assert!(
                    c[3] > 0.0 && (c[0] / c[3]).abs() <= KEEP && (c[1] / c[3]).abs() <= KEEP,
                    "{:?} aspect {} plan {}x{} pitch {}: point {} {:?} clip {:?}",
                    p, aspect, w, l, pitch, i, q, c
                );
            }
        }
    }
}

// ------------------------------------------- REQ-CAM-001 / REQ-VIEW-001 (#114)

/// The presets whose keep-set holds playfield, flipper-zone or follow
/// points: every desktop preset except Full Machine and Backbox Showcase
/// (#114 fix 1 rule).
const RIM_RULE: [CameraPreset; 10] = [
    CameraPreset::Standard,
    CameraPreset::StandardLow,
    CameraPreset::HighOverhead,
    CameraPreset::TopDown,
    CameraPreset::ClosePlayfield,
    CameraPreset::FlipperZone,
    CameraPreset::FollowClose,
    CameraPreset::FollowWide,
    CameraPreset::LeftThreeQuarter,
    CameraPreset::RightThreeQuarter,
];

/// The room-frame `(y, z)` of the lockdown bar's rear top edge (a line
/// along room x), from the cabinet geometry alone: the body's front face is
/// `mount.inset` in front of the playfield's front edge (room y = 0) and
/// the playfield's front edge is at its mount height, room z = 0.80 m
/// (docs/DECISIONS.md "#114 KP-033 — Cabinet frame → room transform"); the
/// bar is `lockdown_bar.depth` deep and its top is at
/// `lockdown_bar_top_height_mm`.
fn rim_yz(cab: &pin_core::schema::cabinet::CabinetGeometry) -> [f64; 2] {
    let mm = 0.001;
    let inset = f64::from(cab.mount.inset);
    let front_edge = cab.floor_height_mm(
        f64::from(cab.mount.offset_x),
        inset,
        f64::from(cab.mount.height),
    );
    [
        (f64::from(cab.body.lockdown_bar.depth) - inset) * mm,
        0.80 + (cab.lockdown_bar_top_height_mm() - front_edge) * mm,
    ]
}

/// How far (m) the segment from `eye` to `p` passes above the rim line at
/// the rim's y (positive: above, the point is not hidden by the bar); `None`
/// when the segment does not cross the rim's plane (the eye is behind it).
fn rim_clearance(eye: [f64; 3], p: [f64; 3], rim: [f64; 2]) -> Option<f64> {
    if !(eye[1] < rim[0] && p[1] > rim[0]) {
        return None;
    }
    let s = (rim[0] - eye[1]) / (p[1] - eye[1]);
    Some(eye[2] + s * (p[2] - eye[2]) - rim[1])
}

/// REQ-CAM-001 / REQ-VIEW-001 / REQ-CAB-001 (#114 fix 1): with the cabinet
/// drawn, every preset that shows the playfield sees it over the lockdown
/// bar. On the four shipped tables in each of the three cabinet presets at
/// the five aspects, for every preset of [`RIM_RULE`], the nearest
/// keep-set playfield point at table y ≥ front edge + 0.10 L (the plan line
/// at 0.10 L, or the near edge of the follow ring / strip when it is
/// higher) and the tracked ball (Flipper Zone, Follow Close, Follow Wide,
/// settled on balls from 0.10 L up the table) lie on a segment to the eye
/// that passes above the bar's rear top edge.
#[test]
fn req_cam_001_playfield_not_hidden_by_lockdown_bar() {
    use pin_core::schema::cabinet::{CabinetGeometry, preset_ids};
    let mut failures: Vec<String> = Vec::new();
    let mut cases = 0usize;
    let mut worst = [f64::INFINITY; RIM_RULE.len()];
    for id in preset_ids() {
        let cab = CabinetGeometry::preset(id).expect("cabinet preset");
        let rim = rim_yz(&cab);
        for t in TABLES {
            let (plan, pitch) = table_plan(t);
            let f = MachineFrame::from_table(plan, pitch, &cab);
            let (lo, hi) = plan64(&f);
            let l = hi[1] - lo[1];
            let cx = 0.5 * (lo[0] + hi[0]);
            let y_rule = lo[1] + 0.10 * l;
            for (an, a) in ASPECTS {
                for (pi, p) in RIM_RULE.iter().copied().enumerate() {
                    // (camera, the checked points, a label)
                    let mut runs: Vec<(PbrCamera, Vec<[f64; 3]>, String)> = Vec::new();
                    if p.is_following() {
                        for fy in [0.10, 0.15, 0.20, 0.30, 0.50, 0.80] {
                            for fx in [0.25, 0.50, 0.75] {
                                let bx = lo[0] + fx * (hi[0] - lo[0]);
                                let by = lo[1] + fy * l;
                                let ball = ball_at(bx as f32, by as f32);
                                let (rig, _) = settled(&f, p, a, &ball);
                                let near = match p {
                                    CameraPreset::FlipperZone => y_rule,
                                    CameraPreset::FollowClose => (by - 0.300).max(y_rule),
                                    _ => (by - l / 4.0).min(hi[1] - l / 2.0).max(lo[1]).max(y_rule),
                                };
                                runs.push((
                                    rig.camera(),
                                    vec![room(&f, [cx, near, 0.0]), ball_room(&f, &ball)],
                                    format!("ball ({fx}, {fy})"),
                                ));
                            }
                        }
                    } else {
                        runs.push((
                            CameraRig::static_camera(&f, p, a),
                            vec![room(&f, [cx, y_rule, 0.0])],
                            String::new(),
                        ));
                    }
                    for (cam, pts, label) in runs {
                        cases += 1;
                        let eye = p64(cam.eye);
                        for q in pts {
                            if let Some(c) = rim_clearance(eye, q, rim) {
                                worst[pi] = worst[pi].min(c);
                                if c <= 0.0 {
                                    failures.push(format!(
                                        "{id} {t} {an} {p:?} {label}: point {q:.3?} hidden by the \
                                         lockdown bar (segment {:.1} mm below its rear top edge; \
                                         eye {eye:.3?})",
                                        -c * 1000.0
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {cases} cases see the playfield through the lockdown bar \
         (REQ-CAM-001, #114 fix 1):\n{}",
        failures.len(),
        failures.join("\n")
    );
    for (p, w) in RIM_RULE.iter().zip(worst) {
        eprintln!(
            "lockdown-bar rule: {p:?} worst clearance {:.1} mm",
            w * 1000.0
        );
    }
}
