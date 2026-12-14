//! KP-020 / #100 Independent Tester: preset transitions (REQ-CAM-006), the
//! Custom preset (REQ-CAM-003) and robustness of the rig under random call
//! sequences (docs/SPEC.md §7.2).
//!
//! Black-box and GPU-free; simulated (tick) time only.
#![allow(clippy::needless_range_loop)]

#[path = "camera_spec_common.rs"]
mod common;

use common::*;
use pin_app::orchestrator::{
    CabinetCameraParams, CameraPreset, CameraRig, CustomCameraParams, MachineFrame, ScreenRotation,
};
use pin_core::snapshot::BallState;
use pin_render::pbr::math::PbrCamera;
use proptest::prelude::*;

const ASPECT: f32 = 16.0 / 9.0;

/// The ball held during the transition tests (plan centre).
fn centre_ball(f: &MachineFrame) -> BallState {
    let (lo, hi) = f.plan;
    ball_at((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0)
}

/// A rig on Standard, latched and run 3000 ms with the centre ball held
/// (any background following has settled); returns it and the tick.
fn on_standard(f: &MachineFrame) -> (CameraRig, u64) {
    let mut rig = CameraRig::new(copy_frame(f), CameraPreset::Standard, ASPECT);
    let b = [centre_ball(f)];
    rig.update(0, &b);
    advance(&mut rig, 0, 3000, 1, &b);
    (rig, 3000)
}

/// REQ-CAM-006: the transition lasts at most 300 ms and has a usable
/// length; the margin constant is at least 2 % (REQ-CAM-007).
#[test]
fn req_cam_006_constants() {
    let t = CameraRig::TRANSITION_MS;
    assert!(t <= 300, "TRANSITION_MS {t} > 300");
    assert!(t >= 1, "TRANSITION_MS {t}: a 0 ms transition is a jump");
    let m = CameraRig::MARGIN;
    assert!(m >= 0.02, "MARGIN {m} < 0.02");
}

/// REQ-CAM-006 / issue acceptance criterion 3: from Standard to every other
/// desktop preset the blend starts at the current camera, is in transition
/// for exactly `TRANSITION_MS` of tick time (the same at 1, 7 and 16 ms
/// steps), lands bit for bit on the static destination, moves the eye
/// monotonically away from the start with no 60 Hz frame jumping more than
/// 40 % of the eye path.
#[test]
fn req_cam_006_transition_from_standard_to_every_preset() {
    let tr = u64::from(CameraRig::TRANSITION_MS);
    for t in TABLES {
        let f = table_frame(t);
        let ball = [centre_ball(&f)];
        for p in CameraPreset::DESKTOP
            .iter()
            .copied()
            .filter(|p| *p != CameraPreset::Standard)
        {
            let mut finals: Vec<PbrCamera> = Vec::new();
            for step in [1u64, 7, 16] {
                let what = format!("{t} Standard -> {p:?} ({step} ms steps)");
                let (mut rig, t0) = on_standard(&f);
                let before = rig.camera();
                rig.set_preset(p);
                assert_eq!(rig.preset(), p, "{what}");
                let after = rig.camera();
                assert!(
                    cam_diff(&before, &after) <= 1e-6,
                    "{what}: camera jumped at set_preset ({})",
                    cam_diff(&before, &after)
                );
                assert!(
                    rig.in_transition(),
                    "{what}: not in transition after set_preset"
                );
                let start = p64(before.eye);
                let mut path = 0.0f64;
                let mut last_eye = start;
                let mut last_dist = 0.0f64;
                let mut t = t0;
                while t < t0 + tr + 40 {
                    t += step;
                    rig.update(t, &ball);
                    let c = rig.camera();
                    assert!(camera_finite(&c), "{what} t {t}");
                    let elapsed = t - t0;
                    assert_eq!(
                        rig.in_transition(),
                        elapsed < tr,
                        "{what}: in_transition at {elapsed} ms (TRANSITION_MS {tr})"
                    );
                    let e = p64(c.eye);
                    if step == 1 && elapsed <= tr {
                        path += dist(e, last_eye);
                        let d = dist(e, start);
                        assert!(
                            d + 1e-6 >= last_dist,
                            "{what}: eye moved back toward the start at {elapsed} ms ({d} < {last_dist})"
                        );
                        last_dist = d;
                    }
                    last_eye = e;
                }
                if !p.is_following() {
                    let s = CameraRig::static_camera(&f, p, ASPECT);
                    let c = rig.camera();
                    assert!(
                        same_bits(&c, &s),
                        "{what}: end of the blend is not static_camera bit for bit:\n{c:?}\n{s:?}"
                    );
                }
                if step == 1 && path > 1e-6 {
                    // 60 Hz frames: no 16 ms frame moves more than 40 % of the path.
                    let (mut rig2, t0) = on_standard(&f);
                    rig2.set_preset(p);
                    let mut prev = p64(rig2.camera().eye);
                    let mut t = t0;
                    while t < t0 + tr {
                        t += 16;
                        rig2.update(t, &ball);
                        let e = p64(rig2.camera().eye);
                        let j = dist(e, prev);
                        assert!(
                            j <= 0.4 * path + 1e-9,
                            "{what}: a 16 ms frame moved the eye {j} m, > 40 % of the {path} m path"
                        );
                        prev = e;
                    }
                }
                finals.push(rig.camera());
            }
            for c in &finals[1..] {
                let d = cam_diff(&finals[0], c);
                assert!(
                    d <= 1e-4,
                    "{t} Standard -> {p:?}: final camera depends on the step size ({d})"
                );
            }
        }
    }
}

/// REQ-CAM-006: switching again mid-transition starts from the current
/// camera (continuous) and lands on the new destination.
#[test]
fn req_cam_006_switch_mid_transition_is_continuous() {
    let f = greybox_frame();
    let ball = [centre_ball(&f)];
    let tr = u64::from(CameraRig::TRANSITION_MS);
    let pairs = [
        (CameraPreset::TopDown, CameraPreset::FullMachine),
        (
            CameraPreset::LeftThreeQuarter,
            CameraPreset::RightThreeQuarter,
        ),
        (CameraPreset::BackboxShowcase, CameraPreset::ClosePlayfield),
        (CameraPreset::FollowClose, CameraPreset::HighOverhead),
        (CameraPreset::FullMachine, CameraPreset::FollowWide),
    ];
    for (a, b) in pairs {
        let (mut rig, t0) = on_standard(&f);
        rig.set_preset(a);
        let mid = t0 + tr / 2;
        advance(&mut rig, t0, mid, 1, &ball);
        assert!(rig.in_transition());
        let before = rig.camera();
        rig.set_preset(b);
        assert_eq!(rig.preset(), b);
        let after = rig.camera();
        assert!(
            cam_diff(&before, &after) <= 1e-6,
            "{a:?} -> {b:?}: mid-transition switch jumped ({})",
            cam_diff(&before, &after)
        );
        let mut prev = after;
        for t in (mid + 1)..=(mid + tr + 50) {
            rig.update(t, &ball);
            let c = rig.camera();
            assert!(camera_finite(&c));
            // Continuity: 1 ms never jumps a large part of the frame.
            assert!(
                dist(p64(c.eye), p64(prev.eye)) < 0.25,
                "{a:?} -> {b:?}: eye jumped at tick {t}"
            );
            prev = c;
        }
        assert!(!rig.in_transition());
        if !b.is_following() {
            assert!(
                same_bits(&rig.camera(), &CameraRig::static_camera(&f, b, ASPECT)),
                "{a:?} -> {b:?}: did not land on the destination"
            );
        }
    }
}

/// REQ-CAM-006: `set_preset` with the current preset is a no-op (at rest
/// and mid-transition).
#[test]
fn req_cam_006_same_preset_is_noop() {
    let f = greybox_frame();
    let ball = [centre_ball(&f)];
    let (mut rig, t0) = on_standard(&f);
    let c0 = rig.camera();
    rig.set_preset(CameraPreset::Standard);
    assert!(!rig.in_transition());
    assert!(same_bits(&c0, &rig.camera()));
    rig.update(t0 + 16, &ball);
    assert!(same_bits(&c0, &rig.camera()));

    let (mut a, t0) = on_standard(&f);
    let (mut b, _) = on_standard(&f);
    a.set_preset(CameraPreset::TopDown);
    b.set_preset(CameraPreset::TopDown);
    for t in (t0 + 1)..=(t0 + 400) {
        a.update(t, &ball);
        b.update(t, &ball);
        if t == t0 + 100 {
            b.set_preset(CameraPreset::TopDown);
            assert!(b.in_transition());
        }
        assert!(same_bits(&a.camera(), &b.camera()), "tick {t}");
        assert_eq!(a.in_transition(), b.in_transition(), "tick {t}");
    }
}

/// One scripted run of calls and ticks; the camera after each call.
fn scripted_run(f: &MachineFrame) -> Vec<PbrCamera> {
    let grid = ball_grid(f);
    let mut rig = CameraRig::new(copy_frame(f), CameraPreset::Standard, ASPECT);
    let mut out = vec![rig.camera()];
    let mut t = 0u64;
    rig.update(t, &[]);
    for k in 0..400u64 {
        t += if k % 2 == 0 { 16 } else { 17 };
        let balls = [
            grid[(k as usize / 7) % grid.len()],
            grid[(k as usize / 11) % grid.len()],
        ];
        rig.update(t, &balls);
        out.push(rig.camera());
        if k % 23 == 5 {
            let p = CameraPreset::DESKTOP[(k as usize / 23) % 12];
            rig.set_preset(p);
            out.push(rig.camera());
        }
        if k == 150 {
            rig.set_aspect(9.0 / 16.0);
            out.push(rig.camera());
        }
        if k == 250 {
            rig.set_preset(CameraPreset::Custom);
            rig.set_custom(CustomCameraParams::default());
            out.push(rig.camera());
        }
        if k == 320 {
            rig.set_preset(CameraPreset::Cabinet);
            rig.set_cabinet(CabinetCameraParams::default());
            out.push(rig.camera());
        }
    }
    out
}

/// REQ-CAM-006 / issue acceptance criterion 3: the same sequence of calls
/// and ticks gives bit-identical cameras at every step.
#[test]
fn req_cam_006_deterministic_for_a_tick_sequence() {
    let f = greybox_frame();
    let a = scripted_run(&f);
    let b = scripted_run(&f);
    assert_eq!(a.len(), b.len());
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        assert!(camera_finite(x), "step {i}");
        assert!(same_bits(x, y), "step {i}: runs differ\n{x:?}\n{y:?}");
    }
}

