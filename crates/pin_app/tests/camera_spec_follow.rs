//! KP-020 / #100 Independent Tester: the ball-following camera rig
//! (docs/SPEC.md §7.2, REQ-CAM-005): critically damped, frame-rate
//! independent smoothing; tracks the lowest live ball; never loses it; moves
//! at most 3 % of the frame height per 60 Hz frame on a recorded game.
//!
//! Black-box and GPU-free; simulated (tick) time only.
#![allow(clippy::needless_range_loop)]

#[path = "camera_spec_common.rs"]
mod common;
mod support;

use common::*;
use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame};
use pin_core::schema::table::{MechKind, TableManifest};
use pin_core::snapshot::BallState;
use pin_core::{CabinetInput, InputEvent, TICK_NS};
use pin_render::pbr::math::PbrCamera;
use pin_sim::replay::Recorder;
use pin_sim::{SimConfig, Simulation};
use proptest::prelude::*;
use std::sync::OnceLock;
use support::{greybox_bundle, on_big_stack};

const FOLLOWING: [CameraPreset; 3] = [
    CameraPreset::FlipperZone,
    CameraPreset::FollowClose,
    CameraPreset::FollowWide,
];

/// Rig at `preset` settled on `a` up to tick `t0`, then the ball held at
/// `b` from `t0` to `t0 + dt_ms` in steps of `step` ms.
fn step_response(
    f: &MachineFrame,
    preset: CameraPreset,
    a: &BallState,
    b: &BallState,
    dt_ms: u64,
    steps: &[u64],
) -> PbrCamera {
    let mut rig = CameraRig::new(copy_frame(f), preset, 16.0 / 9.0);
    let ba = [*a];
    rig.update(0, &ba);
    advance(&mut rig, 0, 3000, 1, &ba);
    let bb = [*b];
    let mut t = 3000;
    let end = 3000 + dt_ms;
    let mut i = 0;
    while t < end {
        t = (t + steps[i % steps.len()].max(1)).min(end);
        rig.update(t, &bb);
        i += 1;
    }
    rig.camera()
}

/// The held-target pair of the frame-rate tests: 0.4 m apart in the plan.
fn ab(f: &MachineFrame) -> (BallState, BallState) {
    let (lo, hi) = f.plan;
    let cx = (lo[0] + hi[0]) / 2.0;
    let y = lo[1] + 0.3 * (hi[1] - lo[1]);
    (ball_at(cx - 0.1, y), ball_at(cx - 0.1 + 0.24, y + 0.32))
}

/// REQ-CAM-005 (a): frame-rate independence. After a step of 0.4 m in the
/// held ball position, advancing to the same simulated time in steps of 1,
/// 5, 16, 17 and 33 ms gives the same eye and view (within 1e-4; 1e-5 for
/// 1 vs 5 ms), at several times during and after the motion, for every
/// following preset.
#[test]
fn req_cam_005_frame_rate_independent() {
    let f = greybox_frame();
    let (a, b) = ab(&f);
    assert!((dist(p64(a.position_m), p64(b.position_m)) - 0.4).abs() < 1e-6);
    for p in FOLLOWING {
        for dt in [50u64, 100, 250, 1000] {
            let base = step_response(&f, p, &a, &b, dt, &[1]);
            assert!(camera_finite(&base));
            for s in [5u64, 16, 17, 33] {
                let c = step_response(&f, p, &a, &b, dt, &[s]);
                let tol = if s == 5 { 1e-5 } else { 1e-4 };
                let d = cam_diff(&base, &c);
                assert!(
                    d <= tol,
                    "{p:?}: +{dt} ms in {s} ms steps differs from 1 ms steps by {d} (> {tol})"
                );
            }
        }
    }
}

