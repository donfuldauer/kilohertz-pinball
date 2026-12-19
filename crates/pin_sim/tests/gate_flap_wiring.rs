//! A gate that gives its flap length (`radius`) is a hinged flap simulated by
//! the mech set. Bound to a wall, the flap replaces that wall for good, and
//! the gate's switch follows the flap: it closes when a ball swings the flap
//! open and opens again when the flap falls back.
//!
//! The fixture's glb names a post `posts[0]` at (140, 760) mm, so a gate mech
//! named `posts[0]` binds to it.

mod sim_support;

use pin_core::fmath::{max_f32, min_f32};
use pin_sim::{SimConfig, Simulation};
use sim_support::*;

/// A coil-less gate on `posts[0]`: a 30 mm flap, 40 mm wide, free towards
/// the outhole (-y).
const PASSIVE: &str = r#"
[[switches]]
id = "gate_sw"
number = 20
kind = "leaf"
layer = 0

[[mechs]]
id = "posts[0]"
kind = "gate"
switch = "gate_sw"
position = [140.0, 760.0, 0.0]
angle_deg = 270.0
radius = 30.0
length = 40.0
"#;

fn bundle(tag: &str) -> ScratchDir {
    let table = fixture_table_toml() + PASSIVE;
    fixture_variant(
        tag,
        &[
            ("table.toml", Some(table.as_bytes())),
            ("rules.lua", Some(b"function on_tick() end\n")),
        ],
    )
}

/// The mech index of the only simulated gate.
fn gate_index(sim: &Simulation) -> usize {
    (0..64)
        .find(|&i| sim.mech_set().gate_state(i).is_some())
        .expect("the gate is simulated")
}

/// Rolls a ball along x = 140 mm from `y` at `vy` for `ticks` ticks.
/// Returns (lowest y, highest y, ticks the switch read closed, largest flap
/// angle).
fn roll(sim: &mut Simulation, y: f32, vy: f32, ticks: u32) -> (f32, f32, u32, f32) {
    let gate = gate_index(sim);
    let h = sim
        .spawn_ball("standard_steel", [0.140, y, 0.0135], [0.0, vy, 0.0])
        .unwrap();
    let (mut lo, mut hi, mut closed, mut angle) = (y, y, 0, 0.0f32);
    for _ in 0..ticks {
        sim.advance(1);
        if let Some(b) = sim.ball(h) {
            lo = min_f32(lo, b.position_m[1]);
            hi = max_f32(hi, b.position_m[1]);
        }
        if sim.switch_closed("gate_sw") == Some(true) {
            closed += 1;
        }
        angle = max_f32(angle, sim.mech_set().gate_state(gate).unwrap().0);
    }
    (lo, hi, closed, angle)
}

#[test]
fn a_flap_bound_to_a_wall_lets_a_ball_through_its_free_side() {
    let b = bundle("gate_flap_free");
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(200);
        assert_eq!(sim.switch_closed("gate_sw"), Some(false), "flap at rest");
        // Down the table from 40 mm above the post: the post's own collider
        // would stop it; the flap swings out of the way.
        let (lo, _, closed, angle) = roll(&mut sim, 0.80, -1.0, 150);
        assert!(
            lo < 0.72,
            "the ball did not get past the flap: lowest y {lo}"
        );
        assert!(angle > 0.5, "the flap barely moved: {angle} rad");
        assert!(closed > 0, "the gate switch never closed");
    });
}

#[test]
fn the_gate_switch_follows_the_flap_not_the_binding() {
    let b = bundle("gate_flap_switch");
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(200);
        let gate = gate_index(&sim);
        let mut seen = Vec::new();
        sim.spawn_ball("standard_steel", [0.140, 0.80, 0.0135], [0.0, -1.0, 0.0])
            .unwrap();
        for _ in 0..3000 {
            sim.advance(1);
            let a = sim.mech_set().gate_state(gate).unwrap().0;
            seen.push((a, sim.switch_closed("gate_sw").unwrap()));
        }
        // Closed exactly while the flap stands past 15 degrees.
        let limit = 15.0f32.to_radians();
        for (t, &(a, closed)) in seen.iter().enumerate() {
            assert_eq!(
                closed,
                a >= limit,
                "tick {t}: angle {a} rad, switch {closed}"
            );
        }
        assert!(seen.iter().any(|&(_, c)| c), "the switch never closed");
        assert!(
            !seen.last().unwrap().1,
            "the flap fell back and the switch opened"
        );
        assert!(sim.switch_hits("gate_sw").unwrap() >= 1);
    });
}

#[test]
fn a_flap_bound_to_a_wall_blocks_a_ball_from_its_other_side() {
    let b = bundle("gate_flap_blocked");
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(200);
        // On the pitched table the flap hangs a little open down the slope.
        let rest = sim.mech_set().gate_state(gate_index(&sim)).unwrap().0;
        // Up the table at the flap: the ball pushes it shut against its stop
        // and bounces back; released, the flap swings back past its rest
        // angle by as much as the stop held it shut, no further.
        let (_, hi, closed, angle) = roll(&mut sim, 0.70, 1.0, 200);
        assert!(
            hi < 0.760 - 0.0135,
            "the ball got through the flap: highest y {hi}"
        );
        assert!(
            angle <= 2.0 * rest + 1.0e-3,
            "the ball opened the flap: {angle} rad (rest {rest} rad)"
        );
        assert_eq!(closed, 0, "the switch closed with the flap shut");
    });
}