/// REQ-CAM-007 / R11: `set_aspect` with a non-finite or non-positive value
/// is treated as 1.0.
#[test]
fn req_cam_007_bad_aspect_is_one() {
    let f = greybox_frame();
    for p in CameraPreset::DESKTOP {
        let mut want = CameraRig::new(copy_frame(&f), p, ASPECT);
        want.set_aspect(1.0);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.5] {
            let mut rig = CameraRig::new(copy_frame(&f), p, ASPECT);
            rig.set_aspect(bad);
            let c = rig.camera();
            assert!(camera_finite(&c), "{p:?} aspect {bad}");
            assert!(
                same_bits(&c, &want.camera()),
                "{p:?}: set_aspect({bad}) is not set_aspect(1.0)"
            );
        }
    }
}

// ------------------------------------------------------------ REQ-CAM-003

/// The Custom camera for `p` (a rig on Custom given the parameters and run
/// past any blend).
fn custom_camera(f: &MachineFrame, p: CustomCameraParams) -> PbrCamera {
    let mut rig = CameraRig::new(copy_frame(f), CameraPreset::Custom, ASPECT);
    assert_eq!(rig.preset(), CameraPreset::Custom);
    rig.set_custom(p);
    rig.update(0, &[]);
    advance(&mut rig, 0, 1000, 10, &[]);
    assert!(!rig.in_transition());
    rig.camera()
}