/// REQ-CAM-005 (b): critical damping. After a step in the held ball
/// position, for every following preset the smoothed follow point approaches
/// its settled value without overshoot (no axis of its error changes sign),
/// and for Follow Close and Follow Wide the eye does too (no axis of the eye
/// error changes sign; Flipper Zone's fit distance depends on the follow
/// point and is not monotone, so only its smoothing is checked). For Follow Close the
/// projection of the ball also moves monotonically toward its settled
/// screen position with no sign change of the screen-space error, and the
/// eye is within 1 % of the step offset after 1.0 s.
#[test]
fn req_cam_005_critically_damped_no_overshoot() {
    let f = greybox_frame();
    let (a, b) = ab(&f);
    for p in FOLLOWING {
        let mut rig = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
        let ba = [a];
        rig.update(0, &ba);
        advance(&mut rig, 0, 3000, 1, &ba);
        let eye0 = p64(rig.camera().eye);
        // The settled camera for the held ball b.
        let mut fin = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
        fin.update(0, &ba);
        advance(&mut fin, 0, 3000, 1, &ba);
        advance(&mut fin, 3000, 12_000, 1, &[b]);
        let cf = fin.camera();
        let eyef = p64(cf.eye);
        let fpf = fin.follow_point();
        let bpos = ball_room(&f, &b);
        let target = ndc(&cf, bpos).expect("ball in front of the settled camera");
        let bb = [b];
        let mut prev_err = f64::INFINITY;
        let mut sign = [0.0f64; 2];
        let mut eye_sign = [0.0f64; 3];
        let mut fp_sign = [0.0f64; 2];
        for t in 3001..=4000u64 {
            rig.update(t, &bb);
            let c = rig.camera();
            // The smoothing itself: the follow point approaches its settled
            // value without a per-axis sign change, for every preset.
            let fp = rig.follow_point();
            for k in 0..2 {
                let e = f64::from(fp[k]) - f64::from(fpf[k]);
                if e.abs() > 1e-5 {
                    if fp_sign[k] == 0.0 {
                        fp_sign[k] = e.signum();
                    }
                    assert!(
                        e.signum() == fp_sign[k],
                        "{p:?} t {t}: follow point error axis {k} changed sign ({e}) - overshoot"
                    );
                }
            }
            // Eye: no overshoot on any axis. Not checked for Flipper Zone:
            // its zoom depends on the smoothed follow point and its fit
            // distance is not monotone in it, so the eye path may rise past
            // its settled value and fall back. REQ-CAM-005 constrains the
            // smoothing (checked above), not the eye path.
            if p == CameraPreset::FlipperZone {
                continue;
            }
            let ee = sub(p64(c.eye), eyef);
            for k in 0..3 {
                if ee[k].abs() > 1e-5 {
                    if eye_sign[k] == 0.0 {
                        eye_sign[k] = ee[k].signum();
                    }
                    assert!(
                        ee[k].signum() == eye_sign[k],
                        "{p:?} t {t}: eye error axis {k} changed sign ({}) - overshoot",
                        ee[k]
                    );
                }
            }
            if p != CameraPreset::FollowClose {
                continue;
            }
            // Follow Close: the ball's projection moves monotonically to
            // its settled screen position.
            let n = ndc(&c, bpos).expect("ball in front of the camera");
            let e = [n[0] - target[0], n[1] - target[1]];
            let mag = (e[0] * e[0] + e[1] * e[1]).sqrt();
            assert!(
                mag <= prev_err + 1e-6,
                "{p:?} t {t}: screen error grew from {prev_err} to {mag} (overshoot / oscillation)"
            );
            prev_err = mag;
            for k in 0..2 {
                if e[k].abs() > 1e-5 {
                    if sign[k] == 0.0 {
                        sign[k] = e[k].signum();
                    }
                    assert!(
                        e[k].signum() == sign[k],
                        "{p:?} t {t}: screen error axis {k} changed sign ({}) - overshoot",
                        e[k]
                    );
                }
            }
        }
        let total = dist(eye0, eyef);
        let left = dist(p64(rig.camera().eye), eyef);
        if p == CameraPreset::FollowClose {
            assert!(
                total > 1e-3,
                "Follow Close: a 0.4 m ball step should move the camera (moved {total} m)"
            );
            assert!(
                left <= 0.01 * total,
                "{p:?}: after 1.0 s the eye is {left} m from rest, > 1 % of the {total} m offset"
            );
        }
    }
}

/// REQ-CAM-005 (c): the rig tracks the lowest ball (smallest table y, the
/// one nearest the flippers): with three balls it matches a rig fed only
/// the lowest; a higher ball changes nothing; when the lowest ball changes
/// the camera moves toward the new one smoothly (no teleport).
#[test]
fn req_cam_005_tracks_lowest_ball() {
    let f = greybox_frame();
    let (lo, hi) = f.plan;
    let (w, l) = (hi[0] - lo[0], hi[1] - lo[1]);
    let low = ball_at(lo[0] + 0.3 * w, lo[1] + 0.2 * l);
    let mid = ball_at(lo[0] + 0.7 * w, lo[1] + 0.55 * l);
    let high = ball_at(lo[0] + 0.4 * w, lo[1] + 0.85 * l);
    for p in FOLLOWING {
        let mut three = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
        let mut one = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
        let mut two = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
        for t in (0..=3000u64).step_by(16) {
            three.update(t, &[high, low, mid]);
            one.update(t, &[low]);
            two.update(t, &[mid, low]);
            let d = cam_diff(&three.camera(), &one.camera());
            assert!(d <= 1e-5, "{p:?} t {t}: three balls vs lowest only: {d}");
            let d = cam_diff(&two.camera(), &one.camera());
            assert!(
                d <= 1e-5,
                "{p:?} t {t}: adding a higher ball changed the camera: {d}"
            );
        }
        // The lowest ball drains: `mid` becomes the lowest.
        let before = p64(three.camera().eye);
        let mut only_mid = CameraRig::new(copy_frame(&f), p, 16.0 / 9.0);
        only_mid.update(0, &[mid]);
        advance(&mut only_mid, 0, 6000, 16, &[mid]);
        let goal = p64(only_mid.camera().eye);
        let total = dist(before, goal);
        three.update(3016, &[high, mid]);
        let first = dist(p64(three.camera().eye), before);
        advance(&mut three, 3016, 9000, 16, &[high, mid]);
        let end = dist(p64(three.camera().eye), goal);
        assert!(
            end <= 1e-4 + 0.01 * total,
            "{p:?}: the rig did not move to the new lowest ball ({end} m left of {total})"
        );
        if total > 1e-3 {
            assert!(
                first < 0.5 * total,
                "{p:?}: the camera teleported to the new lowest ball ({first} of {total} m in one 16 ms frame)"
            );
        }
    }
}

