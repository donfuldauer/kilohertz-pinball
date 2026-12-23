//! #539 KP-242 Independent Tester spec tests: the true-scale Cabinet camera
//! (requirement 5) and the camera-cycle part of the default rule
//! (requirement 7).
//!
//! Everything is analytic: playfield-plane points (table frame, `z = 0`) are
//! moved to the room frame with the public `MachineFrame::room_from_table`
//! and projected through `CameraRig::camera().view_proj()` in `f64`. The
//! expected NDC of a plane point `P` is the brief's
//! `(2 dot(P - C, right) / (aspect H), 2 dot(P - C, up) / H)` with `C` the
//! plan centre and `(right, up)` the rotation's table-frame axes, NDC x
//! negated when mirrored. Screen metres are `NDC x * aspect H / 2` and
//! `NDC y * H / 2`.
//!
//! GPU-free, no sleeping, no wall-clock assertions (R5, R6).
#![allow(clippy::needless_range_loop)]

use pin_app::orchestrator::{
    CabinetCameraParams, CabinetPanel, CameraPreset, CameraRig, MachineFrame, ScreenRotation,
};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_render::pbr::math::PbrCamera;
use proptest::prelude::*;

type Mat4 = [[f32; 4]; 4];

/// A synthetic plan: 0.52 m x 1.07 m, offset from the origin so the plan
/// centre is not the frame origin, at a 6.5 degree pitch.
const PLAN: ([f32; 2], [f32; 2]) = ([0.02, 0.03], [0.54, 1.10]);
const PITCH_DEG: f32 = 6.5;

/// The acceptance panel: a 4K panel 0.9519 m x 0.5354 m.
const LANDSCAPE: CabinetPanel = CabinetPanel {
    width_m: 0.9519,
    height_m: 0.5354,
};
const LANDSCAPE_ASPECT: f32 = 3840.0 / 2160.0;
const PORTRAIT: CabinetPanel = CabinetPanel {
    width_m: 0.5354,
    height_m: 0.9519,
};
const PORTRAIT_ASPECT: f32 = 2160.0 / 3840.0;

const ROTATIONS: [ScreenRotation; 4] = [
    ScreenRotation::Deg0,
    ScreenRotation::Deg90,
    ScreenRotation::Deg180,
    ScreenRotation::Deg270,
];

/// 1 % of the 0.500 m test distance.
const SCALE_TOL: f64 = 0.01;

fn frame() -> MachineFrame {
    let cab = CabinetGeometry::default_preset().expect("default cabinet preset");
    MachineFrame::from_table(PLAN, PITCH_DEG, &cab)
}

fn centre() -> [f64; 2] {
    [
        0.5 * f64::from(PLAN.0[0] + PLAN.1[0]),
        0.5 * f64::from(PLAN.0[1] + PLAN.1[1]),
    ]
}

/// The brief's screen axes in the table frame (right, up).
fn axes(r: ScreenRotation) -> ([f64; 2], [f64; 2]) {
    match r {
        ScreenRotation::Deg0 => ([1.0, 0.0], [0.0, 1.0]),
        ScreenRotation::Deg90 => ([0.0, 1.0], [-1.0, 0.0]),
        ScreenRotation::Deg180 => ([-1.0, 0.0], [0.0, -1.0]),
        ScreenRotation::Deg270 => ([0.0, -1.0], [1.0, 0.0]),
    }
}

/// Four eye points: the default, centred and higher, off to the side, near
/// the front edge.
fn eyes() -> [[f32; 3]; 4] {
    let c = centre();
    let (cx, cy) = (c[0] as f32, c[1] as f32);
    [
        CabinetCameraParams::default().eye_table_m,
        [cx, cy, 1.4],
        [cx + 0.7, cy - 0.1, 0.8],
        [cx, PLAN.0[1] + 0.05, 0.5],
    ]
}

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

/// NDC of a table-frame point.
fn ndc(f: &MachineFrame, cam: &PbrCamera, p: [f64; 3]) -> [f64; 2] {
    let r = apply(&f.room_from_table, p);
    let c = apply(&cam.view_proj(), [r[0], r[1], r[2]]);
    assert!(c[3] > 0.0, "point {p:?} behind the camera (w {})", c[3]);
    [c[0] / c[3], c[1] / c[3]]
}

#[derive(Clone, Copy)]
struct Setup {
    rotation: ScreenRotation,
    eye: [f32; 3],
    mirror: bool,
    panel: Option<CabinetPanel>,
    aspect: f32,
}