/// Asserts the Custom camera of the (in-range) parameters `p` matches the
/// REQ-CAM-003 definition.
fn check_custom(f: &MachineFrame, p: CustomCameraParams, what: &str) {
    let c = custom_camera(f, p);
    assert!(camera_finite(&c), "{what}: {c:?}");
    let cx = plan_centre(f)[0];
    let (lo, hi) = plan64(f);
    let front = room(f, [(lo[0] + hi[0]) / 2.0, lo[1], 0.0]);
    let want = [
        cx + f64::from(p.lateral_offset_m),
        front[1] - f64::from(p.distance_m),
        f64::from(p.height_m),
    ];
    let eye = p64(c.eye);
    assert!(
        dist(eye, want) <= 1e-5,
        "{what}: Custom eye {eye:?}, want {want:?} for {p:?}"
    );
    let pr = f64::from(p.pitch_deg).to_radians();
    let fw = [0.0, pr.cos(), -pr.sin()];
    let got = forward(&c);
    assert!(
        norm(sub(got, fw)) <= 1e-5,
        "{what}: Custom forward {got:?}, want {fw:?} for {p:?}"
    );
    assert!(
        (f64::from(c.fov_y) - f64::from(p.fov_deg).to_radians()).abs() <= 1e-6,
        "{what}: Custom fov_y {} != {} rad",
        c.fov_y,
        f64::from(p.fov_deg).to_radians()
    );
}