/// REQ-CAM-005 (e): no balls. `update` with an empty slice never panics or
/// produces NaN; the camera stays finite and comes to a stable rest.
#[test]
fn req_cam_005_no_balls_is_finite_and_rests() {
    let f = greybox_frame();
    for p in FOLLOWING {
        for (an, a) in ASPECTS {
            let mut rig = CameraRig::new(copy_frame(&f), p, a);
            assert!(camera_finite(&rig.camera()), "{p:?} {an} at new()");
            let none: [BallState; 0] = [];
            rig.update(0, &none);
            // With a ball for a while, then none.
            let grid = ball_grid(&f);
            advance(&mut rig, 0, 1000, 16, &[grid[8]]);
            let mut t = 1000;
            while t < 6000 {
                t += 16;
                rig.update(t, &none);
                assert!(camera_finite(&rig.camera()), "{p:?} {an} t {t}");
            }
            let c1 = rig.camera();
            advance(&mut rig, 6000, 7000, 16, &none);
            let c2 = rig.camera();
            let d = cam_diff(&c1, &c2);
            assert!(
                d <= 1e-4,
                "{p:?} {an}: no rest without balls (moved {d} in 1 s)"
            );
        }
    }
}

// ------------------------------------------------------- recorded replay

/// Keep the full 40 s sample and finish the game in progress. Start
/// again on the first tick after game over, just as the cabinet allows.
const MIN_PLAYED_TICKS: u64 = 40_000;
const MAX_PLAYED_TICKS: u64 = 120_000;
/// Grey Box persistence slot for completed games, as in greybox_game.rs.
const GAMES_PLAYED: u16 = 0;

/// Shooter lane of the grey box (`tables/greybox/layout.toml`: lane x =
/// 470..514 mm): a ball resting there waits for a launch.
const SHOOTER_LANE_X: f32 = 0.470;

/// The inputs of tick `t` of the recorded game: start, a launch 50 ms after
/// a ball comes to rest in the shooter lane (`launch_at`), flippers in a
/// fixed rhythm (the shape of `apex_replay.rs`).
fn played_inputs(t: u64, start_at: u64, launch_at: Option<u64>, out: &mut Vec<InputEvent>) {
    out.clear();
    let ts = t * TICK_NS;
    let mut b = |i: CabinetInput, p: bool| out.push(InputEvent::button(ts, i, p));
    if t == start_at {
        b(CabinetInput::Start, true);
    } else if t == start_at + 30 {
        b(CabinetInput::Start, false);
    }
    if let Some(l) = launch_at {
        if t == l {
            b(CabinetInput::Launch, true);
        }
        if t == l + 30 {
            b(CabinetInput::Launch, false);
        }
    }
    match t % 700 {
        100 => b(CabinetInput::LeftFlipper, true),
        180 => b(CabinetInput::LeftFlipper, false),
        350 => b(CabinetInput::RightFlipper, true),
        430 => b(CabinetInput::RightFlipper, false),
        _ => {}
    }
}

/// A ball at rest in the shooter lane.
fn resting_in_lane(b: &BallState) -> bool {
    let v = b.velocity_m_s;
    b.position_m[0] > SHOOTER_LANE_X && (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() < 0.05
}

/// The captive-ball paths of the grey box's `newton_ball` mechs
/// (`tables/greybox/table.toml`): (start, unit direction, length), metres.
fn captive_paths() -> Vec<([f32; 2], [f32; 2], f32)> {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/greybox/table.toml"),
    )
    .expect("table.toml");
    let m = TableManifest::from_toml_str(&text).expect("table.toml parses");
    m.mechs
        .iter()
        .filter(|d| d.kind == MechKind::NewtonBall)
        .map(|d| {
            let p = d.position.expect("newton_ball position");
            let a = d.angle_deg.unwrap_or(0.0).to_radians();
            (
                [p[0] / 1000.0, p[1] / 1000.0],
                [a.cos(), a.sin()],
                d.length.unwrap_or(0.0) / 1000.0,
            )
        })
        .collect()
}

/// A captive (Newton) ball: its centre lies within 3 mm of a `newton_ball`
/// mech's path, along the path from the mech position in the `angle_deg`
/// direction for `length` (pin_sim's `NewtonBall` path, built one way only,
/// from the position to `position + direction * length`), and it is moving
/// along that path (its velocity across the path and up off the playfield
/// both at most 1e-4 m/s). A live ball crossing the path is not captive
/// (REQ-CAM-005: the replay follows the lowest *live* ball; DECISIONS.md
/// "#118 KP-037 — Captive-ball filter of the camera replay tests").
/// The same rule as `camera_impl_replay.rs`.
fn is_captive(paths: &[([f32; 2], [f32; 2], f32)], b: &BallState) -> bool {
    paths.iter().any(|(p, d, l)| {
        let r = [b.position_m[0] - p[0], b.position_m[1] - p[1]];
        let along = r[0] * d[0] + r[1] * d[1];
        let across = (r[0] * d[1] - r[1] * d[0]).abs();
        let v = b.velocity_m_s;
        let v_across = (v[0] * d[1] - v[1] * d[0]).abs();
        across <= 0.003
            && (-0.003..=l + 0.003).contains(&along)
            && v_across <= 1e-4
            && v[2].abs() <= 1e-4
    })
}

/// One 60 Hz frame of the recorded game: its tick and live balls.
struct Frame {
    tick: u64,
    balls: Vec<BallState>,
}