/// Where the slot of mech `gate` puts the flap's free edge: the published
/// rotation applied to the hanging edge `L` below the published pin.
fn drawn_edge(sim: &Simulation, gate: usize, flap: f32) -> (glam::Vec3, glam::Vec3) {
    let s = sim.snapshot().dynamic_meshes()[gate];
    let pin = glam::Vec3::from_array(s.position_m);
    let q = glam::Quat::from_array(s.orientation);
    (pin, pin + q * glam::Vec3::new(0.0, 0.0, -flap))
}

/// Where the simulated flap's free edge is: `L` from the pin along
/// `u·sin φ − z·cos φ`, `u = z × axis` the free direction.
fn simulated_edge(sim: &Simulation, gate: usize, flap: f32) -> (glam::Vec3, glam::Vec3, f32) {
    let (angle, _) = sim.mech_set().gate_state(gate).unwrap();
    let (pin, axis) = sim.mech_set().gate_pivot_axis(gate).unwrap();
    let u = glam::Vec3::Z.cross(axis);
    let edge = pin + (u * libm::sinf(angle) - glam::Vec3::Z * libm::cosf(angle)) * flap;
    (pin, edge, angle)
}

/// The drawn flap follows the simulated one: a ball rolling through
/// swings it open, and every tick the gate's dynamic mesh slot puts the
/// flap's free edge where the simulation has it (within 1 µm), about the
/// simulation's own pin.
#[test]
fn the_drawn_flap_follows_the_flap_a_ball_swings() {
    let b = bundle("gate_flap_drawn");
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(200);
        let gate = gate_index(&sim);
        sim.spawn_ball("standard_steel", [0.140, 0.80, 0.0135], [0.0, -1.0, 0.0])
            .unwrap();
        let mut widest = 0.0f32;
        for t in 0..600 {
            sim.advance(1);
            let (pin, edge) = drawn_edge(&sim, gate, 0.030);
            let (want_pin, want_edge, angle) = simulated_edge(&sim, gate, 0.030);
            assert!((pin - want_pin).length() < 1.0e-6, "tick {t}: pin {pin}");
            assert!(
                (edge - want_edge).length() < 1.0e-6,
                "tick {t}: edge {edge} vs {want_edge} at {angle} rad"
            );
            widest = max_f32(widest, angle);
        }
        // Visibly deflected: the edge swung through more than 30 degrees.
        assert!(widest > 0.5, "the flap barely moved: {widest} rad");
    });
}

/// A coil gate with a flap: the coil lifts it over its pull-in rather than
/// in one step, and the slot follows every intermediate angle.
#[test]
fn the_drawn_flap_follows_the_coil_lift() {
    let extra = r#"
[[coils]]
id = "gate_coil"
number = 4
kind = "kicker"

[[switches]]
id = "act_gate"
number = 30
kind = "leaf"
layer = 0
"#;
    let table = fixture_table_toml()
        + extra
        + &PASSIVE.replace(
            "switch = \"gate_sw\"",
            "switch = \"gate_sw\"\ncoil = \"gate_coil\"",
        );
    let rules = "function on_switch(id, closed)\n  if id == pinball.sw.act_gate then\n    \
                 pinball.hold_coil(pinball.coil.gate_coil, closed)\n  end\nend\n\
                 function on_tick() end\n";
    let b = fixture_variant(
        "gate_flap_coil_drawn",
        &[
            ("table.toml", Some(table.as_bytes())),
            ("rules.lua", Some(rules.as_bytes())),
        ],
    );
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(200);
        let gate = gate_index(&sim);
        sim.set_switch("act_gate", true).unwrap();
        let mut partway = 0;
        let mut last = 0.0f32;
        for t in 0..80 {
            sim.advance(1);
            let (_, edge) = drawn_edge(&sim, gate, 0.030);
            let (_, want, angle) = simulated_edge(&sim, gate, 0.030);
            assert!((edge - want).length() < 1.0e-6, "tick {t}: {angle} rad");
            if angle > 0.2 && angle < 1.5 {
                partway += 1;
            }
            last = angle;
        }
        assert!(partway >= 2, "the lift was drawn in {partway} steps");
        assert!(last > 1.7, "held open at {last} rad");
        sim.set_switch("act_gate", false).unwrap();
        for t in 0..400 {
            sim.advance(1);
            let (_, edge) = drawn_edge(&sim, gate, 0.030);
            let (_, want, _) = simulated_edge(&sim, gate, 0.030);
            assert!((edge - want).length() < 1.0e-6, "fall tick {t}");
        }
    });
}