/// REQ-CAM-003: the default Custom parameters are in range and give the
/// camera the definition requires (eye x = playfield centre + lateral, y =
/// front edge − distance, z = height; forward (0, cos p, −sin p); fov).
#[test]
fn req_cam_003_custom_default_matches_definition() {
    let d = CustomCameraParams::default();
    assert_eq!(d.clamped(), d, "the default Custom parameters are in range");
    for t in TABLES {
        check_custom(&table_frame(t), d, &format!("{t} default"));
    }
}

/// REQ-CAM-003: each parameter is adjustable on its own and changes only
/// what it should (distance → eye y, height → eye z, lateral → eye x, pitch
/// → forward, fov → fov).
#[test]
fn req_cam_003_custom_each_parameter_alone() {
    let f = greybox_frame();
    let d = CustomCameraParams::default();
    let base = custom_camera(&f, d);
    type Edit = fn(&mut CustomCameraParams, f32);
    let edits: [(&str, Edit, f32); 5] = [
        ("distance_m", |p, v| p.distance_m += v, 0.05),
        ("height_m", |p, v| p.height_m += v, 0.05),
        ("pitch_deg", |p, v| p.pitch_deg += v, 2.0),
        ("fov_deg", |p, v| p.fov_deg += v, 2.0),
        ("lateral_offset_m", |p, v| p.lateral_offset_m += v, 0.05),
    ];
    for (name, edit, delta) in edits {
        let mut adjusted = false;
        for sign in [1.0f32, -1.0] {
            let mut p = d;
            edit(&mut p, sign * delta);
            if p.clamped() != p {
                continue;
            }
            adjusted = true;
            check_custom(&f, p, &format!("{name} {}", sign * delta));
            let c = custom_camera(&f, p);
            let (e0, e1) = (p64(base.eye), p64(c.eye));
            let de = sub(e1, e0);
            let dfw = norm(sub(forward(&c), forward(&base)));
            let dfov = f64::from((c.fov_y - base.fov_y).abs());
            let moved = |k: usize| de[k].abs() > 1e-6;
            match name {
                "distance_m" => {
                    assert!(moved(1) && !moved(0) && !moved(2) && dfw < 1e-6 && dfov < 1e-7)
                }
                "height_m" => {
                    assert!(moved(2) && !moved(0) && !moved(1) && dfw < 1e-6 && dfov < 1e-7)
                }
                "lateral_offset_m" => {
                    assert!(moved(0) && !moved(1) && !moved(2) && dfw < 1e-6 && dfov < 1e-7)
                }
                "pitch_deg" => assert!(norm(de) < 1e-6 && dfw > 1e-4 && dfov < 1e-7),
                "fov_deg" => assert!(norm(de) < 1e-6 && dfw < 1e-6 && dfov > 1e-4),
                _ => unreachable!(),
            }
        }
        assert!(
            adjusted,
            "{name} cannot be adjusted by ±{delta} from the default"
        );
    }
}