/// The recorded grey-box game sampled at 60 Hz (16 and 17 tick frames
/// alternating), recorded once per test binary through `pin_sim`'s
/// `Recorder`; the snapshots are the simulation's `FrameStateSnapshot`s,
/// with the captive (Newton) ball removed: REQ-CAM-005 tracks the lowest
/// *live* ball, and a captive ball is published as an ordinary `balls`
/// entry (`pin_core::snapshot` docs).
fn recorded_frames() -> &'static [Frame] {
    static F: OnceLock<Vec<Frame>> = OnceLock::new();
    F.get_or_init(|| {
        let dir = greybox_bundle().to_path_buf();
        on_big_stack(move || {
            let sim = Simulation::load(&dir, SimConfig::default()).expect("load greybox");
            let mut rec = Recorder::new(sim);
            let mut buf = Vec::new();
            let mut frames = Vec::new();
            let mut next = 16u64;
            let mut odd = false;
            let mut launch_at: Option<u64> = None;
            let captive_paths = captive_paths();
            assert!(
                !captive_paths.is_empty(),
                "the grey box has a newton_ball mech"
            );
            let mut captive_seen = 0usize;
            let mut start_at = 10;
            let mut games = 0;
            for t in 1..=MAX_PLAYED_TICKS {
                played_inputs(t, start_at, launch_at, &mut buf);
                rec.step(&buf);
                let completed = rec.sim().persist(GAMES_PLAYED);
                if completed > games {
                    games = completed;
                    if t >= MIN_PLAYED_TICKS && games >= 2 {
                        println!("Recorded {games} complete Grey Box games over {t} ticks");
                        break;
                    }
                    start_at = t + 1;
                }
                if launch_at.is_none_or(|l| t > l + 30) {
                    let s = rec.sim().snapshot();
                    let n = usize::from(s.ball_count).min(s.balls.len());
                    launch_at = s.balls[..n].iter().any(resting_in_lane).then_some(t + 50);
                }
                if t == next {
                    let s = rec.sim().snapshot();
                    assert_eq!(s.tick, t, "snapshot tick");
                    let n = usize::from(s.ball_count).min(s.balls.len());
                    let (live, captive): (Vec<BallState>, Vec<BallState>) = s.balls[..n]
                        .iter()
                        .partition(|b| !is_captive(&captive_paths, b));
                    captive_seen += captive.len();
                    frames.push(Frame {
                        tick: s.tick,
                        balls: live,
                    });
                    next += if odd { 17 } else { 16 };
                    odd = !odd;
                }
            }
            let (sim, _recording) = rec.finish();
            assert!(
                games >= 2 && sim.balls_in_play() == 0,
                "incomplete Grey Box session"
            );
            assert!(!sim.script_faulted(), "{:?}", sim.script_error());
            assert!(
                captive_seen > 0,
                "the captive ball is published in the snapshots (the filter is exercised)"
            );
            frames
        })
    })
}

/// The lowest (smallest table y) ball.
fn lowest(balls: &[BallState]) -> &BallState {
    balls
        .iter()
        .min_by(|a, b| a.position_m[1].total_cmp(&b.position_m[1]))
        .expect("a ball")
}

/// Pixel position (1080-pixel-high frame) of an NDC point.
fn pix(n: [f64; 2], aspect: f32) -> [f64; 2] {
    [n[0] * 540.0 * f64::from(aspect), n[1] * 540.0]
}

/// REQ-CAM-005 (d) on the recorded game for `preset` at `aspect`.
fn replay_check(preset: CameraPreset, aspect: f32, an: &str) {
    let f = greybox_frame();
    let frames = recorded_frames();
    let with_ball = frames.iter().filter(|fr| !fr.balls.is_empty()).count();
    assert!(
        with_ball >= 1200,
        "the recorded game has only {with_ball} 60 Hz frames with a ball (need >= 1200)"
    );
    let mut rig = CameraRig::new(copy_frame(&f), preset, aspect);
    rig.update(0, &[]);
    let probes = {
        let mut v = whole_playfield(&f);
        v.push(plan_centre(&f));
        v
    };
    let (mut n, mut inside, mut central) = (0usize, 0usize, 0usize);
    let mut worst_move = 0.0f64;
    let mut prev: Option<(u64, PbrCamera)> = None;
    let mut prev_ball = [0.0f32; 3];
    let mut outside_ticks = Vec::new();
    let (mut off_x, mut off_y) = (0usize, 0usize);
    let mut moves: Vec<String> = Vec::new();
    for fr in frames {
        rig.update(fr.tick, &fr.balls);
        let cam = rig.camera();
        assert!(camera_finite(&cam), "{preset:?} {an} tick {}", fr.tick);
        if fr.balls.is_empty() {
            prev = None;
            continue;
        }
        n += 1;
        let b = ball_room(&f, lowest(&fr.balls));
        match ndc(&cam, b) {
            Some(q) if q[0].abs() <= 1.0 && q[1].abs() <= 1.0 => {
                inside += 1;
                if q[0].abs() <= 0.5 && q[1].abs() <= 0.5 {
                    central += 1;
                }
                off_x += usize::from(q[0].abs() > 0.5);
                off_y += usize::from(q[1].abs() > 0.5);
            }
            q => outside_ticks.push((fr.tick, q)),
        }
        if let Some((pt, pc)) = prev {
            for (i, p) in probes.iter().enumerate() {
                let (Some(a), Some(c)) = (ndc(&pc, *p), ndc(&cam, *p)) else {
                    continue;
                };
                let on = |q: [f64; 2]| q[0].abs() <= 1.0 && q[1].abs() <= 1.0;
                if !on(a) || !on(c) {
                    continue;
                }
                let (pa, pb) = (pix(a, aspect), pix(c, aspect));
                let d = ((pa[0] - pb[0]).powi(2) + (pa[1] - pb[1]).powi(2)).sqrt();
                worst_move = worst_move.max(d);
                if d > 32.4 {
                    moves.push(format!(
                        "probe {i} moved {d:.1} px between ticks {pt} and {} (lowest ball \
                         {:?} -> {:?}, {} balls)",
                        fr.tick,
                        prev_ball,
                        lowest(&fr.balls).position_m,
                        fr.balls.len()
                    ));
                }
            }
        }
        prev = Some((fr.tick, cam));
        prev_ball = lowest(&fr.balls).position_m;
    }
    println!(
        "{preset:?} {an}: {n} frames with a ball, inside {inside}, central {central}, \
         worst move {worst_move:.2} px, {} moves > 32.4 px",
        moves.len()
    );
    assert!(
        moves.is_empty(),
        "{preset:?} {an}: {} frame-to-frame moves > 32.4 px (3 % of a 1080 px frame; worst \
         {worst_move:.1} px; inside {inside}/{n}, central {central}/{n}), first: {:#?}",
        moves.len(),
        &moves[..moves.len().min(5)]
    );
    assert!(
        outside_ticks.is_empty(),
        "{preset:?} {an}: tracked ball out of frame on {} of {n} frames, first {:?}",
        outside_ticks.len(),
        &outside_ticks[..outside_ticks.len().min(5)]
    );
    assert!(
        central * 100 >= n * 95,
        "{preset:?} {an}: tracked ball in the central 50 % on only {central} of {n} frames \
         (< 95 %; |ndc x| > 0.5 on {off_x}, |ndc y| > 0.5 on {off_y})"
    );
}

