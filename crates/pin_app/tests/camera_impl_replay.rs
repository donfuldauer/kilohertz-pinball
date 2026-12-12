//! KP-020 / #100 Implementer integration test: the ball-following presets
//! on a recorded replay of each shipped table (SPEC §7.2 REQ-CAM-005,
//! test (d) of the brief).
//!
//! A played game (start, launches, flippers in a fixed rhythm, as
//! `apex_replay.rs`) is recorded with `pin_sim::replay::Recorder`, then the
//! recording is replayed on a fresh load. Snapshots are sampled at 60 Hz of
//! simulated time (every 16 and 17 ticks, alternating) and fed to a
//! [`CameraRig`] on each following preset at 16:9 and 9:16. Captive
//! (`newton_ball`) balls are published as ordinary `balls` entries
//! (`pin_core::snapshot` docs), so they are removed before the rig sees a
//! snapshot, with the rule of `camera_spec_follow.rs`: REQ-CAM-005 tracks
//! the lowest *live* ball. For each preset and aspect: the tracked ball
//! is in frame on 100 % of the frames, inside the central 50 % (|NDC| ≤
//! 0.5 on both axes) on at least 95 %, and no playfield point moves more
//! than 3 % of the frame height between two frames (issue acceptance
//! criterion 2).

#[path = "profiler_support/mod.rs"]
mod profiler_support;
mod support;

use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame, TableVisuals, validate_table};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::schema::table::{MechKind, TableManifest};
use pin_core::snapshot::BallState;
use pin_core::{CabinetInput, FrameStateSnapshot, InputEvent, SimStep, TICK_NS};
use pin_render::pbr::math::PbrCamera;
use pin_sim::replay::{Recorder, Recording};
use pin_sim::{SimConfig, Simulation};
use std::path::{Path, PathBuf};

type Mat4 = [[f32; 4]; 4];

const PLAYED_TICKS: u64 = 60_000;

/// The inputs of tick `t` of the played game.
fn played_inputs(t: u64, out: &mut Vec<InputEvent>) {
    out.clear();
    let ts = t * TICK_NS;
    let mut b = |i: CabinetInput, p: bool| out.push(InputEvent::button(ts, i, p));
    match t {
        10 => b(CabinetInput::Start, true),
        40 => b(CabinetInput::Start, false),
        _ => {}
    }
    if t % 2500 == 1600 {
        b(CabinetInput::Launch, true);
    }
    if t % 2500 == 1630 {
        b(CabinetInput::Launch, false);
    }
    match t % 700 {
        100 => b(CabinetInput::LeftFlipper, true),
        180 => b(CabinetInput::LeftFlipper, false),
        350 => b(CabinetInput::RightFlipper, true),
        430 => b(CabinetInput::RightFlipper, false),
        _ => {}
    }
    if t % 20_000 == 10 {
        b(CabinetInput::Start, true);
    }
    if t % 20_000 == 40 {
        b(CabinetInput::Start, false);
    }
}

fn record(dir: &Path) -> Recording {
    let mut rec = Recorder::new(Simulation::load(dir, SimConfig::default()).unwrap());
    let mut buf = Vec::new();
    for t in 1..=PLAYED_TICKS {
        played_inputs(t, &mut buf);
        rec.step(&buf);
    }
    rec.finish().1
}