/// REQ-CAM-003 / R11: out-of-range and non-finite parameters give a finite,
/// clamped camera and never panic; `clamped` is idempotent and the camera
/// of raw parameters is the camera of their clamped form.
#[test]
fn req_cam_003_custom_bad_values_are_clamped() {
    let f = greybox_frame();
    let d = CustomCameraParams::default();
    let bad = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1e30,
        -1e30,
        -5.0,
        0.0,
        1e-30,
    ];
    type Edit = fn(&mut CustomCameraParams, f32);
    let edits: [Edit; 5] = [
        |p, v| p.distance_m = v,
        |p, v| p.height_m = v,
        |p, v| p.pitch_deg = v,
        |p, v| p.fov_deg = v,
        |p, v| p.lateral_offset_m = v,
    ];
    for (k, edit) in edits.iter().enumerate() {
        for v in bad {
            let mut p = d;
            edit(&mut p, v);
            let q = p.clamped();
            assert_eq!(
                q.clamped(),
                q,
                "field {k} value {v}: clamped not idempotent"
            );
            for x in [
                q.distance_m,
                q.height_m,
                q.pitch_deg,
                q.fov_deg,
                q.lateral_offset_m,
            ] {
                assert!(x.is_finite(), "field {k} value {v}: clamped {q:?}");
            }
            let c = custom_camera(&f, p);
            assert!(camera_finite(&c), "field {k} value {v}: {c:?}");
            let cq = custom_camera(&f, q);
            assert!(
                same_bits(&c, &cq),
                "field {k} value {v}: camera of raw params != camera of clamped params"
            );
            check_custom(&f, q, &format!("field {k} value {v} clamped"));
        }
    }
}

/// The rotation part of a view matrix in f64.
fn rot(c: &PbrCamera) -> [[f64; 3]; 3] {
    let mut r = [[0.0f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = f64::from(c.view[j][i]);
        }
    }
    r
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// REQ-CAM-003 property: over the Custom parameter space (including far
    /// out of range) the camera is finite and the view rotation is
    /// orthonormal with determinant 1.
    #[test]
    fn req_cam_003_prop_custom_camera_orthonormal(
        distance_m in -100.0f32..100.0,
        height_m in -100.0f32..100.0,
        pitch_deg in -720.0f32..720.0,
        fov_deg in -360.0f32..360.0,
        lateral_offset_m in -100.0f32..100.0,
    ) {
        let f = greybox_frame();
        let p = CustomCameraParams { distance_m, height_m, pitch_deg, fov_deg, lateral_offset_m };
        let c = custom_camera(&f, p);
        prop_assert!(camera_finite(&c), "{:?}: {:?}", p, c);
        let r = rot(&c);
        let det = r[0][0] * (r[1][1] * r[2][2] - r[1][2] * r[2][1])
            - r[0][1] * (r[1][0] * r[2][2] - r[1][2] * r[2][0])
            + r[0][2] * (r[1][0] * r[2][1] - r[1][1] * r[2][0]);
        prop_assert!((det - 1.0).abs() < 1e-4, "{:?}: det {}", p, det);
        for i in 0..3 {
            for j in 0..3 {
                let d: f64 = (0..3).map(|k| r[i][k] * r[j][k]).sum();
                let want = if i == j { 1.0 } else { 0.0 };
                prop_assert!((d - want).abs() < 1e-4, "{:?}: R·Rᵀ[{}][{}] = {}", p, i, j, d);
            }
        }
    }
}