/// REQ-CAM-005 (d) / issue acceptance criterion 2: Flipper Zone at 16:9 on
/// the recorded game.
#[test]
fn req_cam_005_replay_flipper_zone_16_9() {
    replay_check(CameraPreset::FlipperZone, 16.0 / 9.0, "16:9");
}

/// REQ-CAM-005 (d): Flipper Zone at 9:16 on the recorded game.
#[test]
fn req_cam_005_replay_flipper_zone_9_16() {
    replay_check(CameraPreset::FlipperZone, 9.0 / 16.0, "9:16");
}

/// REQ-CAM-005 (d): Follow Close at 16:9 on the recorded game.
#[test]
fn req_cam_005_replay_follow_close_16_9() {
    replay_check(CameraPreset::FollowClose, 16.0 / 9.0, "16:9");
}

/// REQ-CAM-005 (d): Follow Close at 9:16 on the recorded game.
#[test]
fn req_cam_005_replay_follow_close_9_16() {
    replay_check(CameraPreset::FollowClose, 9.0 / 16.0, "9:16");
}

/// REQ-CAM-005 (d): Follow Wide at 16:9 on the recorded game.
#[test]
fn req_cam_005_replay_follow_wide_16_9() {
    replay_check(CameraPreset::FollowWide, 16.0 / 9.0, "16:9");
}

/// REQ-CAM-005 (d): Follow Wide at 9:16 on the recorded game.
#[test]
fn req_cam_005_replay_follow_wide_9_16() {
    replay_check(CameraPreset::FollowWide, 9.0 / 16.0, "9:16");
}

/// A ball state at `p` (m) moving at `v` (m/s), for the `is_captive` checks.
fn moving_ball(p: [f32; 3], v: [f32; 3]) -> BallState {
    BallState {
        position_m: p,
        orientation: [0.0, 0.0, 0.0, 1.0],
        velocity_m_s: v,
        angular_velocity_rad_s: [0.0; 3],
        profile: pin_core::ids::ProfileId(0),
        layer: 0,
    }
}

/// REQ-CAM-005 (the replay follows the lowest *live* ball): `is_captive` on
/// the grey box's Newton mech (position (330, 450) mm, angle 90 degrees,
/// length 50 mm, as on Apex Circuit). A live ball crossing (330.45, 406.78)
/// mm at (1.125, -0.585) m/s, 43 mm below the path's start (the Apex v2
/// replay's tick 14421, which the old both-ways rule dropped), is not
/// captive; the captive ball at (330, 498.9) mm moving along the path is.
#[test]
fn req_cam_005_is_captive_newton_path() {
    let paths = captive_paths();
    assert_eq!(paths.len(), 1, "one newton_ball mech: {paths:?}");
    let (p, d, l) = paths[0];
    assert!((p[0] - 0.330).abs() < 1e-6 && (p[1] - 0.450).abs() < 1e-6);
    assert!(d[0].abs() < 1e-6 && (d[1] - 1.0).abs() < 1e-6);
    assert!((l - 0.050).abs() < 1e-6);
    let live = moving_ball([0.33045, 0.40678, 0.0135], [1.125, -0.585, 0.0]);
    assert!(!is_captive(&paths, &live), "a live ball below the path");
    let captive = moving_ball([0.33, 0.4989, 0.0135], [0.0, -0.067, 0.0]);
    assert!(is_captive(&paths, &captive), "the Newton ball on its path");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// REQ-CAM-005 property of `is_captive` (a numeric helper): on a path
    /// of random position, direction and length, a ball on the path
    /// (along 0..=length, within 3 mm across) moving along it is captive;
    /// the same ball moving across the path, or placed more than 3 mm
    /// behind the path's start (the old both-ways band), is not.
    #[test]
    fn req_cam_005_prop_is_captive_one_way_and_moving_along(
        px in 0.05f32..0.45, py in 0.05f32..1.0, deg in 0.0f32..360.0,
        len in 0.02f32..0.08, t in 0.0f32..=1.0, off in -0.0025f32..0.0025,
        speed in -1.0f32..1.0, cross in 0.01f32..2.0, back in 0.004f32..0.05,
    ) {
        let a = deg.to_radians();
        let d = [a.cos(), a.sin()];
        let paths = [([px, py], d, len)];
        let n = [-d[1], d[0]];
        let along = t * len;
        let pos = [px + d[0] * along + n[0] * off, py + d[1] * along + n[1] * off, 0.0135];
        let on = moving_ball(pos, [d[0] * speed, d[1] * speed, 0.0]);
        prop_assert!(is_captive(&paths, &on));
        let moving_across = moving_ball(pos, [d[0] * speed + n[0] * cross, d[1] * speed + n[1] * cross, 0.0]);
        prop_assert!(!is_captive(&paths, &moving_across));
        let behind = moving_ball([px - d[0] * back, py - d[1] * back, 0.0135], [d[0] * speed, d[1] * speed, 0.0]);
        prop_assert!(!is_captive(&paths, &behind));
    }
}

