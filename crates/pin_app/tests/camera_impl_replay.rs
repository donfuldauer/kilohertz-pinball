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
//! criterion 2), except on the extreme frames where the recorded rule
//! lets the in-frame guarantee win (DECISIONS.md "Follow windows: the
//! compromise": "At the extreme (a ball faster than the cap allows, a
//! teleport, a new lowest ball far away), the in-frame guarantee wins and
//! that frame may move by more than 3 %."). Those frames are found by
//! [`classify_frame`] from the snapshots alone, counted, bounded per table
//! and never allowed to follow each other for more than
//! [`MAX_EXEMPT_RUN`] frames (DECISIONS.md "#118 KP-037 — Camera replay
//! test applies the recorded REQ-CAM-005 extreme-case rule"; the rig's
//! per-tick budget that keeps every other frame under the cap is
//! "#118 KP-037 — Camera rig re-target absorbed from #456").

#[path = "profiler_support/mod.rs"]
mod profiler_support;
mod support;

use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame, TableVisuals, validate_table};
use pin_core::profiles::{BUILTIN_PROFILE_NAMES, builtin_profile};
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

/// The SPEC limit of REQ-CAM-005: a non-extreme frame moves no playfield
/// point by more than 3 % of the frame height.
const SHIFT_LIMIT: f64 = 0.03;

/// The rig's hard in-frame bound: it keeps the tracked ball inside NDC
/// ±this on both axes. Mirrors the private `BALL_GUARANTEE_NDC` of
/// `crates/pin_app/src/orchestrator/view/camera.rs` (0.975); a ball
/// outside it under the previous camera forces the guarantee to move the
/// eye.
const BALL_GUARANTEE_NDC: f64 = 0.975;

/// The rig's design speed cap, frame heights per second. Mirrors the
/// private `CAP_FRAME_HEIGHTS_PER_S` of
/// `crates/pin_app/src/orchestrator/view/camera.rs` (2.8 % of the frame
/// height per 1/60 s). A tracked point whose on-screen travel over a frame
/// exceeds this times the frame interval is "faster than the cap allows".
const CAP_FRAME_HEIGHTS_PER_S: f64 = 0.028 * 60.0;

/// The longest run of consecutive exempt frames allowed (brief limit 2):
/// a single re-target of the in-frame guarantee is one frame, a fast ball
/// that stays ahead of the cap for two samples is two.
const MAX_EXEMPT_RUN: u32 = 2;

/// Why a frame may move by more than 3 % of the frame height
/// (DECISIONS.md "Follow windows: the compromise", the extreme cases).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exempt {
    /// The tracked (lowest live) ball changed: the tracked point jumped
    /// further than any single ball can travel in the interval, the
    /// previous tracked ball is gone, or a ball appeared where there was
    /// none ("a teleport, a new lowest ball far away").
    Identity,
    /// The same ball, travelling on screen (under the previous camera)
    /// faster than the cap allows ("a ball faster than the cap allows").
    Fast,
}

/// The largest diameter (m) of the built-in ball profiles (SPEC §3.2): the
/// slack a "same ball" track is given on top of `interval × speed bound`.
fn max_ball_diameter_m() -> f64 {
    BUILTIN_PROFILE_NAMES
        .iter()
        .filter_map(|n| builtin_profile(n))
        .map(|p| f64::from(p.diameter_m))
        .fold(0.0, f64::max)
}

/// The farthest (m) one ball can be from where it was `dt_s` seconds
/// earlier when no ball goes faster than `speed_bound_m_s`: `dt × v` plus
/// one ball diameter of slack. Non-finite or negative inputs count as 0.
fn track_reach_m(dt_s: f64, speed_bound_m_s: f64) -> f64 {
    let pos = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    pos(dt_s) * pos(speed_bound_m_s) + max_ball_diameter_m()
}

/// On-screen travel (frame heights, as [`frame_shift`] measures it: half
/// the NDC displacement with x scaled by the aspect) of the table-frame
/// point moving from `a` to `b`, both seen by `cam`. `f64::INFINITY` when
/// either point is behind the eye or the result is not finite.
fn screen_travel(f: &MachineFrame, cam: &PbrCamera, a: [f64; 3], b: [f64; 3]) -> f64 {
    match (ndc(cam, room(f, a)), ndc(cam, room(f, b))) {
        (Some(na), Some(nb)) => {
            let dx = (nb[0] - na[0]) * f64::from(cam.aspect);
            let dy = nb[1] - na[1];
            let d = 0.5 * (dx * dx + dy * dy).sqrt();
            if d.is_finite() { d } else { f64::INFINITY }
        }
        _ => f64::INFINITY,
    }
}