// ------------------------------------------------------------ property 7c

#[derive(Clone, Debug)]
enum Op {
    Preset(usize),
    Update(u64, Vec<(f32, f32)>),
    Aspect(f32),
    Custom(f32, f32, f32, f32, f32),
    Cabinet(f32, f32, f32, u8),
}

fn op() -> impl Strategy<Value = Op> {
    let any_f = prop_oneof![
        -10.0f32..10.0,
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY),
        Just(0.0f32),
        Just(1e30f32),
    ];
    prop_oneof![
        (0usize..14).prop_map(Op::Preset),
        (
            0u64..80,
            proptest::collection::vec((-0.5f32..1.5, -0.5f32..1.5), 0..5)
        )
            .prop_map(|(d, b)| Op::Update(d, b)),
        prop_oneof![0.1f32..5.0, Just(f32::NAN), Just(0.0f32), Just(-2.0f32)].prop_map(Op::Aspect),
        (
            any_f.clone(),
            any_f.clone(),
            any_f.clone(),
            any_f.clone(),
            any_f.clone()
        )
            .prop_map(|(a, b, c, d, e)| Op::Custom(a, b, c, d, e)),
        (any_f.clone(), any_f.clone(), any_f, 0u8..4)
            .prop_map(|(a, b, c, r)| Op::Cabinet(a, b, c, r)),
    ]
}

const ALL: [CameraPreset; 14] = [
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
    CameraPreset::Custom,
    CameraPreset::Cabinet,
];

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    /// REQ-CAM-006 / REQ-CAM-005 property: random sequences of
    /// `set_preset`, `update` (0..5 balls, ticks non-decreasing),
    /// `set_aspect`, `set_custom` and `set_cabinet` (including non-finite
    /// values) never panic and always give a finite camera with
    /// 0 < near < far.
    #[test]
    fn req_cam_006_prop_random_sequences_stay_finite(
        ops in proptest::collection::vec(op(), 0..120),
        start in 0usize..14,
    ) {
        let f = greybox_frame();
        let (lo, hi) = f.plan;
        let mut rig = CameraRig::new(copy_frame(&f), ALL[start], ASPECT);
        let mut t = 0u64;
        for (i, o) in ops.iter().enumerate() {
            match o {
                Op::Preset(k) => {
                    rig.set_preset(ALL[*k]);
                    prop_assert_eq!(rig.preset(), ALL[*k]);
                }
                Op::Update(d, bs) => {
                    t += d;
                    let balls: Vec<BallState> = bs
                        .iter()
                        .map(|(x, y)| ball_at(lo[0] + x * (hi[0] - lo[0]), lo[1] + y * (hi[1] - lo[1])))
                        .collect();
                    rig.update(t, &balls);
                }
                Op::Aspect(a) => rig.set_aspect(*a),
                Op::Custom(a, b, c, d, e) => rig.set_custom(CustomCameraParams {
                    distance_m: *a,
                    height_m: *b,
                    pitch_deg: *c,
                    fov_deg: *d,
                    lateral_offset_m: *e,
                }),
                Op::Cabinet(a, b, c, r) => rig.set_cabinet(CabinetCameraParams {
                    eye_table_m: [*a, *b, *c],
                    rotation: [
                        ScreenRotation::Deg0,
                        ScreenRotation::Deg90,
                        ScreenRotation::Deg180,
                        ScreenRotation::Deg270,
                    ][usize::from(*r)],
                }),
            }
            let c = rig.camera();
            prop_assert!(camera_finite(&c), "op {} {:?}: {:?}", i, o, c);
            prop_assert!(c.near > 0.0 && c.far > c.near, "op {} {:?}: {:?}", i, o, c);
        }
    }
}