// ------------------------------------------------------------ property 7b

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// REQ-CAM-005 property: random step splits of a held-target advance
    /// give the same camera as 1 ms steps (within 1e-4), for random target
    /// pairs in the plan and every following preset.
    #[test]
    fn req_cam_005_prop_random_step_splits(
        steps in proptest::collection::vec(1u64..60, 1..40),
        fa in (0.05f32..0.95, 0.05f32..0.95),
        fb in (0.05f32..0.95, 0.05f32..0.95),
        dt in 1u64..1500,
        which in 0usize..3,
    ) {
        let f = greybox_frame();
        let (lo, hi) = f.plan;
        let at = |q: (f32, f32)| ball_at(lo[0] + q.0 * (hi[0] - lo[0]), lo[1] + q.1 * (hi[1] - lo[1]));
        let (a, b) = (at(fa), at(fb));
        let p = FOLLOWING[which];
        let base = step_response(&f, p, &a, &b, dt, &[1]);
        let c = step_response(&f, p, &a, &b, dt, &steps);
        let d = cam_diff(&base, &c);
        prop_assert!(d <= 1e-4, "{:?} dt {} steps {:?}: {}", p, dt, steps, d);
    }
}

// ------------------------------------------- re-target (#456, REQ-CAM-005)

/// REQ-CAM-005: the per-frame limit (3 % of the frame height at 60 Hz).
const RETARGET_SHIFT_LIMIT: f64 = 0.03;

/// REQ-CAM-005 kept area of the rig's hard guarantee (NDC; mirrors
/// `BALL_GUARANTEE_NDC` of `crates/pin_app/src/orchestrator/view/camera.rs`).
const RETARGET_KEPT_NDC: f64 = 0.975;

/// The rig's design cap (frame heights per second; mirrors
/// `CAP_FRAME_HEIGHTS_PER_S` = 0.028 × 60 of `camera.rs`).
const RETARGET_CAP_PER_S: f64 = 0.028 * 60.0;

/// Tolerance of the f32 camera on NDC bounds.
const NDC_TOL: f64 = 1e-4;

/// Following presets × the two aspects of the #456 deliverable.
const RETARGET_ASPECTS: [(&str, f32); 2] = [("16:9", 16.0 / 9.0), ("9:16", 9.0 / 16.0)];

/// Largest screen displacement (fraction of the frame height) of the
/// playfield-plane points of a 61 × 61 grid over the plan grown by 0.6 m
/// that are in frame in both cameras: the `frame_shift` of
/// `camera_impl_replay.rs` (half the largest NDC displacement, in
/// frame-height units).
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

/// `cam` panned parallel to its image plane by the smallest amount that
/// brings room point `p` inside NDC ±[`RETARGET_KEPT_NDC`] (the minimal
/// correction of the hard guarantee), or `None` when `p` is behind the eye.
fn minimal_pan(cam: &PbrCamera, p: [f64; 3]) -> Option<PbrCamera> {
    let v = apply(&cam.view, p);
    let w = -v[2];
    if w <= 1e-6 {
        return None;
    }
    let n = ndc(cam, p)?;
    let mut out = *cam;
    for (k, scale) in [
        (0usize, f64::from(cam.proj[0][0])),
        (1, f64::from(cam.proj[1][1])),
    ] {
        if n[k].abs() > RETARGET_KEPT_NDC {
            let excess = (n[k] - RETARGET_KEPT_NDC * n[k].signum()) * w / scale;
            out.view[3][k] = (f64::from(out.view[3][k]) - excess) as f32;
        }
    }
    Some(out)
}

/// max(|NDC x|, |NDC y|) of `p` under `cam` (infinite when behind).
fn ndc_max(cam: &PbrCamera, p: [f64; 3]) -> f64 {
    ndc(cam, p).map_or(f64::INFINITY, |n| n[0].abs().max(n[1].abs()))
}

/// A re-target scenario: the far ball's start (fractions of the plan width
/// and length) and its drift after the drain (m/s).
#[derive(Clone, Copy, Debug)]
struct Scenario {
    far: [f32; 2],
    drift: [f32; 2],
    /// A third ball beside the flippers also drains at t0. The rig can
    /// anticipate the next-lowest ball, but this skips that handoff.
    double_drain: bool,
}

/// The drain to a static ball near the top.
const DRAIN: Scenario = Scenario {
    far: [0.55, 0.85],
    drift: [0.0, 0.0],
    double_drain: false,
};