/// Distance (m) between two table-frame points.
fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The recorded REQ-CAM-005 extreme-case rule (DECISIONS.md "Follow
/// windows: the compromise"), as a pure function of the previous sample's
/// camera `prev_cam`, the previous sample `(tick, live balls)` and the
/// current one. Returns the reason the frame may move by more than 3 %,
/// or `None` when it must stay under the cap.
///
/// 1. The new tracked point (the lowest live ball of `cur`) must lie
///    outside the area the previous camera kept: its NDC under `prev_cam`
///    has `max(|x|, |y|) >` [`BALL_GUARANTEE_NDC`], or it is behind the
///    eye. Only then does the in-frame guarantee have to move the eye;
///    any other frame is never exempt. No tracked ball in `cur`: never
///    exempt.
/// 2. [`Exempt::Identity`] when there was no tracked ball before, when the
///    tracked point moved further than [`track_reach_m`] of the interval
///    and `speed_bound_m_s`, or when no live ball of `cur` is within that
///    reach of the previous tracked point (the tracked ball is gone).
/// 3. Otherwise (the same ball) [`Exempt::Fast`] when its on-screen travel
///    under `prev_cam` ([`screen_travel`]) exceeds
///    [`CAP_FRAME_HEIGHTS_PER_S`] times the interval.
/// 4. Otherwise `None`.
///
/// Deterministic (no state, fixed iteration order); non-finite ball
/// positions are ignored as [`lowest`] ignores them.
fn classify_frame(
    f: &MachineFrame,
    prev_cam: &PbrCamera,
    prev: (u64, &[BallState]),
    cur: (u64, &[BallState]),
    speed_bound_m_s: f64,
) -> Option<Exempt> {
    let new = lowest(cur.1)?;
    let kept = ndc(prev_cam, room(f, new))
        .is_some_and(|n| n[0].abs().max(n[1].abs()) <= BALL_GUARANTEE_NDC);
    if kept {
        return None;
    }
    let Some(old) = lowest(prev.1) else {
        return Some(Exempt::Identity);
    };
    let dt_s = cur.0.saturating_sub(prev.0) as f64 * 1e-3;
    let reach = track_reach_m(dt_s, speed_bound_m_s);
    let d = dist(old, new);
    let jumped = d.is_nan() || d > reach;
    let gone = !cur.1.iter().any(|b| {
        let p = b.position_m.map(f64::from);
        p.iter().all(|v| v.is_finite()) && dist(old, p) <= reach
    });
    if jumped || gone {
        return Some(Exempt::Identity);
    }
    (screen_travel(f, prev_cam, old, new) > CAP_FRAME_HEIGHTS_PER_S * dt_s).then_some(Exempt::Fast)
}

/// The largest finite speed (m/s) of any live ball in the feed: the ball
/// speed bound of [`classify_frame`] (the simulation has no global ball
/// speed limit; DECISIONS.md "#118 KP-037 — Camera replay test applies
/// the recorded REQ-CAM-005 extreme-case rule").
fn feed_speed_bound(live: &[(u64, Vec<BallState>)]) -> f64 {
    live.iter()
        .flat_map(|(_, bs)| bs.iter())
        .map(|b| {
            let v = b.velocity_m_s.map(f64::from);
            (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
        })
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max)
}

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

/// The replay checks of one table: `max_exempt` bounds the exempt frames
/// of every preset and aspect (see the per-table constants).
fn check_table(name: &'static str, dir: PathBuf, max_exempt: u32) {
    let (plan, pitch, feed) = {
        let d = dir.clone();
        support::on_big_stack(move || {
            let checked = validate_table(&d).unwrap();
            let v = TableVisuals::of(&checked);
            (v.plan_bounds(), v.pitch_deg, v.parts.camera_feed)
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
    for (sample, (tick, expected)) in samples.iter().zip(&live) {
        assert_eq!(
            feed.live(sample),
            expected,
            "{name}: camera input at tick {tick}"
        );
    }
    let captive_seen: usize = samples
        .iter()
        .zip(&live)
        .map(|(s, (_, l))| s.balls().len() - l.len())
        .sum();
    assert!(
        paths.is_empty() || captive_seen > 0,
        "{name}: the table has a newton_ball but no captive ball was filtered"
    );
    let speed_bound = feed_speed_bound(&live);
    println!("CAMERA_REPLAY_FEED table={name} speed_bound_m_s={speed_bound:.3}");
    let mut failures = Vec::new();
    for (aspect, an) in [(16.0f32 / 9.0, "16:9"), (9.0 / 16.0, "9:16")] {
        for p in [
            CameraPreset::FlipperZone,
            CameraPreset::FollowClose,
            CameraPreset::FollowWide,
        ] {
            check_preset(
                name,
                &f,
                &live,
                (p, aspect, an),
                (speed_bound, max_exempt),
                &mut failures,
            );
        }
    }
    assert!(failures.is_empty(), "{name}: {failures:?}");
}

/// The replay checks of one preset at one aspect on the live-ball feed.
/// `view` is (preset, aspect, aspect name); `rule` is (ball speed bound of
/// [`classify_frame`], the table's maximum exempt-frame count).
fn check_preset(
    name: &str,
    f: &MachineFrame,
    live: &[(u64, Vec<BallState>)],
    view: (CameraPreset, f32, &str),
    rule: (f64, u32),
    failures: &mut Vec<String>,
) {
    let (p, aspect, an) = view;
    let (speed_bound, max_exempt) = rule;
    let f = *f;
    {
        let mut rig = CameraRig::new(f, p, aspect);
        let (mut with_ball, mut in_frame, mut central) = (0u32, 0u32, 0u32);
        // Non-exempt frames: the 3 % cap. Exempt frames: counted by
        // reason, their worst shift reported, their runs bounded.
        let (mut worst_shift, mut worst_tick) = (0.0f64, 0u64);
        let (mut worst_exempt, mut worst_exempt_tick) = (0.0f64, 0u64);
        let (mut n_identity, mut n_fast) = (0u32, 0u32);
        let (mut run, mut max_run) = (0u32, 0u32);
        let mut after_exempt_over = 0u32;
        let mut prev_exempt = false;
        let mut prev_feed: Option<(u64, &[BallState])> = None;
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
            if let (Some(pc), Some(pf)) = (prev, prev_feed) {
                let sh = frame_shift(&f, &pc, &cam);
                match classify_frame(&f, &pc, pf, (*tick, balls), speed_bound) {
                    Some(reason) => {
                        match reason {
                            Exempt::Identity => n_identity += 1,
                            Exempt::Fast => {
                                n_fast += 1;
                                // On these shipped replays even a rapid launch
                                // after a handoff must stay smooth in Flipper Zone.
                                if p == CameraPreset::FlipperZone && sh > SHIFT_LIMIT {
                                    failures.push(format!(
                                        "{name} aspect={aspect}: fast Flipper Zone shift {sh} (tick {tick})"
                                    ));
                                }
                            }
                        }
                        run += 1;
                        max_run = max_run.max(run);
                        println!(
                            "CAMERA_REPLAY_EXEMPT table={name} aspect={an} preset={:?} \
                             tick={tick} reason={reason:?} shift={sh:.4}",
                            p.name()
                        );
                        if sh > worst_exempt {
                            worst_exempt = sh;
                            worst_exempt_tick = *tick;
                        }
                        prev_exempt = true;
                    }
                    None => {
                        if sh > SHIFT_LIMIT {
                            // The evidence a reviewer needs for a frame the
                            // rule does not cover.
                            let (old, new) = (lowest(pf.1), lowest(balls));
                            let n = new.and_then(|b| ndc(&pc, room(&f, b)));
                            let travel = match (old, new) {
                                (Some(a), Some(b)) => screen_travel(&f, &pc, a, b),
                                _ => f64::NAN,
                            };
                            let dt_s = tick.saturating_sub(pf.0) as f64 * 1e-3;
                            println!(
                                "CAMERA_REPLAY_OVER table={name} aspect={an} preset={:?} \
                                 tick={tick} shift={sh:.4} prev_tracked={old:?} \
                                 new_tracked={new:?} new_ndc_prev_cam={n:?} \
                                 travel={travel:.4} cap_allows={:.4}",
                                p.name(),
                                CAP_FRAME_HEIGHTS_PER_S * dt_s
                            );
                        }
                        if sh > worst_shift {
                            worst_shift = sh;
                            worst_tick = *tick;
                        }
                        after_exempt_over += u32::from(prev_exempt && sh > SHIFT_LIMIT);
                        run = 0;
                        prev_exempt = false;
                    }
                }
            }
            prev = Some(cam);
            prev_feed = Some((*tick, balls.as_slice()));
        }
        let central_frac = f64::from(central) / f64::from(with_ball.max(1));
        let exempt = n_identity + n_fast;
        println!(
            "CAMERA_REPLAY table={name} aspect={an} preset={:?} frames={} with_ball={with_ball} \
             in_frame={in_frame} central={central_frac:.4} worst_ndc={worst_ndc:.4} \
             worst_nonexempt_shift={worst_shift:.4} (tick {worst_tick}) \
             exempt_frames={exempt} (identity {n_identity}, fast {n_fast}, max_run {max_run}) \
             worst_exempt_shift={worst_exempt:.4} (tick {worst_exempt_tick}) \
             backbox_max={worst_backbox:.3} backbox_over_5pc={backbox_over} \
             backbox_centre_in={backbox_centre_in}",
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
        if worst_shift > SHIFT_LIMIT {
            failures.push(format!(
                "{tag}: non-exempt frame-to-frame shift {worst_shift} (tick {worst_tick})"
            ));
        }
        if after_exempt_over > 0 {
            failures.push(format!(
                "{tag}: {after_exempt_over} frames after an exempt frame over the cap"
            ));
        }
        if exempt > max_exempt {
            failures.push(format!(
                "{tag}: {exempt} exempt frames (identity {n_identity}, fast {n_fast}), \
                 at most {max_exempt}"
            ));
        }
        if max_run > MAX_EXEMPT_RUN {
            failures.push(format!(
                "{tag}: {max_run} consecutive exempt frames, at most {MAX_EXEMPT_RUN}"
            ));
        }
    }
}

/// Most exempt frames per preset and aspect on the grey box: 0. Its
/// recording is single-ball and no frame of any of the six views has the
/// new tracked point outside the previous camera's kept area (measured:
/// 0 exempt frames on every view).
const MAX_EXEMPT_GREYBOX: u32 = 0;

/// Keep the three-frame ceiling established by #456. The newer stream
/// includes a handoff from a draining ball to a fast launch on the other
/// side, which must also meet the Flipper Zone shift check above.
const MAX_EXEMPT_APEX_CIRCUIT: u32 = 3;

/// Most exempt frames per preset and aspect on Sky Deck: 0 (measured: 0
/// on every view).
const MAX_EXEMPT_SKY_DECK: u32 = 0;

/// Most exempt frames per preset and aspect on Feature Lab: 0 (measured:
/// 0 on every view).
const MAX_EXEMPT_FEATURE_LAB: u32 = 0;

/// REQ-CAM-005 (d) on the grey box.
#[test]
fn req_cam_005_replay_follow_greybox() {
    check_table(
        "greybox",
        support::greybox_bundle().to_path_buf(),
        MAX_EXEMPT_GREYBOX,
    );
}

/// REQ-CAM-005 (d) on Apex Circuit.
#[test]
fn req_cam_005_replay_follow_apex_circuit() {
    check_table(
        "apex_circuit",
        profiler_support::Table::Apex.bundle().to_path_buf(),
        MAX_EXEMPT_APEX_CIRCUIT,
    );
}

/// REQ-CAM-005 (d) on Sky Deck.
#[test]
fn req_cam_005_replay_follow_sky_deck() {
    check_table(
        "sky_deck",
        profiler_support::Table::SkyDeck.bundle().to_path_buf(),
        MAX_EXEMPT_SKY_DECK,
    );
}

/// REQ-CAM-005 (d) on Feature Lab.
#[test]
fn req_cam_005_replay_follow_feature_lab() {
    check_table(
        "feature_lab",
        profiler_support::Table::FeatureLab.bundle().to_path_buf(),
        MAX_EXEMPT_FEATURE_LAB,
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

/// A table frame for the classifier checks: a 0.51 m × 1.07 m playfield at
/// 6.5 degrees in the default cabinet.
fn test_frame() -> MachineFrame {
    MachineFrame::from_table(
        ([0.0, 0.0], [0.51, 1.07]),
        6.5,
        &CabinetGeometry::default_preset().unwrap(),
    )
}

/// The camera of a `preset` rig at `aspect` settled on a ball at `at`
/// (table frame, m): 2 s of updates at 60 Hz.
fn settled_camera(f: &MachineFrame, preset: CameraPreset, aspect: f32, at: [f32; 2]) -> PbrCamera {
    let mut rig = CameraRig::new(*f, preset, aspect);
    let ball = [moving_ball([at[0], at[1], 0.0135], [0.0; 3])];
    for k in 0..=120u64 {
        rig.update(k * 1000 / 60, &ball);
    }
    rig.camera()
}

/// `max(|x|, |y|)` of the NDC of table point `p` under `cam` (infinite
/// behind the eye).
fn ndc_max(f: &MachineFrame, cam: &PbrCamera, p: [f64; 3]) -> f64 {
    ndc(cam, room(f, p)).map_or(f64::INFINITY, |n| n[0].abs().max(n[1].abs()))
}

/// The smallest table y (1 mm steps from `y0` up the table at `x`) whose
/// point leaves the kept area of `cam`.
fn kept_edge_y(f: &MachineFrame, cam: &PbrCamera, x: f64, y0: f64) -> f64 {
    (0..3000)
        .map(|k| y0 + f64::from(k) * 0.001)
        .find(|&y| ndc_max(f, cam, [x, y, 0.0135]) > BALL_GUARANTEE_NDC)
        .expect("the kept area ends within 3 m")
}

/// A resting ball at table point `(x, y)` (m).
fn ball_at(x: f32, y: f32) -> BallState {
    moving_ball([x, y, 0.0135], [0.0; 3])
}

/// The Feature Lab left outlane at tick 39435 handed off to a ball in
/// the opposite shooter lane at tick 39451. A fresh serve must already
/// be visible in portrait before the spring starts to pan. Mirror the
/// handoff so neither side gets special treatment.
#[test]
fn req_cam_005_portrait_outlane_to_opposite_serve() {
    let f = MachineFrame::from_table(
        ([0.0, 0.0], [0.584, 1.07]),
        6.5,
        &CabinetGeometry::default_preset().unwrap(),
    );
    for (drain, serve) in [(0.016, 0.562), (0.568, 0.022)] {
        let mut rig = CameraRig::new(f, CameraPreset::FollowClose, 9.0 / 16.0);
        for k in 0..=120u64 {
            rig.update(k * 1000 / 60, &[ball_at(drain, 0.336)]);
        }
        let mut prev = rig.camera();
        let point = [f64::from(serve), 0.158, 0.0135];
        assert!(ndc_max(&f, &prev, point) <= BALL_GUARANTEE_NDC);
        for k in 121..=180u64 {
            rig.update(k * 1000 / 60, &[ball_at(serve, 0.158)]);
            let cam = rig.camera();
            assert!(ndc_max(&f, &cam, point) <= BALL_GUARANTEE_NDC);
            assert!(frame_shift(&f, &prev, &cam) <= SHIFT_LIMIT);
            prev = cam;
        }
    }
}

/// REQ-CAM-005 extreme case "a new lowest ball far away": the tracked ball
/// drains (it is gone from the current sample) and the other ball, near
/// the top and outside the previous Flipper Zone camera's kept area,
/// becomes the lowest. Exempt, reason Identity.
#[test]
fn req_cam_005_classifier_drain_is_identity() {
    let f = test_frame();
    let cam = settled_camera(&f, CameraPreset::FlipperZone, 16.0 / 9.0, [0.255, 0.20]);
    let prev = [ball_at(0.255, 0.20), ball_at(0.30, 1.00)];
    let cur = [ball_at(0.30, 1.00)];
    assert!(ndc_max(&f, &cam, [0.30, 1.00, 0.0135]) > BALL_GUARANTEE_NDC);
    assert_eq!(
        classify_frame(&f, &cam, (1000, &prev), (1017, &cur), 5.0),
        Some(Exempt::Identity)
    );
    // A ball appearing where there was none, outside the kept area: the
    // same reason.
    assert_eq!(
        classify_frame(&f, &cam, (1000, &[]), (1017, &cur), 5.0),
        Some(Exempt::Identity)
    );
}

/// REQ-CAM-005 extreme case "a ball faster than the cap allows": one ball
/// on a continuous track (within the speed-bound reach) that leaves the
/// previous camera's kept area and travels on screen more than the cap
/// allows in the interval. Exempt, reason Fast.
#[test]
fn req_cam_005_classifier_fast_ball_is_fast() {
    let f = test_frame();
    let cam = settled_camera(&f, CameraPreset::FollowClose, 16.0 / 9.0, [0.255, 0.20]);
    let edge = kept_edge_y(&f, &cam, 0.255, 0.20);
    let (old, new) = (edge - 0.06, edge + 0.01);
    let travel = screen_travel(&f, &cam, [0.255, old, 0.0135], [0.255, new, 0.0135]);
    assert!(travel > CAP_FRAME_HEIGHTS_PER_S * 0.017, "travel {travel}");
    let prev = [ball_at(0.255, old as f32)];
    let cur = [ball_at(0.255, new as f32)];
    // 70 mm in 17 ms is 4.1 m/s: inside the 5 m/s reach.
    assert!(new - old <= track_reach_m(0.017, 5.0));
    assert_eq!(
        classify_frame(&f, &cam, (1000, &prev), (1017, &cur), 5.0),
        Some(Exempt::Fast)
    );
    // The same move with the ball just inside the kept area: not exempt.
    let inside = [ball_at(0.255, (edge - 0.005) as f32)];
    assert_eq!(
        classify_frame(&f, &cam, (1000, &prev), (1017, &inside), 5.0),
        None
    );
}

/// REQ-CAM-005: an ordinary frame (one ball rolling 10 mm in 17 ms, well
/// inside the kept area) is never exempt; nor is a frame with no ball.
#[test]
fn req_cam_005_classifier_normal_frame_not_exempt() {
    let f = test_frame();
    for (preset, aspect) in [
        (CameraPreset::FlipperZone, 16.0f32 / 9.0),
        (CameraPreset::FollowClose, 9.0 / 16.0),
        (CameraPreset::FollowWide, 16.0 / 9.0),
    ] {
        let cam = settled_camera(&f, preset, aspect, [0.255, 0.20]);
        let prev = [ball_at(0.255, 0.20)];
        let cur = [ball_at(0.262, 0.207)];
        assert_eq!(
            classify_frame(&f, &cam, (1000, &prev), (1017, &cur), 5.0),
            None,
            "{preset:?}"
        );
        assert_eq!(
            classify_frame(&f, &cam, (1000, &prev), (1017, &[]), 5.0),
            None
        );
    }
}

/// REQ-CAM-005 rule (a): a change of the tracked ball to one far away
/// that is still inside the previous camera's kept area is not exempt (the
/// in-frame guarantee does not have to move the eye).
#[test]
fn req_cam_005_classifier_far_jump_inside_kept_area_not_exempt() {
    let f = test_frame();
    let cam = settled_camera(&f, CameraPreset::FollowWide, 16.0 / 9.0, [0.255, 0.20]);
    let (a, b) = ([0.10, 0.20, 0.0135], [0.40, 0.30, 0.0135]);
    assert!(ndc_max(&f, &cam, b) <= BALL_GUARANTEE_NDC);
    assert!(dist(a, b) > track_reach_m(0.017, 5.0));
    let prev = [ball_at(0.10, 0.20)];
    let cur = [ball_at(0.40, 0.30)];
    assert_eq!(
        classify_frame(&f, &cam, (1000, &prev), (1017, &cur), 5.0),
        None
    );
}

/// REQ-CAM-005: the classifier is a pure function (same inputs, same
/// answer) and copes with empty feeds, a zero or backward interval and
/// non-finite values without panicking.
#[test]
fn req_cam_005_classifier_deterministic_and_total() {
    let f = test_frame();
    let cam = settled_camera(&f, CameraPreset::FlipperZone, 16.0 / 9.0, [0.255, 0.20]);
    let prev = [ball_at(0.255, 0.20), ball_at(0.30, 1.00)];
    let cur = [ball_at(0.30, 1.00)];
    let first = classify_frame(&f, &cam, (1000, &prev), (1017, &cur), 5.0);
    for _ in 0..10 {
        assert_eq!(
            classify_frame(&f, &cam, (1000, &prev), (1017, &cur), 5.0),
            first
        );
    }
    assert_eq!(classify_frame(&f, &cam, (0, &[]), (0, &[]), 5.0), None);
    // A single frame (the same sample twice: zero interval).
    assert_eq!(
        classify_frame(&f, &cam, (1000, &prev), (1000, &prev), 5.0),
        None
    );
    // Backward ticks count as a zero interval.
    let _ = classify_frame(&f, &cam, (2000, &prev), (1000, &cur), 5.0);
    let nan = moving_ball([f32::NAN, f32::INFINITY, 0.0], [f32::NAN; 3]);
    assert_eq!(
        classify_frame(&f, &cam, (1000, &prev), (1017, &[nan]), 5.0),
        None
    );
    let _ = classify_frame(&f, &cam, (1000, &[nan]), (1017, &cur), 5.0);
    for v in [f64::NAN, f64::INFINITY, -1.0, 0.0] {
        assert_eq!(
            classify_frame(&f, &cam, (1000, &prev), (1017, &cur), v),
            Some(Exempt::Identity),
            "speed bound {v}"
        );
    }
    assert_eq!(feed_speed_bound(&[]), 0.0);
    assert_eq!(
        feed_speed_bound(&[(16, vec![nan, moving_ball([0.0; 3], [3.0, 4.0, 0.0])])]),
        5.0
    );
}

proptest::proptest! {
    /// REQ-CAM-005 classifier helper: the same-ball reach is at least one
    /// ball diameter, grows with the interval and the speed bound, and
    /// treats non-finite or negative inputs as 0.
    #[test]
    fn req_cam_005_track_reach_sweep(
        dt in -1.0f64..1.0,
        v in -10.0f64..100.0,
        extra in 0.0f64..1.0,
    ) {
        let d = max_ball_diameter_m();
        proptest::prop_assert!(d >= 0.027);
        let r = track_reach_m(dt, v);
        proptest::prop_assert!(r.is_finite() && r >= d);
        proptest::prop_assert!(track_reach_m(dt + extra, v) >= r);
        proptest::prop_assert!(track_reach_m(dt, v + extra) >= r);
        proptest::prop_assert_eq!(track_reach_m(f64::NAN, v), d);
        proptest::prop_assert_eq!(track_reach_m(dt, f64::INFINITY), d);
        if dt > 0.0 && v > 0.0 {
            proptest::prop_assert!((r - (dt * v + d)).abs() < 1e-12);
        }
    }

    /// REQ-CAM-005 classifier helper: the on-screen travel of a point to
    /// itself is 0; it is symmetric, non-negative (or infinite) and grows
    /// along a straight line away from the start.
    #[test]
    fn req_cam_005_screen_travel_sweep(
        x in 0.0f64..0.51,
        y in 0.0f64..1.07,
        dx in -0.2f64..0.2,
        dy in -0.2f64..0.2,
    ) {
        let f = test_frame();
        let cam = settled_camera(&f, CameraPreset::FollowWide, 16.0 / 9.0, [0.255, 0.5]);
        let a = [x, y, 0.0135];
        let b = [x + dx, y + dy, 0.0135];
        let half = [x + 0.5 * dx, y + 0.5 * dy, 0.0135];
        proptest::prop_assert_eq!(screen_travel(&f, &cam, a, a), 0.0);
        let t = screen_travel(&f, &cam, a, b);
        proptest::prop_assert!(t >= 0.0);
        proptest::prop_assert!((t - screen_travel(&f, &cam, b, a)).abs() <= 1e-12 * t.max(1.0));
        proptest::prop_assert!(screen_travel(&f, &cam, a, half) <= t + 1e-12);
        let nan = [f64::NAN, y, 0.0135];
        proptest::prop_assert_eq!(screen_travel(&f, &cam, a, nan), f64::INFINITY);
    }
}