/// Replays `rec` on a fresh load of `dir` (one ball injected before each
/// tick of `injections`, as the recording run did), returning the
/// snapshots at the 60 Hz sample ticks (16, 33, 49, 66, ...).
fn replay_samples(dir: &Path, rec: &Recording, injections: &[u64]) -> Vec<FrameStateSnapshot> {
    let mut sim = Simulation::load(
        dir,
        SimConfig {
            seed: rec.seed,
            ..SimConfig::default()
        },
    )
    .unwrap();
    let mut out = *sim.snapshot();
    let mut scratch = Vec::new();
    let mut next = 0usize;
    let mut samples = Vec::new();
    let mut due = 16u64;
    let mut k = 0u64;
    let mut inj = 0usize;
    for tick in 1..=rec.ticks {
        while inj < injections.len() && injections[inj] == tick {
            sim.spawn_ball(
                profiler_support::INJECT_PROFILE,
                profiler_support::INJECT_POSITION_M,
                profiler_support::INJECT_VELOCITY_M_S,
            )
            .expect("inject a ball");
            inj += 1;
        }
        scratch.clear();
        while next < rec.events.len() && rec.events[next].0 <= tick {
            if rec.events[next].0 == tick {
                scratch.push(rec.events[next].1);
            }
            next += 1;
        }
        sim.step_1ms(tick, &scratch, &mut out);
        if tick == due {
            samples.push(out);
            k += 1;
            due += if k.is_multiple_of(2) { 16 } else { 17 };
        }
    }
    samples
}