/// The balls of the re-target scenario `sc` at `tick` (`t0` is the drain):
/// one or two balls at the flippers and the far ball before, the far ball alone after;
/// it drifts at `sc.drift` m/s from `t0` on (clamped 2 cm inside the plan).
fn retarget_balls(f: &MachineFrame, tick: u64, t0: u64, sc: Scenario) -> Vec<BallState> {
    let drift = sc.drift;
    let (lo, hi) = f.plan;
    let (w, l) = (hi[0] - lo[0], hi[1] - lo[1]);
    let flippers = ball_at(lo[0] + 0.45 * w, lo[1] + 0.08 * l);
    let s = tick.saturating_sub(t0) as f32 * 0.001;
    let far = ball_at(
        (lo[0] + sc.far[0] * w + drift[0] * s).clamp(lo[0] + 0.02, hi[0] - 0.02),
        (lo[1] + sc.far[1] * l + drift[1] * s).clamp(lo[1] + 0.02, hi[1] - 0.02),
    );
    if tick < t0 && sc.double_drain {
        let second = ball_at(lo[0] + 0.55 * w, lo[1] + 0.09 * l);
        vec![flippers, second, far]
    } else if tick < t0 {
        vec![flippers, far]
    } else {
        vec![far]
    }
}

/// Per-frame result of the re-target check.
struct RetargetStats {
    extreme: u32,
    /// Non-extreme frames whose new tracked point was outside the previous
    /// camera's kept area: the guarantee had to move the eye within the
    /// cap.
    edge: u32,
    worst_nonextreme: f64,
    worst_extreme: f64,
}

/// Runs the re-target scenario on `preset` at `aspect`: settled with both
/// balls (tracking the one at the flippers) for 3 s, the flipper ball
/// drains at `t0 = 3000`, then 1.5 s of 60 Hz frames (alternating 16 and
/// 17 ms). Asserts, per frame (REQ-CAM-005, #456):
/// - the tracked (lowest) ball is inside NDC ±0.975 (the hard guarantee);
/// - a frame is extreme only when the new tracked point is outside the
///   previous camera's kept area AND it is a change of tracked ball (moved
///   more than 0.1 m) or faster than the cap (screen travel under the
///   previous camera above 0.028 × 60 × interval);
/// - every other frame moves at most 3 %;
/// - an extreme frame moves at most the minimal correction plus 3 % (the
///   bound recorded in DECISIONS.md "#118 KP-037 — Camera rig re-target
///   absorbed from #456"); the only change of tracked ball is the drain
///   frame, so any later extreme frame must be a fast one.
fn retarget_check(
    f: &MachineFrame,
    preset: CameraPreset,
    aspect: f32,
    sc: Scenario,
    what: &str,
) -> RetargetStats {
    let t0 = 3000u64;
    let mut rig = CameraRig::new(copy_frame(f), preset, aspect);
    rig.update(0, &retarget_balls(f, 0, t0, sc));
    let mut t = 0u64;
    while t < t0 - 16 {
        t += 16;
        rig.update(t, &retarget_balls(f, t, t0, sc));
    }
    let mut prev_cam = rig.camera();
    let mut prev_ball = p64(lowest(&retarget_balls(f, t, t0, sc)).position_m);
    let mut stats = RetargetStats {
        extreme: 0,
        edge: 0,
        worst_nonextreme: 0.0,
        worst_extreme: 0.0,
    };
    let mut k = 0u32;
    while t < t0 + 1500 {
        let dt = if k.is_multiple_of(2) { 16 } else { 17 };
        let next = t + dt;
        let balls = retarget_balls(f, next.max(t0), t0, sc);
        let next = next.max(t0);
        rig.update(next, &balls);
        let cam = rig.camera();
        let ball = p64(lowest(&balls).position_m);
        let br = room(f, ball);
        let interval = (next - t) as f64 * 0.001;
        // Hard guarantee on every frame.
        let m = ndc_max(&cam, br);
        assert!(
            m <= RETARGET_KEPT_NDC + NDC_TOL,
            "{what} t {next}: tracked ball at NDC max {m} (> {RETARGET_KEPT_NDC})"
        );
        let shift = frame_shift(f, &prev_cam, &cam);
        let outside = ndc_max(&prev_cam, br) > RETARGET_KEPT_NDC;
        let identity = dist(prev_ball, ball) > 0.1;
        let travel = match (ndc(&prev_cam, room(f, prev_ball)), ndc(&prev_cam, br)) {
            (Some(a), Some(b)) => {
                let dx = (b[0] - a[0]) * f64::from(aspect);
                0.5 * (dx * dx + (b[1] - a[1]).powi(2)).sqrt()
            }
            _ => f64::INFINITY,
        };
        let fast = travel > RETARGET_CAP_PER_S * interval;
        if outside && (identity || fast) {
            stats.extreme += 1;
            stats.worst_extreme = stats.worst_extreme.max(shift);
            let pan =
                minimal_pan(&prev_cam, br).map_or(f64::INFINITY, |c| frame_shift(f, &prev_cam, &c));
            assert!(
                shift <= pan + RETARGET_SHIFT_LIMIT,
                "{what} t {next}: extreme frame moved {shift}, more than the minimal correction {pan} + 3 %"
            );
            assert!(
                fast || next <= t0 + 17,
                "{what} t {next}: a change of tracked ball other than the drain"
            );
        } else {
            stats.edge += u32::from(outside);
            stats.worst_nonextreme = stats.worst_nonextreme.max(shift);
            assert!(
                shift <= RETARGET_SHIFT_LIMIT,
                "{what} t {next}: non-extreme frame moved {shift} (> 3 %); ball NDC under the previous camera {:?}, travel {travel}",
                ndc(&prev_cam, br)
            );
        }
        prev_cam = cam;
        prev_ball = ball;
        t = next;
        k += 1;
    }
    println!(
        "RETARGET {what}: extreme={} edge={} worst_extreme={:.4} worst_nonextreme={:.4}",
        stats.extreme, stats.edge, stats.worst_extreme, stats.worst_nonextreme
    );
    stats
}

