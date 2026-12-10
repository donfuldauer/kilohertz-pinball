//! KP-020 / #100 Implementer integration test: the ball-following presets
//! on a recorded replay of each shipped table (SPEC §7.2 REQ-CAM-005,
//! test (d) of the brief).
//!
//! A played game (start, launches, flippers in a fixed rhythm, as
//! `apex_replay.rs`) is recorded with `pin_sim::replay::Recorder`, then the
//! recording is replayed on a fresh load. Snapshots are sampled at 60 Hz of
//! simulated time (every 16 and 17 ticks, alternating) and fed to a
//! [`CameraRig`] on each following preset at 16:9. For each preset: the
//! tracked ball (the lowest live ball) is in frame on 100 % of the frames,
//! inside the central 50 % (|NDC| ≤ 0.5 on both axes) on at least 95 %,
//! and no playfield point moves more than 3 % of the frame height between
//! two frames.

#[path = "profiler_support/mod.rs"]
mod profiler_support;
mod support;

use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame, TableVisuals, validate_table};
use pin_core::schema::cabinet::CabinetGeometry;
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

/// The lowest live ball of a snapshot (table frame).
fn lowest(s: &FrameStateSnapshot) -> Option<[f64; 3]> {
    s.balls()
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
    let mut failures = Vec::new();
    for p in [
        CameraPreset::FlipperZone,
        CameraPreset::FollowClose,
        CameraPreset::FollowWide,
    ] {
        let mut rig = CameraRig::new(f, p, 16.0 / 9.0);
        let (mut with_ball, mut in_frame, mut central) = (0u32, 0u32, 0u32);
        let mut worst_shift = 0.0f64;
        let mut worst_ndc = 0.0f64;
        let mut prev: Option<PbrCamera> = None;
        for s in &samples {
            rig.update(s.tick, s.balls());
            let cam = rig.camera();
            if let Some(b) = lowest(s) {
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
                worst_shift = worst_shift.max(sh);
            }
            prev = Some(cam);
        }
        let central_frac = f64::from(central) / f64::from(with_ball.max(1));
        println!(
            "CAMERA_REPLAY table={name} preset={:?} frames={} with_ball={with_ball} \
             in_frame={in_frame} central={central_frac:.4} worst_ndc={worst_ndc:.4} \
             worst_shift={worst_shift:.4}",
            p.name(),
            samples.len()
        );
        if with_ball <= 1000 {
            failures.push(format!(
                "{}: too few frames with a ball ({with_ball})",
                p.name()
            ));
        }
        if in_frame != with_ball {
            failures.push(format!("{}: ball left the frame", p.name()));
        }
        if central_frac < 0.95 {
            failures.push(format!("{}: central 50 % on {central_frac}", p.name()));
        }
        if worst_shift > 0.03 {
            failures.push(format!("{}: frame-to-frame shift {worst_shift}", p.name()));
        }
    }
    assert!(failures.is_empty(), "{name}: {failures:?}");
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
