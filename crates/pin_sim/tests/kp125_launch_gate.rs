//! #271 KP-125 — Gate A2 (SPEC §5 Gate A2, criterion 1 / A2.1a: zero
//! stuck or endless balls): the Feature Lab launch button fires the
//! auto-plunger, and opens the shooter-lane gate, only when there is a ball
//! to plunge.
//!
//! Root cause (docs/DECISIONS.md "#271 KP-125 — launch presses with no ball
//! to plunge opened the shooter-lane gate"): the rules opened the lane gate
//! (layout.toml walls[16]) for 1.5 s on every launch press. The autoplay bot
//! presses launch whenever a ball rests away from the flippers, so a ball
//! held on the magnet pole kept the gate open most of the time, balls kicked
//! up the right re-entered the lane, and a stack of three was too heavy for
//! one plunge to clear the gate before it closed: endless balls.
//!
//! Every case runs under the Lua rules and under the committed Wasm port
//! (`rules.wasm`), which must behave the same (SPEC §3.4 parity).

#[path = "fixtures/autoplay/support.rs"]
mod support;

use pin_core::fmath::max_f32;
use pin_sim::{BallHandle, SimConfig, Simulation};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The shooter-lane wall line (layout.toml walls[1] and walls[16]), m.
const LANE_X: f32 = 0.540;

/// The Feature Lab sources.
fn feature_lab_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/feature_lab")
}

/// The Lua bundle, built once per test binary.
fn lua_bundle() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = support::scratch("kp125_lua");
        pin_tablegen::backbox::build_from_hd(&feature_lab_src(), &d)
            .unwrap_or_else(|e| panic!("build Feature Lab: {e}"));
        d
    })
}

/// A copy of the Lua bundle that runs the committed Wasm port.
fn wasm_bundle() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = support::scratch("kp125_wasm");
        copy_dir(lua_bundle(), &d);
        std::fs::copy(feature_lab_src().join("rules.wasm"), d.join("rules.wasm"))
            .expect("copy rules.wasm");
        let toml = d.join("table.toml");
        let text = std::fs::read_to_string(&toml).expect("table.toml");
        let from = "script_entry = \"rules.lua\"";
        assert_eq!(text.matches(from).count(), 1, "table.toml names rules.lua");
        std::fs::write(&toml, text.replace(from, "script_entry = \"rules.wasm\""))
            .expect("write table.toml");
        d
    })
}

/// Copies the regular files under `from` into `to` (recursively, in
/// directory-listing order sorted by name).
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create dir");
    let mut entries: Vec<PathBuf> = std::fs::read_dir(from)
        .expect("read dir")
        .map(|e| e.expect("entry").path())
        .collect();
    entries.sort();
    for p in entries {
        let target = to.join(p.file_name().expect("name"));
        if p.is_dir() {
            copy_dir(&p, &target);
        } else {
            std::fs::copy(&p, &target).expect("copy");
        }
    }
}

/// Both rule backends.
fn bundles() -> [(&'static str, &'static Path); 2] {
    [("lua", lua_bundle()), ("wasm", wasm_bundle())]
}

fn load(dir: &Path) -> Simulation {
    Simulation::load(dir, SimConfig::default()).expect("load Feature Lab")
}

fn press(s: &mut Simulation, name: &str, ms: u64) {
    s.set_switch(name, true).expect("switch");
    s.advance(ms);
    s.release_switch(name).expect("switch");
}

/// A world point at the centre height of a standard ball, from mm.
fn mm(x: f32, y: f32) -> [f32; 3] {
    [x * 1.0e-3, y * 1.0e-3, 0.0135]
}

/// A game on ball 1 with the player's ball resting on the plunger tip.
fn game_on_the_tip(dir: &Path) -> Simulation {
    let mut s = load(dir);
    s.advance(10);
    press(&mut s, "start", 5);
    s.advance(1500);
    assert_eq!(s.balls_in_play(), 1, "ball 1 served");
    assert_eq!(
        s.switch_closed("plunger_tip"),
        Some(true),
        "ball 1 rests on the plunger tip"
    );
    s
}

/// Ticks between the launch press and the probe: the lane gate is a flap
/// that its coil lifts in 20 ms, sweeping the playfield side next to it,
/// so the probe starts once the flap the press may have lifted is up.
const PULL_IN_TICKS: u64 = 40;