/// REQ-CAM-005, #456 (KP-195): the tracked ball at the flippers drains and
/// the other ball, near the top, becomes the lowest. On every table, every
/// following preset and at 16:9 and 9:16: the new tracked ball is inside
/// NDC ±0.975 on every frame; no non-extreme frame moves more than 3 %;
/// the drain frame, when the far ball is outside the kept area, moves at
/// most the minimal correction plus 3 %; and some case exercises that
/// extreme frame. Run both a single drain and a simultaneous double drain.
#[test]
fn req_cam_005_retarget_drain_to_far_ball() {
    let mut extremes = 0;
    for name in TABLES {
        let f = table_frame(name);
        for p in FOLLOWING {
            for (an, a) in RETARGET_ASPECTS {
                let s = retarget_check(&f, p, a, DRAIN, &format!("{name} {p:?} {an} drain"));
                extremes += s.extreme;
                // Preserve the two-ball case and also force a genuine sudden
                // handoff when both lower balls drain within one update.
                let sc = Scenario {
                    double_drain: true,
                    ..DRAIN
                };
                let s = retarget_check(&f, p, a, sc, &format!("{name} {p:?} {an} double drain"));
                extremes += s.extreme;
            }
        }
    }
    assert!(extremes > 0, "no case exercised the extreme re-target");
}

/// REQ-CAM-005, #456: after the drain re-target leaves the far ball at or
/// near the edge of the kept area, the ball drifts outward (up the table,
/// and up and to either side, 0.25 to 1 m/s), the case of the recorded
/// frames that moved 3.2 % and 3.35 % before #456 (the in-frame correction
/// stacked on a full capped spring step; with the pre-#456 rig this sweep
/// has non-extreme Flipper Zone 16:9 frames of up to 3.54 %). Frames where
/// the ball outran the cap on screen are extreme (fast) by the recorded
/// rule. On the grey box and Apex Circuit, every following preset and at
/// 16:9 and 9:16, the in-frame
/// correction and the spring step share the cap: every non-extreme frame
/// moves at most 3 % and the ball stays inside NDC ±0.975. The sweep
/// exercises the guarantee on non-extreme frames (the ball outside the
/// previous camera's kept area without being a new or a fast ball).
#[test]
fn req_cam_005_retarget_slow_outward_drift_at_edge() {
    let mut edge = 0;
    for name in ["greybox", "apex_circuit"] {
        let f = table_frame(name);
        for p in FOLLOWING {
            for (an, a) in RETARGET_ASPECTS {
                // With the wider launch window a single drain may leave
                // room for every slow drift. Also lose both low balls at
                // once, with the remaining ball still rolling up the field.
                let pair = Scenario {
                    far: [0.55, 0.95],
                    drift: [0.0, 0.5],
                    double_drain: true,
                };
                edge += retarget_check(&f, p, a, pair, &format!("{name} {p:?} {an} {pair:?}")).edge;
                for far in [
                    [0.55f32, 0.85],
                    [0.1, 0.85],
                    [0.9, 0.85],
                    [0.3, 0.7],
                    [0.5, 0.55],
                ] {
                    for drift in [
                        [0.15f32, 0.2],
                        [0.0, 0.5],
                        [0.0, 1.0],
                        [0.4, 0.9],
                        [-0.4, 0.9],
                    ] {
                        let sc = Scenario {
                            far,
                            drift,
                            ..DRAIN
                        };
                        let s = retarget_check(&f, p, a, sc, &format!("{name} {p:?} {an} {sc:?}"));
                        edge += s.edge;
                    }
                }
            }
        }
    }
    assert!(
        edge > 0,
        "no frame exercised the guarantee without an extreme"
    );
}

/// REQ-CAM-005 frame-rate independence over the #456 re-target: the same
/// held balls (both, then the far ball alone after the drain) fed at 1 ms
/// steps and at 60 Hz (alternating 16 and 17 ms) give the same camera at
/// every 60 Hz sample within 1e-4 (the tolerance of
/// `req_cam_005_frame_rate_independent`), for every following preset at
/// 16:9 and 9:16, on the grey box and Apex Circuit.
#[test]
fn req_cam_005_retarget_frame_rate_independent() {
    for name in ["greybox", "apex_circuit"] {
        let f = table_frame(name);
        let t0 = 3000u64;
        for p in FOLLOWING {
            for (an, a) in RETARGET_ASPECTS {
                let mut fine = CameraRig::new(copy_frame(&f), p, a);
                fine.update(0, &retarget_balls(&f, 0, t0, DRAIN));
                advance(&mut fine, 0, t0 - 1, 1, &retarget_balls(&f, 0, t0, DRAIN));
                let mut coarse = fine.clone();
                let after = retarget_balls(&f, t0, t0, DRAIN);
                let (mut tf, mut tc) = (t0 - 1, t0 - 1);
                let mut k = 0u32;
                while tc < t0 + 1000 {
                    let next = tc + if k.is_multiple_of(2) { 16 } else { 17 };
                    coarse.update(next, &after);
                    while tf < next {
                        tf += 1;
                        fine.update(tf, &after);
                    }
                    let d = cam_diff(&fine.camera(), &coarse.camera());
                    assert!(
                        d <= 1e-4,
                        "{name} {p:?} {an} t {next}: 60 Hz vs 1 ms updates differ by {d}"
                    );
                    tc = next;
                    k += 1;
                }
            }
        }
    }
}
