//! KP-020 / #100 Implementer integration tests: ball following and preset
//! transitions (SPEC §7.2 REQ-CAM-005, REQ-CAM-006).
//!
//! All time is snapshot tick time (1 tick = 1 ms, R6); nothing sleeps or
//! reads a clock. The machine is a standard-body plan (0.52 m × 1.07 m,
//! 6.5°) in the default cabinet; the four shipped tables are covered by
//! `camera_impl_presets.rs` and `camera_impl_replay.rs`.
#![allow(clippy::needless_range_loop)]

use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::snapshot::BallState;
use pin_render::pbr::math::PbrCamera;

type Mat4 = [[f32; 4]; 4];

const FOLLOWING: [CameraPreset; 3] = [
    CameraPreset::FlipperZone,
    CameraPreset::FollowClose,
    CameraPreset::FollowWide,
];

fn frame() -> MachineFrame {
    MachineFrame::from_table(
        ([0.0, 0.0], [0.52, 1.07]),
        6.5,
        &CabinetGeometry::default_preset().unwrap(),
    )
}

fn ball(x: f32, y: f32) -> BallState {
    BallState {
        position_m: [x, y, 0.0135],
        ..BallState::default()
    }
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

fn ndc(cam: &PbrCamera, p: [f64; 3]) -> Option<[f64; 2]> {
    let c = apply(&cam.view_proj(), p);
    (c[3] > 0.0).then(|| [c[0] / c[3], c[1] / c[3]])
}

fn room(f: &MachineFrame, p: [f64; 3]) -> [f64; 3] {
    let o = apply(&f.room_from_table, p);
    [o[0], o[1], o[2]]
}

/// Largest screen displacement (fraction of the frame height) between two
/// cameras of the playfield-plane points (a 61 × 61 grid over the plan
/// grown by 0.6 m on every side) that are in frame in both.
fn frame_shift(f: &MachineFrame, a: &PbrCamera, b: &PbrCamera) -> f64 {
    let aspect = f64::from(a.aspect);
    let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
    let mut worst = 0.0f64;
    for i in 0..=60 {
        for j in 0..=60 {
            let x = lo[0] - 0.6 + (hi[0] - lo[0] + 1.2) * f64::from(i) / 60.0;
            let y = lo[1] - 0.6 + (hi[1] - lo[1] + 1.2) * f64::from(j) / 60.0;
            let p = room(f, [x, y, 0.0]);
            let inf = |n: &[f64; 2]| n[0].abs() <= 1.0 && n[1].abs() <= 1.0;
            if let (Some(na), Some(nb)) = (ndc(a, p), ndc(b, p))
                && inf(&na)
                && inf(&nb)
            {
                let dx = (nb[0] - na[0]) * aspect;
                let dy = nb[1] - na[1];
                worst = worst.max(0.5 * (dx * dx + dy * dy).sqrt());
            }
        }
    }
    worst
}

fn max_diff(a: &PbrCamera, b: &PbrCamera) -> f32 {
    let mut d = 0.0f32;
    for k in 0..3 {
        d = d.max((a.eye[k] - b.eye[k]).abs());
    }
    for (x, y) in a.view.iter().flatten().zip(b.view.iter().flatten()) {
        d = d.max((x - y).abs());
    }
    d.max((a.fov_y - b.fov_y).abs())
}

// ------------------------------------------------------------ REQ-CAM-005

/// REQ-CAM-005 (a): frame-rate independence. From rest, a target held
/// still and stepped at 1, 5, 16 and 17 ms per update gives the same camera
/// (within 1e-5 m / 1e-5 rad) at the common times, for small and large
/// steps (the speed cap binding included).
#[test]
fn req_cam_005_frame_rate_independent() {
    let f = frame();
    let total = 1360u64; // 1·1360 = 5·272 = 16·85 = 17·80
    for p in FOLLOWING {
        for target in [(0.30, 0.20), (0.45, 0.55), (0.10, 0.95), (0.26, 0.05)] {
            let run = |step: u64| {
                let mut rig = CameraRig::new(f, p, 16.0 / 9.0);
                let b = [ball(target.0, target.1)];
                let mut cams = Vec::new();
                let mut t = 0;
                rig.update(0, &b);
                while t < total {
                    t += step;
                    rig.update(t, &b);
                    if t % 272 == 0 {
                        cams.push((t, rig.camera(), rig.follow_point()));
                    }
                }
                cams
            };
            let base = run(1);
            for step in [5u64, 16, 17] {
                let other = run(step);
                for (t, cam, fp) in other {
                    let (_, bc, bfp) = base.iter().find(|(bt, _, _)| *bt == t).unwrap();
                    let d = max_diff(bc, &cam);
                    assert!(
                        d <= 1e-5,
                        "{} target {target:?} step {step} ms at {t} ms: camera differs by {d}",
                        p.name()
                    );
                    for k in 0..2 {
                        assert!((bfp[k] - fp[k]).abs() <= 1e-5, "follow point at {t}");
                    }
                }
            }
        }
    }
}

/// REQ-CAM-005 (b): critical damping: the follow point approaches a step
/// target monotonically, never overshooting it, and settles (within 2 %)
/// in about 0.25 s.
#[test]
fn req_cam_005_critically_damped_no_overshoot() {
    let f = frame();
    for p in FOLLOWING {
        let mut rig = CameraRig::new(f, p, 16.0 / 9.0);
        let start = rig.follow_point();
        let target = [0.40f32, 0.75];
        let b = [ball(target[0], target[1])];
        rig.update(0, &b);
        let mut prev = [(start[0] - target[0]).abs(), (start[1] - target[1]).abs()];
        let d0 = prev;
        let mut settled_at = None;
        for t in 1..=1000u64 {
            rig.update(t, &b);
            let fp = rig.follow_point();
            for k in 0..2 {
                let sign0 = (start[k] - target[k]).signum();
                let e = fp[k] - target[k];
                assert!(
                    e * sign0 >= -1e-6,
                    "{} axis {k} overshoots at {t} ms: {fp:?}",
                    p.name()
                );
                assert!(e.abs() <= prev[k] + 1e-7, "not monotone at {t} ms");
                prev[k] = e.abs();
            }
            if settled_at.is_none() && prev[0] <= 0.02 * d0[0] && prev[1] <= 0.02 * d0[1] {
                settled_at = Some(t);
            }
        }
        let s = settled_at.expect("settles");
        assert!((180..=320).contains(&s), "settles at {s} ms");
    }
}

/// REQ-CAM-005 (c): the tracked ball is the lowest live ball (minimum
/// table y; the one nearest the flippers), whatever the order of the
/// snapshot's balls; with no balls the follow point eases to the rest
/// point.
#[test]
fn req_cam_005_tracks_the_lowest_ball() {
    let f = frame();
    let balls = [ball(0.1, 0.8), ball(0.4, 0.2), ball(0.3, 0.5)];
    for perm in [[0, 1, 2], [1, 0, 2], [2, 1, 0], [2, 0, 1]] {
        let snap: Vec<BallState> = perm.iter().map(|i| balls[*i]).collect();
        let mut rig = CameraRig::new(f, CameraPreset::FollowClose, 16.0 / 9.0);
        rig.update(0, &snap);
        assert_eq!(rig.tracked_ball(), Some(balls[1].position_m));
        for t in 1..=1000 {
            rig.update(t, &snap);
        }
        let fp = rig.follow_point();
        assert!(
            (fp[0] - 0.4).abs() < 1e-4 && (fp[1] - 0.2).abs() < 1e-4,
            "{fp:?}"
        );
    }
    // Ball drained: the follow point eases back to the rest point.
    let mut rig = CameraRig::new(f, CameraPreset::FlipperZone, 16.0 / 9.0);
    let rest = rig.follow_point();
    rig.update(0, &[ball(0.4, 0.9)]);
    for t in 1..=1000 {
        rig.update(t, &[ball(0.4, 0.9)]);
    }
    assert!((rig.follow_point()[1] - 0.9).abs() < 1e-3);
    for t in 1001..=3000 {
        rig.update(t, &[]);
    }
    assert_eq!(rig.tracked_ball(), None);
    let fp = rig.follow_point();
    assert!((fp[0] - rest[0]).abs() < 1e-4 && (fp[1] - rest[1]).abs() < 1e-4);
}

/// REQ-CAM-005: a ball moving at play speeds (0.5 .. 1 m/s along and
/// across the table) sampled at 60 Hz: the ball never leaves the frame
/// and no playfield point moves more than 3 % of the frame height between
/// frames.
#[test]
fn req_cam_005_speed_cap_and_ball_in_frame() {
    let f = frame();
    for p in FOLLOWING {
        for aspect in [16.0f32 / 9.0, 9.0 / 16.0] {
            let mut rig = CameraRig::new(f, p, aspect);
            let mut t = 0u64;
            let mut prev: Option<PbrCamera> = None;
            for frame_i in 0..600u64 {
                t += if frame_i % 2 == 0 { 16 } else { 17 };
                let s = t as f64 * 0.001;
                // A slow figure of eight over the table.
                let x = 0.26 + 0.2 * (1.3 * s).sin();
                let y = 0.55 + 0.45 * (0.9 * s).sin();
                rig.update(t, &[ball(x as f32, y as f32)]);
                let cam = rig.camera();
                let n = ndc(&cam, room(&f, [x, y, 0.0135])).expect("ball in front");
                assert!(
                    n[0].abs() <= 0.98 && n[1].abs() <= 0.98,
                    "{} {aspect}: ball at {n:?}",
                    p.name()
                );
                if let Some(pc) = prev {
                    let d = frame_shift(&f, &pc, &cam);
                    assert!(d <= 0.03, "{} {aspect} at {t} ms: shift {d}", p.name());
                }
                prev = Some(cam);
            }
        }
    }
}

/// REQ-CAM-005: hard guarantee: a ball that jumps across the table (a new
/// lowest ball) is in frame on the very next frame.
#[test]
fn req_cam_005_ball_never_leaves_the_frame_on_a_jump() {
    let f = frame();
    for p in FOLLOWING {
        for aspect in [16.0f32 / 9.0, 4.0 / 3.0, 9.0 / 16.0] {
            let mut rig = CameraRig::new(f, p, aspect);
            rig.update(0, &[ball(0.1, 0.1)]);
            for (k, pos) in [(0.45, 1.0), (0.05, 0.05), (0.5, 0.6), (0.1, 1.05)]
                .into_iter()
                .enumerate()
            {
                let t = 16 * (k as u64 + 1);
                rig.update(t, &[ball(pos.0, pos.1)]);
                let n = ndc(
                    &rig.camera(),
                    room(&f, [pos.0.into(), pos.1.into(), 0.0135]),
                )
                .expect("in front");
                assert!(
                    n[0].abs() <= 0.98 && n[1].abs() <= 0.98,
                    "{} {aspect}: jump to {pos:?} at {n:?}",
                    p.name()
                );
            }
        }
    }
}

// ------------------------------------------------------------ REQ-CAM-006

/// REQ-CAM-006: transitions last at most 300 ms (TRANSITION_MS), start
/// without a jump (≤ 1e-6), progress monotonically and land exactly
/// (bit-equal eye and fov) on the destination's settled camera.
#[test]
fn req_cam_006_transition_continuous_monotone_exact() {
    const { assert!(CameraRig::TRANSITION_MS <= 300 && CameraRig::TRANSITION_MS > 0) };
    const { assert!(CameraRig::MARGIN >= 0.02) };
    let f = frame();
    let all: Vec<CameraPreset> = CameraPreset::DESKTOP
        .iter()
        .copied()
        .chain([CameraPreset::Custom, CameraPreset::Cabinet])
        .collect();
    for from in &all {
        for to in all.iter().filter(|p| !p.is_following() && *p != from) {
            let mut rig = CameraRig::new(f, *from, 16.0 / 9.0);
            rig.update(0, &[]);
            let before = rig.camera();
            rig.set_preset(*to);
            assert!(rig.in_transition());
            assert_eq!(rig.preset(), *to);
            let at0 = rig.camera();
            assert!(
                max_diff(&before, &at0) <= 1e-6,
                "{} -> {}: jump at start",
                from.name(),
                to.name()
            );
            let dest = CameraRig::static_camera(&f, *to, 16.0 / 9.0);
            let dist = |c: &PbrCamera| {
                (0..3)
                    .map(|k| f64::from(c.eye[k] - dest.eye[k]).powi(2))
                    .sum::<f64>()
                    .sqrt()
            };
            let mut prev = dist(&at0);
            let mut t = 0;
            while rig.in_transition() {
                t += 1;
                rig.update(t, &[]);
                let d = dist(&rig.camera());
                assert!(
                    d <= prev + 1e-6,
                    "{} -> {}: not monotone at {t}",
                    from.name(),
                    to.name()
                );
                prev = d;
                assert!(t <= 300);
            }
            assert_eq!(t, u64::from(CameraRig::TRANSITION_MS));
            let end = rig.camera();
            assert_eq!(
                end.eye,
                dest.eye,
                "{} -> {}: lands exactly",
                from.name(),
                to.name()
            );
            assert_eq!(end.fov_y, dest.fov_y);
            assert_eq!(end.view, dest.view);
        }
    }
}

/// REQ-CAM-006: the eased blend has zero speed at both ends (the first and
/// last 1 ms steps move much less than the middle ones).
#[test]
fn req_cam_006_ease_in_out() {
    let f = frame();
    let mut rig = CameraRig::new(f, CameraPreset::Standard, 16.0 / 9.0);
    rig.update(0, &[]);
    rig.set_preset(CameraPreset::TopDown);
    let mut eyes = vec![rig.camera().eye];
    for t in 1..=u64::from(CameraRig::TRANSITION_MS) {
        rig.update(t, &[]);
        eyes.push(rig.camera().eye);
    }
    let step = |i: usize| {
        (0..3)
            .map(|k| f64::from(eyes[i + 1][k] - eyes[i][k]).powi(2))
            .sum::<f64>()
            .sqrt()
    };
    let mid = step(eyes.len() / 2);
    assert!(step(0) < 0.01 * mid && step(eyes.len() - 2) < 0.01 * mid);
}

/// REQ-CAM-006: switching again mid-transition starts from the blended
/// camera (no jump) and lands on the new destination; the same preset is
/// a no-op.
#[test]
fn req_cam_006_switch_mid_transition() {
    let f = frame();
    let mut rig = CameraRig::new(f, CameraPreset::Standard, 16.0 / 9.0);
    rig.update(0, &[]);
    rig.set_preset(CameraPreset::FullMachine);
    for t in 1..=100 {
        rig.update(t, &[]);
    }
    let mid = rig.camera();
    rig.set_preset(CameraPreset::FullMachine);
    assert_eq!(rig.camera(), mid, "same preset: no-op");
    rig.set_preset(CameraPreset::BackboxShowcase);
    assert!(max_diff(&mid, &rig.camera()) <= 1e-6, "jump on re-switch");
    for t in 101..=100 + u64::from(CameraRig::TRANSITION_MS) {
        rig.update(t, &[]);
    }
    assert!(!rig.in_transition());
    let dest = CameraRig::static_camera(&f, CameraPreset::BackboxShowcase, 16.0 / 9.0);
    assert_eq!(rig.camera().eye, dest.eye);
    assert_eq!(rig.camera().fov_y, dest.fov_y);
}

/// REQ-CAM-006: a transition into a following preset ends on the live
/// following camera (the target moves with the follow state), and the
/// result is the same as a rig that was on that preset all along.
#[test]
fn req_cam_006_transition_into_following_preset() {
    let f = frame();
    for p in FOLLOWING {
        let b = [ball(0.35, 0.4)];
        let mut a = CameraRig::new(f, CameraPreset::Standard, 16.0 / 9.0);
        let mut c = CameraRig::new(f, p, 16.0 / 9.0);
        a.update(0, &b);
        c.update(0, &b);
        let before = a.camera();
        a.set_preset(p);
        assert!(max_diff(&before, &a.camera()) <= 1e-6);
        for t in 1..=2000 {
            a.update(t, &b);
            c.update(t, &b);
        }
        assert!(!a.in_transition());
        assert!(max_diff(&a.camera(), &c.camera()) <= 1e-5, "{}", p.name());
    }
}

/// REQ-CAM-006 / R6: the same sequence of calls and (tick, balls) gives
/// bit-identical cameras.
#[test]
fn req_cam_006_deterministic() {
    let f = frame();
    let run = || {
        let mut rig = CameraRig::new(f, CameraPreset::Standard, 16.0 / 9.0);
        let mut out = Vec::new();
        let mut t = 0u64;
        for i in 0..400u64 {
            t += 16 + (i % 2);
            let s = t as f32 * 0.001;
            let balls = [ball(
                0.26 + 0.2 * (2.0 * s).sin(),
                0.5 + 0.4 * (1.1 * s).cos(),
            )];
            rig.update(t, &balls);
            if i % 50 == 10 {
                rig.set_preset(CameraPreset::DESKTOP[(i / 50) as usize % 12]);
            }
            if i == 333 {
                rig.set_aspect(4.0 / 3.0);
            }
            out.push(rig.camera());
        }
        out
    };
    assert_eq!(run(), run());
}

/// `set_aspect` re-fits at once (no transition) and treats an unusable
/// aspect as 1.0.
#[test]
fn set_aspect_refits_immediately() {
    let f = frame();
    let mut rig = CameraRig::new(f, CameraPreset::Standard, 16.0 / 9.0);
    rig.set_aspect(9.0 / 16.0);
    assert!(!rig.in_transition());
    assert_eq!(
        rig.camera(),
        CameraRig::static_camera(&f, CameraPreset::Standard, 9.0 / 16.0)
    );
    for bad in [f32::NAN, 0.0, -2.0, f32::INFINITY] {
        rig.set_aspect(bad);
        assert_eq!(rig.aspect(), 1.0);
    }
}