fn rig(f: &MachineFrame, s: &Setup) -> CameraRig {
    let mut rig = CameraRig::new(*f, CameraPreset::Cabinet, s.aspect);
    rig.set_cabinet(CabinetCameraParams {
        eye_table_m: s.eye,
        rotation: s.rotation,
    });
    rig.set_cabinet_panel(s.panel);
    rig.set_cabinet_mirror(s.mirror);
    rig
}

/// Plane point at `C + a * right + b * up`.
fn plane_pt(rot: ScreenRotation, a: f64, b: f64) -> [f64; 3] {
    let c = centre();
    let (r, u) = axes(rot);
    [c[0] + a * r[0] + b * u[0], c[1] + a * r[1] + b * u[1], 0.0]
}

/// Screen metres of an NDC point on a panel of height `h` at `aspect`.
fn metres(n: [f64; 2], aspect: f32, h: f64) -> [f64; 2] {
    [n[0] * f64::from(aspect) * h / 2.0, n[1] * h / 2.0]
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// The true-scale checks of one setup (requirement 5).
fn check_true_scale(f: &MachineFrame, s: &Setup, ctx: &str) {
    let panel = s.panel.expect("panel");
    let h = f64::from(panel.height_m);
    let cam = rig(f, s).camera();
    let sign = if s.mirror { -1.0 } else { 1.0 };
    // The plan centre at the screen centre.
    let n0 = ndc(f, &cam, plane_pt(s.rotation, 0.0, 0.0));
    assert!(
        n0[0].abs() < 1e-3 && n0[1].abs() < 1e-3,
        "{ctx}: centre {n0:?}"
    );
    // Point pairs 0.500 m apart along right, up and the diagonal.
    let d = std::f64::consts::FRAC_1_SQRT_2 * 0.25;
    for (name, (a0, b0), (a1, b1)) in [
        ("right", (-0.25, 0.0), (0.25, 0.0)),
        ("up", (0.0, -0.25), (0.0, 0.25)),
        ("diagonal", (-d, -d), (d, d)),
        ("anti-diagonal", (-d, d), (d, -d)),
    ] {
        let p = ndc(f, &cam, plane_pt(s.rotation, a0, b0));
        let q = ndc(f, &cam, plane_pt(s.rotation, a1, b1));
        let (mp, mq) = (metres(p, s.aspect, h), metres(q, s.aspect, h));
        let l = dist(mp, mq);
        assert!(
            (l - 0.5).abs() <= 0.5 * SCALE_TOL,
            "{ctx}: {name}: {l:.5} m on screen for 0.500 m"
        );
        // Each point where the analytic projection puts it (direction and
        // mirror included): within 1 % of the 0.25 m offset.
        for (m, (a, b)) in [(mp, (a0, b0)), (mq, (a1, b1))] {
            let want = [sign * a, b];
            assert!(
                dist(m, want) <= 0.25 * SCALE_TOL,
                "{ctx}: {name}: point at {m:?} m, want {want:?}"
            );
        }
    }
}

/// Requirement 5 / acceptance: a 4K landscape panel of 0.9519 m x 0.5354 m
/// shows the playfield at 1:1 within 1 % for all rotations, four eye points
/// and both mirror settings; the plan centre maps to NDC (0, 0).
#[test]
fn req5_true_scale_landscape_4k() {
    let f = frame();
    for rotation in ROTATIONS {
        for eye in eyes() {
            for mirror in [false, true] {
                let s = Setup {
                    rotation,
                    eye,
                    mirror,
                    panel: Some(LANDSCAPE),
                    aspect: LANDSCAPE_ASPECT,
                };
                check_true_scale(&f, &s, &format!("{rotation:?} eye {eye:?} mirror {mirror}"));
            }
        }
    }
}

/// Requirement 5 / acceptance example: 0.500 m along the screen's right
/// axis is 2017.0 px on a 3840 px wide, 0.9519 m wide panel (within 1 %).
#[test]
fn req5_acceptance_example_pixels() {
    let f = frame();
    for rotation in ROTATIONS {
        let s = Setup {
            rotation,
            eye: CabinetCameraParams::default().eye_table_m,
            mirror: false,
            panel: Some(LANDSCAPE),
            aspect: LANDSCAPE_ASPECT,
        };
        let cam = rig(&f, &s).camera();
        let p = ndc(&f, &cam, plane_pt(rotation, -0.25, 0.0));
        let q = ndc(&f, &cam, plane_pt(rotation, 0.25, 0.0));
        let px = (q[0] - p[0]) * 3840.0 / 2.0;
        assert!(
            (px - 2017.0).abs() <= 2017.0 * SCALE_TOL,
            "{rotation:?}: {px:.1} px"
        );
        assert!(
            (q[1] - p[1]).abs() * 2160.0 / 2.0 < 2.0,
            "{rotation:?}: tilt"
        );
    }
}

/// Requirement 5: a portrait panel (0.5354 m x 0.9519 m at 2160/3840) gives
/// the same results.
#[test]
fn req5_true_scale_portrait_panel() {
    let f = frame();
    for rotation in ROTATIONS {
        for eye in eyes() {
            for mirror in [false, true] {
                let s = Setup {
                    rotation,
                    eye,
                    mirror,
                    panel: Some(PORTRAIT),
                    aspect: PORTRAIT_ASPECT,
                };
                check_true_scale(
                    &f,
                    &s,
                    &format!("portrait {rotation:?} eye {eye:?} mirror {mirror}"),
                );
            }
        }
    }
}

/// Requirement 5: a panel smaller than the plan (cropped) and a panel
/// larger than the plan (the plan smaller than the screen) both stay 1:1.
#[test]
fn req5_small_and_large_panels_stay_one_to_one() {
    let f = frame();
    let panels = [
        // Smaller than the 0.52 x 1.07 m plan in both directions.
        (
            CabinetPanel {
                width_m: 0.6,
                height_m: 0.3375,
            },
            16.0f32 / 9.0,
        ),
        // Larger than the plan in both directions.
        (
            CabinetPanel {
                width_m: 2.4,
                height_m: 1.8,
            },
            4.0 / 3.0,
        ),
    ];
    for (panel, aspect) in panels {
        for rotation in ROTATIONS {
            for mirror in [false, true] {
                let s = Setup {
                    rotation,
                    eye: CabinetCameraParams::default().eye_table_m,
                    mirror,
                    panel: Some(panel),
                    aspect,
                };
                check_true_scale(&f, &s, &format!("{panel:?} {rotation:?} mirror {mirror}"));
            }
        }
    }
    // The small panel crops: a plan corner lies outside the window; the
    // large panel does not: every plan corner is well inside.
    for (panel, aspect, outside) in [
        (panels[0].0, panels[0].1, true),
        (panels[1].0, panels[1].1, false),
    ] {
        let s = Setup {
            rotation: ScreenRotation::Deg0,
            eye: CabinetCameraParams::default().eye_table_m,
            mirror: false,
            panel: Some(panel),
            aspect,
        };
        let cam = rig(&f, &s).camera();
        let max = [
            [PLAN.0[0], PLAN.0[1]],
            [PLAN.1[0], PLAN.0[1]],
            [PLAN.0[0], PLAN.1[1]],
            [PLAN.1[0], PLAN.1[1]],
        ]
        .iter()
        .map(|c| {
            let n = ndc(&f, &cam, [f64::from(c[0]), f64::from(c[1]), 0.0]);
            n[0].abs().max(n[1].abs())
        })
        .fold(0.0f64, f64::max);
        assert_eq!(
            max > 1.0,
            outside,
            "{panel:?}: max |NDC| of plan corners {max}"
        );
    }
}

/// Requirement 5 (negative control): the 1 % tolerance catches a 5 % scale
/// error. A panel 5 % taller than it really is (what an implementation using
/// the wrong height would show) fails the true-scale check.
#[test]
fn req5_negative_control_five_percent_scale_error_is_caught() {
    let f = frame();
    let wrong = CabinetPanel {
        width_m: LANDSCAPE.width_m * 1.05,
        height_m: LANDSCAPE.height_m * 1.05,
    };
    let s = Setup {
        rotation: ScreenRotation::Deg0,
        eye: CabinetCameraParams::default().eye_table_m,
        mirror: false,
        panel: Some(wrong),
        aspect: LANDSCAPE_ASPECT,
    };
    let cam = rig(&f, &s).camera();
    // Measured against the real panel's height: 5 % off.
    let h = f64::from(LANDSCAPE.height_m);
    let p = metres(
        ndc(&f, &cam, plane_pt(ScreenRotation::Deg0, -0.25, 0.0)),
        LANDSCAPE_ASPECT,
        h,
    );
    let q = metres(
        ndc(&f, &cam, plane_pt(ScreenRotation::Deg0, 0.25, 0.0)),
        LANDSCAPE_ASPECT,
        h,
    );
    let l = dist(p, q);
    assert!(
        (l - 0.5).abs() > 0.5 * SCALE_TOL,
        "a 5 % panel error must be visible: {l:.5} m"
    );
    // And the panel actually changes the projection (it is not ignored).
    let right = rig(
        &f,
        &Setup {
            panel: Some(LANDSCAPE),
            ..s
        },
    )
    .camera();
    let n_wrong = ndc(&f, &cam, plane_pt(ScreenRotation::Deg0, 0.25, 0.0));
    let n_right = ndc(&f, &right, plane_pt(ScreenRotation::Deg0, 0.25, 0.0));
    assert!((n_wrong[0] - n_right[0]).abs() > 1e-3);
}

/// Requirement 5: mirroring negates NDC x of every point (plane and above
/// the plane) and keeps y.
#[test]
fn req5_mirror_negates_ndc_x() {
    let f = frame();
    for (panel, aspect) in [(LANDSCAPE, LANDSCAPE_ASPECT), (PORTRAIT, PORTRAIT_ASPECT)] {
        for rotation in ROTATIONS {
            for eye in eyes() {
                let base = Setup {
                    rotation,
                    eye,
                    mirror: false,
                    panel: Some(panel),
                    aspect,
                };
                let plain = rig(&f, &base).camera();
                let m = rig(
                    &f,
                    &Setup {
                        mirror: true,
                        ..base
                    },
                );
                assert!(m.cabinet_mirror());
                let mirrored = m.camera();
                for p in [
                    plane_pt(rotation, 0.1, 0.2),
                    plane_pt(rotation, -0.21, 0.05),
                    [0.1, 0.9, 0.0],
                    [0.3, 0.4, 0.05],
                    [0.45, 0.2, 0.03],
                ] {
                    let a = ndc(&f, &plain, p);
                    let b = ndc(&f, &mirrored, p);
                    assert!(
                        (a[0] + b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5,
                        "{rotation:?} eye {eye:?} {p:?}: {a:?} vs mirrored {b:?}"
                    );
                }
            }
        }
    }
    // Without a panel (fit-to-frame) the mirror applies too.
    let base = Setup {
        rotation: ScreenRotation::Deg90,
        eye: CabinetCameraParams::default().eye_table_m,
        mirror: false,
        panel: None,
        aspect: 16.0 / 9.0,
    };
    let a = ndc(&f, &rig(&f, &base).camera(), [0.3, 0.9, 0.0]);
    let b = ndc(
        &f,
        &rig(
            &f,
            &Setup {
                mirror: true,
                ..base
            },
        )
        .camera(),
        [0.3, 0.9, 0.0],
    );
    assert!((a[0] + b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5);
    assert!(a[0].abs() > 1e-3, "the test point is off the centre line");
}

/// Requirement 5: the eye changes the NDC of a point above the plane (the
/// parallax) and never the NDC of plane points.
#[test]
fn req5_eye_changes_only_parallax() {
    let f = frame();
    for (panel, aspect) in [(LANDSCAPE, LANDSCAPE_ASPECT), (PORTRAIT, PORTRAIT_ASPECT)] {
        for rotation in ROTATIONS {
            let cams: Vec<PbrCamera> = eyes()
                .iter()
                .map(|&eye| {
                    rig(
                        &f,
                        &Setup {
                            rotation,
                            eye,
                            mirror: false,
                            panel: Some(panel),
                            aspect,
                        },
                    )
                    .camera()
                })
                .collect();
            let c = centre();
            for p in [
                [c[0], c[1], 0.0],
                [0.1, 0.2, 0.0],
                [0.5, 1.0, 0.0],
                [0.3, 0.7, 0.0],
            ] {
                let n0 = ndc(&f, &cams[0], p);
                for cam in &cams[1..] {
                    let n = ndc(&f, cam, p);
                    assert!(
                        (n[0] - n0[0]).abs() < 1e-4 && (n[1] - n0[1]).abs() < 1e-4,
                        "{rotation:?}: plane point {p:?} moved with the eye: {n0:?} vs {n:?}"
                    );
                }
            }
            let ball = [c[0] + 0.05, c[1] + 0.1, 0.05];
            let n0 = ndc(&f, &cams[0], ball);
            for cam in &cams[1..] {
                let n = ndc(&f, cam, ball);
                assert!(
                    (n[0] - n0[0]).abs().max((n[1] - n0[1]).abs()) > 1e-3,
                    "{rotation:?}: no parallax for a point above the plane: {n0:?} vs {n:?}"
                );
            }
        }
    }
}

fn cams_equal(a: &PbrCamera, b: &PbrCamera) -> bool {
    a.view_proj() == b.view_proj()
        && a.view == b.view
        && a.proj == b.proj
        && a.fov_y == b.fov_y
        && a.aspect == b.aspect
        && a.near == b.near
}

/// Requirement 5: `set_cabinet_panel(None)` gives a camera equal to one
/// never given a panel (the fit-to-frame pose), and the getter reports the
/// panel.
#[test]
fn req5_no_panel_is_fit_to_frame() {
    let f = frame();
    for rotation in ROTATIONS {
        for eye in eyes() {
            for aspect in [16.0f32 / 9.0, 9.0 / 16.0, 4.0 / 3.0] {
                let mut never = CameraRig::new(f, CameraPreset::Cabinet, aspect);
                never.set_cabinet(CabinetCameraParams {
                    eye_table_m: eye,
                    rotation,
                });
                assert_eq!(never.cabinet_panel(), None);
                assert!(!never.cabinet_mirror());
                let mut cleared = CameraRig::new(f, CameraPreset::Cabinet, aspect);
                cleared.set_cabinet(CabinetCameraParams {
                    eye_table_m: eye,
                    rotation,
                });
                cleared.set_cabinet_panel(Some(LANDSCAPE));
                assert_eq!(cleared.cabinet_panel(), Some(LANDSCAPE));
                let with_panel = cleared.camera();
                cleared.set_cabinet_panel(None);
                assert_eq!(cleared.cabinet_panel(), None);
                assert!(
                    cams_equal(&never.camera(), &cleared.camera()),
                    "{rotation:?} eye {eye:?}"
                );
                // The panel did change the camera (fit-to-frame is not
                // true scale for this plan).
                assert!(!cams_equal(&with_panel, &never.camera()));
            }
        }
    }
}

/// A bad calibration must preserve the same fitted view as no calibration.
#[test]
fn req5_invalid_panel_falls_back_to_fit() {
    let f = frame();
    let base = Setup {
        rotation: ScreenRotation::Deg90,
        eye: [0.35, -0.3, 0.9],
        mirror: true,
        panel: None,
        aspect: LANDSCAPE_ASPECT,
    };
    let fitted = rig(&f, &base).camera();
    for bad in [0.0, -0.5, f32::INFINITY, f32::NAN] {
        for (width_m, height_m) in [(bad, 0.5354), (0.9519, bad)] {
            let mut calibrated = rig(&f, &base);
            calibrated.set_cabinet_panel(Some(LANDSCAPE));
            assert!(!cams_equal(&calibrated.camera(), &fitted));
            calibrated.set_cabinet_panel(Some(CabinetPanel { width_m, height_m }));
            assert!(
                cams_equal(&calibrated.camera(), &fitted),
                "{width_m} × {height_m}"
            );
        }
    }
}

proptest! {
    /// Changing the eye and the physical size must preserve scale, including
    /// equal cropping at opposite edges when the plan extends off the panel.
    #[test]
    fn req5_finite_eye_and_panel_preserve_plane_scale(
        x in -0.5f32..1.0, y in -0.8f32..1.5, z in 0.25f32..2.0,
        height_m in 0.30f32..1.8, portrait in any::<bool>(),
        turn in 0usize..4, mirror in any::<bool>(),
    ) {
        let aspect = if portrait { PORTRAIT_ASPECT } else { LANDSCAPE_ASPECT };
        let s = Setup {
            rotation: ROTATIONS[turn],
            eye: [x, y, z],
            mirror,
            panel: Some(CabinetPanel { width_m: aspect * height_m, height_m }),
            aspect,
        };
        let f = frame();
        check_true_scale(&f, &s, "variable physical size");
        let cam = rig(&f, &s).camera();
        prop_assert!(cam.view_proj().iter().flatten().all(|v| v.is_finite()));
        let lo = ndc(&f, &cam, [f64::from(PLAN.0[0]), f64::from(PLAN.0[1]), 0.0]);
        let hi = ndc(&f, &cam, [f64::from(PLAN.1[0]), f64::from(PLAN.1[1]), 0.0]);
        prop_assert!((lo[0] + hi[0]).abs() < 1e-3);
        prop_assert!((lo[1] + hi[1]).abs() < 1e-3);
    }
}

/// Requirement 7 (camera cycle part): Cabinet is not in the desktop camera
/// cycle.
#[test]
fn req7_cabinet_not_in_desktop_cycle() {
    assert_eq!(CameraPreset::DESKTOP.len(), 12);
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Cabinet));
    assert!(!CameraPreset::DESKTOP.contains(&CameraPreset::Custom));
    for (i, preset) in CameraPreset::DESKTOP.iter().enumerate() {
        assert!(!CameraPreset::DESKTOP[..i].contains(preset), "{preset:?}");
    }
}