fn apply(m: &Mat4, p: [f64; 3]) -> [f64; 4] {
    let mut o = [0.0f64; 4];
    for (r, v) in o.iter_mut().enumerate() {
        *v = f64::from(m[0][r]) * p[0]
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

/// Largest screen displacement (fraction of the frame height) of the
/// playfield-plane points of a 61 × 61 grid over the plan grown by 0.6 m
/// that are in frame in both cameras.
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

/// A captive-ball path: (start, unit direction, length), metres.
type CaptivePath = ([f32; 2], [f32; 2], f32);

/// The captive-ball paths of the `newton_ball` mechs of the bundle in `dir`
/// (its `table.toml`), as `camera_spec_follow.rs` reads them.
fn captive_paths(dir: &Path) -> Vec<CaptivePath> {
    let text = std::fs::read_to_string(dir.join("table.toml")).expect("table.toml");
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
/// The same rule as `camera_spec_follow.rs`.
fn is_captive(paths: &[CaptivePath], b: &BallState) -> bool {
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

/// The live balls of a snapshot: every published ball except captive ones.
fn live_balls(s: &FrameStateSnapshot, paths: &[CaptivePath]) -> Vec<BallState> {
    s.balls()
        .iter()
        .filter(|b| !is_captive(paths, b))
        .copied()
        .collect()
}

/// How far the backbox intrudes into the frame and whether its front-face
/// centre projects inside it. The intrusion is measured as in
/// `camera_spec_common.rs`: the bounding rectangle of the projected corners
/// in front of the eye, clipped to the frame; its smaller side in
/// frame-height units (0 when it misses the frame).
fn backbox_intrusion(f: &MachineFrame, cam: &PbrCamera) -> (f64, bool) {
    let (lo, hi) = (
        f.backbox_box.0.map(f64::from),
        f.backbox_box.1.map(f64::from),
    );
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    let mut any = false;
    for i in 0..8 {
        let p = [
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ];
        if let Some(n) = ndc(cam, p) {
            any = true;
            x0 = x0.min(n[0]);
            x1 = x1.max(n[0]);
            y0 = y0.min(n[1]);
            y1 = y1.max(n[1]);
        }
    }
    let (cx0, cx1, cy0, cy1) = (x0.max(-1.0), x1.min(1.0), y0.max(-1.0), y1.min(1.0));
    let intrusion = if !any || cx0 >= cx1 || cy0 >= cy1 {
        0.0
    } else {
        ((cx1 - cx0) / 2.0 * f64::from(cam.aspect)).min((cy1 - cy0) / 2.0)
    };
    let centre = [0.5 * (lo[0] + hi[0]), lo[1], 0.5 * (lo[2] + hi[2])];
    let centre_in = ndc(cam, centre).is_some_and(|n| n[0].abs() <= 1.0 && n[1].abs() <= 1.0);
    (intrusion, centre_in)
}

/// The lowest of `balls` (table frame).
fn lowest(balls: &[BallState]) -> Option<[f64; 3]> {
    balls
        .iter()
        .map(|b| b.position_m.map(f64::from))
        .filter(|p| p.iter().all(|v| v.is_finite()))
        .fold(None, |best: Option<[f64; 3]>, p| match best {
            Some(q) if q[1] <= p[1] => Some(q),
            _ => Some(p),
        })
}

/// The recording of a table: the closed-loop scripted player of the 7.1
/// soak (`profiler_support::record`, with its scheduled ball injections on
/// the single-ball Apex Circuit) on the three 6.x tables, the fixed rhythm
/// of [`played_inputs`] on the grey box.
fn recording_of(name: &str, dir: &Path) -> (Recording, Vec<u64>) {
    use profiler_support::Table;
    let table = match name {
        "apex_circuit" => Some(Table::Apex),
        "sky_deck" => Some(Table::SkyDeck),
        "feature_lab" => Some(Table::FeatureLab),
        _ => None,
    };
    match table {
        Some(t) => {
            let r = profiler_support::record(t, PLAYED_TICKS);
            (r.stream.recording, r.stream.injections)
        }
        None => (record(dir), Vec::new()),
    }
}

fn check_table(name: &'static str, dir: PathBuf) {
    let (plan, pitch) = {
        let d = dir.clone();
        support::on_big_stack(move || {
            let checked = validate_table(&d).unwrap();
            let v = TableVisuals::of(&checked);
            (v.plan_bounds(), v.pitch_deg)
        })
    };
    let samples = {
        let d = dir.clone();
        support::on_big_stack(move || {
            let (rec, injections) = recording_of(name, &d);
            replay_samples(&d, &rec, &injections)
        })
    };
    let f = MachineFrame::from_table(plan, pitch, &CabinetGeometry::default_preset().unwrap());
    let paths = captive_paths(&dir);
    let live: Vec<(u64, Vec<BallState>)> = samples
        .iter()
        .map(|s| (s.tick, live_balls(s, &paths)))
        .collect();
    let captive_seen: usize = samples
        .iter()
        .zip(&live)
        .map(|(s, (_, l))| s.balls().len() - l.len())
        .sum();
    assert!(
        paths.is_empty() || captive_seen > 0,
        "{name}: the table has a newton_ball but no captive ball was filtered"
    );
    let mut failures = Vec::new();
    for (aspect, an) in [(16.0f32 / 9.0, "16:9"), (9.0 / 16.0, "9:16")] {
        for p in [
            CameraPreset::FlipperZone,
            CameraPreset::FollowClose,
            CameraPreset::FollowWide,
        ] {
            check_preset(name, &f, &live, p, aspect, an, &mut failures);
        }
    }
    assert!(failures.is_empty(), "{name}: {failures:?}");
}

/// The replay checks of one preset at one aspect on the live-ball feed.
fn check_preset(
    name: &str,
    f: &MachineFrame,
    live: &[(u64, Vec<BallState>)],
    p: CameraPreset,
    aspect: f32,
    an: &str,
    failures: &mut Vec<String>,
) {
    let f = *f;
    {
        let mut rig = CameraRig::new(f, p, aspect);
        let (mut with_ball, mut in_frame, mut central) = (0u32, 0u32, 0u32);
        let mut worst_shift = 0.0f64;
        let mut worst_tick = 0u64;
        let mut worst_ndc = 0.0f64;
        let mut worst_backbox = 0.0f64;
        let mut backbox_centre_in = 0u32;
        let mut backbox_over = 0u32;
        let mut prev: Option<PbrCamera> = None;
        for (tick, balls) in live {
            rig.update(*tick, balls);
            let cam = rig.camera();
            let (bb, bc) = backbox_intrusion(&f, &cam);
            if let Some(b) = lowest(balls) {
                worst_backbox = worst_backbox.max(bb);
                backbox_over += u32::from(bb > 0.05);
                backbox_centre_in += u32::from(bc);
                with_ball += 1;
                let n = ndc(&cam, room(&f, b));
                if let Some(n) = n {
                    let m = n[0].abs().max(n[1].abs());
                    worst_ndc = worst_ndc.max(m);
                    if m <= 1.0 {
                        in_frame += 1;
                    }
                    if m <= 0.5 {
                        central += 1;
                    }
                }
            }
            if let Some(pc) = prev {
                let sh = frame_shift(&f, &pc, &cam);
                if sh > worst_shift {
                    worst_shift = sh;
                    worst_tick = *tick;
                }
            }
            prev = Some(cam);
        }
        let central_frac = f64::from(central) / f64::from(with_ball.max(1));
        println!(
            "CAMERA_REPLAY table={name} aspect={an} preset={:?} frames={} with_ball={with_ball} \
             in_frame={in_frame} central={central_frac:.4} worst_ndc={worst_ndc:.4} \
             worst_shift={worst_shift:.4} (tick {worst_tick}) backbox_max={worst_backbox:.3} \
             backbox_over_5pc={backbox_over} backbox_centre_in={backbox_centre_in}",
            p.name(),
            live.len()
        );
        let tag = format!("{} {an}", p.name());
        if with_ball <= 1000 {
            failures.push(format!("{tag}: too few frames with a ball ({with_ball})"));
        }
        if in_frame != with_ball {
            failures.push(format!("{tag}: ball left the frame"));
        }
        if central_frac < 0.95 {
            failures.push(format!("{tag}: central 50 % on {central_frac}"));
        }
        if worst_shift > 0.03 {
            failures.push(format!("{tag}: frame-to-frame shift {worst_shift}"));
        }
    }
}

/// REQ-CAM-005 (d) on the grey box.
#[test]
fn req_cam_005_replay_follow_greybox() {
    check_table("greybox", support::greybox_bundle().to_path_buf());
}

/// REQ-CAM-005 (d) on Apex Circuit.
#[test]
fn req_cam_005_replay_follow_apex_circuit() {
    check_table(
        "apex_circuit",
        profiler_support::Table::Apex.bundle().to_path_buf(),
    );
}

/// REQ-CAM-005 (d) on Sky Deck.
#[test]
fn req_cam_005_replay_follow_sky_deck() {
    check_table(
        "sky_deck",
        profiler_support::Table::SkyDeck.bundle().to_path_buf(),
    );
}

/// REQ-CAM-005 (d) on Feature Lab.
#[test]
fn req_cam_005_replay_follow_feature_lab() {
    check_table(
        "feature_lab",
        profiler_support::Table::FeatureLab.bundle().to_path_buf(),
    );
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
/// the Apex Circuit Newton mech (position (330, 450) mm, angle 90 degrees,
/// length 50 mm). The live ball of the v2 replay at tick 14421, crossing
/// (330.45, 406.78) mm at (1.125, -0.585) m/s, 43 mm below the path's start,
/// is not captive (the old both-ways rule dropped it); the captive ball at
/// (330, 498.9) mm moving along the path is.
#[test]
fn req_cam_005_is_captive_apex_newton_path() {
    let dir = profiler_support::Table::Apex.bundle().to_path_buf();
    let paths = captive_paths(&dir);
    assert_eq!(paths.len(), 1, "one newton_ball mech: {paths:?}");
    let (p, d, l) = paths[0];
    assert!((p[0] - 0.330).abs() < 1e-6 && (p[1] - 0.450).abs() < 1e-6);
    assert!(d[0].abs() < 1e-6 && (d[1] - 1.0).abs() < 1e-6);
    assert!((l - 0.050).abs() < 1e-6);
    let live = moving_ball([0.33045, 0.40678, 0.0135], [1.125, -0.585, 0.0]);
    assert!(!is_captive(&paths, &live), "a live ball below the path");
    let captive = moving_ball([0.33, 0.4989, 0.0135], [0.0, -0.067, 0.0]);
    assert!(is_captive(&paths, &captive), "the Newton ball on its path");
    // On the path but moving across it: a live ball.
    let crossing = moving_ball([0.33, 0.47, 0.0135], [0.5, 0.0, 0.0]);
    assert!(!is_captive(&paths, &crossing));
}