/// Spawns a probe ball where a bumper kick sent balls up the right into the
/// lane gap (6.4-a2-gate): 16 mm inside the wall, now (524, 973) mm
/// after the widebody conversion, at (+0.24, -0.42) m/s. With
/// `launch` presses the launch button (for 30 ms) [`PULL_IN_TICKS`] ticks
/// before. Returns the largest x (m) the probe centre reaches in 3 s.
fn probe_max_x(s: &mut Simulation, launch: bool) -> f32 {
    if launch {
        press(s, "launch", 30);
        s.advance(PULL_IN_TICKS - 30);
    }
    let h: BallHandle = s
        .spawn_ball("standard_steel", mm(524.0, 973.0), [0.24, -0.42, 0.0])
        .expect("spawn probe");
    let mut x = f32::MIN;
    for _ in 0..3000 {
        s.advance(1);
        let Some(b) = s.ball(h) else { break };
        x = max_f32(x, b.position_m[0]);
    }
    x
}

/// Gate A2 (SPEC §5, A2.1a): a launch press while no ball is on the
/// plunger tip and the served ball has already been plunged (here: the
/// player's ball out on the playfield) leaves the lane gate closed, so a
/// ball kicked up the right cannot re-enter the shooter lane.
#[test]
fn a_launch_press_with_no_ball_to_plunge_keeps_the_lane_gate_closed() {
    support::on_sim_thread(|| {
        for (name, dir) in bundles() {
            let mut s = game_on_the_tip(dir);
            press(&mut s, "launch", 30);
            // Past the plunge's 1.5 s gate pulse, with the plunged ball
            // still on the playfield (it drains later; the next serve
            // comes after the press below, which is an edge).
            s.advance(1700);
            assert_eq!(s.balls_in_play(), 1, "{name}: ball 1 still in play");
            let main = s.ball_handles()[0];
            let p = s.ball(main).expect("ball 1").position_m;
            assert!(p[0] < LANE_X, "{name}: ball 1 is out of the lane at {p:?}");
            assert_eq!(
                s.switch_closed("plunger_tip"),
                Some(false),
                "{name}: no ball on the plunger tip"
            );
            let x = probe_max_x(&mut s, true);
            assert!(
                x <= LANE_X,
                "{name}: the probe crossed into the lane through a gate opened by a launch \
                 press with no ball to plunge: max x {x} m"
            );
        }
    });
}

/// Control for the case above (Gate A2, SPEC §5): a launch press with the
/// player's ball on the plunger tip does open the gate, and the same probe
/// then crosses into the lane, so the probe detects an open gate.
#[test]
fn a_launch_press_with_a_ball_on_the_tip_opens_the_lane_gate() {
    support::on_sim_thread(|| {
        for (name, dir) in bundles() {
            let mut s = game_on_the_tip(dir);
            let x = probe_max_x(&mut s, true);
            assert!(
                x > LANE_X,
                "{name}: with a ball to plunge the gate opens and the probe crosses: max x {x} m"
            );
        }
    });
}

/// Gate A2 (SPEC §5, A2.1a): a launch press while the served ball is still
/// rolling down the lane (not yet on the plunger tip) still plunges it round
/// the orbit: the served ball counts as a ball to plunge until it is
/// plunged.
#[test]
fn the_served_ball_is_plunged_before_it_reaches_the_tip() {
    support::on_sim_thread(|| {
        for (name, dir) in bundles() {
            let mut s = load(dir);
            s.advance(10);
            press(&mut s, "start", 5);
            let mut waited = 0;
            while s.balls_in_play() == 0 && waited < 2000 {
                s.advance(1);
                waited += 1;
            }
            assert_eq!(s.balls_in_play(), 1, "{name}: ball 1 served");
            // 20 ms after the serve the ball is still rolling down to the
            // tip (it first touches it about 0.3 s after the serve); the
            // auto-plunger's 300 ms pull-back catches it (6.4-a2-gate (b)).
            s.advance(20);
            assert_eq!(
                s.switch_closed("plunger_tip"),
                Some(false),
                "{name}: the served ball is not on the tip yet"
            );
            let before = s.switch_hits("orbit_top").expect("orbit_top");
            press(&mut s, "launch", 30);
            let mut reached = false;
            for _ in 0..3000 {
                s.advance(1);
                if s.switch_hits("orbit_top").expect("orbit_top") > before {
                    reached = true;
                    break;
                }
            }
            assert!(reached, "{name}: the early press plunged the served ball");
        }
    });
}
