//! #148 / KP-062 (SPEC §7.5 REQ-LAT-005, CR-016): `Simulation::publish_snapshot` writes
//! `FlipperState::coil_energised` for every published flipper, every tick.
//!
//! Headless, simulated time only: the replay fixture's two dedicated-button flippers
//! (`lower_left` on `left_flipper`, `lower_right` on `right_flipper`, no Thing Flip) are
//! driven with button events stamped inside the tick that must apply them.

mod sim_support;

use pin_core::FlipperId;
use pin_core::input::{CabinetInput, InputEvent};
use pin_core::sim::{SimStep, tick_end_ns};
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::{SimConfig, Simulation};
use proptest::prelude::*;
use sim_support::*;

/// The fixture's flippers and their staging buttons.
const FLIPPERS: [(&str, CabinetInput); 2] = [
    ("lower_left", CabinetInput::LeftFlipper),
    ("lower_right", CabinetInput::RightFlipper),
];

fn load() -> Simulation {
    match Simulation::load(&fixture(), SimConfig::default()) {
        Ok(s) => s,
        Err(e) => panic!("Simulation::load(fixture) failed: {e}"),
    }
}

/// A button event stamped inside tick `tick` (epoch 0), so tick `tick` applies it.
fn button(tick: u64, input: CabinetInput, pressed: bool) -> InputEvent {
    InputEvent::button(tick_end_ns(0, tick) - 500_000, input, pressed)
}

fn id(sim: &Simulation, name: &str) -> FlipperId {
    sim.ids()
        .flipper(name)
        .unwrap_or_else(|| panic!("flipper {name}"))
}

/// The published `coil_energised` of flipper `id` in `snap`.
fn energised(snap: &FrameStateSnapshot, id: FlipperId) -> bool {
    let f = snap
        .flippers()
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("flipper {id:?} not published"));
    f.coil_energised
}

/// Runs the next tick with `inputs` and returns its snapshot.
fn step(sim: &mut Simulation, inputs: &[InputEvent], out: &mut FrameStateSnapshot) -> u64 {
    let tick = sim.tick() + 1;
    sim.step_1ms(tick, inputs, out);
    tick
}

/// REQ-LAT-005: false before a press, true in the applying tick's snapshot and while held,
/// false in the release tick's snapshot, and false throughout for the flipper not pressed.
#[test]
fn req_lat_005_flag_follows_press_hold_and_release_in_the_applying_ticks() {
    on_sim_thread(|| {
        let mut sim = load();
        let left = id(&sim, "lower_left");
        let right = id(&sim, "lower_right");
        assert_ne!(left, right);
        let mut out = FrameStateSnapshot::default();
        assert_eq!(sim.snapshot().flipper_count, 2);
        assert!(!energised(sim.snapshot(), left));
        assert!(!energised(sim.snapshot(), right));

        // Idle ticks: nothing energised.
        for _ in 0..20 {
            step(&mut sim, &[], &mut out);
            assert!(
                !energised(&out, left),
                "tick {}: before the press",
                out.tick
            );
            assert!(!energised(&out, right));
        }

        // Press applied in tick N: true in tick N's snapshot (no staging delay).
        let press_tick = sim.tick() + 1;
        let t = step(
            &mut sim,
            &[button(press_tick, CabinetInput::LeftFlipper, true)],
            &mut out,
        );
        assert_eq!(t, press_tick);
        assert_eq!(out.tick, press_tick);
        assert!(
            energised(&out, left),
            "the applying tick must show the coil on"
        );
        assert!(!energised(&out, right), "the other flipper stays off");
        assert_eq!(out, *sim.snapshot(), "out and the sim's snapshot agree");

        // Held: true every tick.
        for _ in 0..50 {
            step(&mut sim, &[], &mut out);
            assert!(energised(&out, left), "tick {}: held", out.tick);
            assert!(!energised(&out, right), "tick {}: not pressed", out.tick);
        }

        // Release applied in tick M: false in tick M's snapshot.
        let release_tick = sim.tick() + 1;
        step(
            &mut sim,
            &[button(release_tick, CabinetInput::LeftFlipper, false)],
            &mut out,
        );
        assert_eq!(out.tick, release_tick);
        assert!(
            !energised(&out, left),
            "the release tick must show the coil off"
        );
        assert!(!energised(&out, right));
        for _ in 0..20 {
            step(&mut sim, &[], &mut out);
            assert!(!energised(&out, left), "tick {}: released", out.tick);
            assert!(!energised(&out, right));
        }
    });
}

/// REQ-LAT-005: each flipper's flag follows its own coil; pressing or releasing one leaves the
/// other's flag as it was.
#[test]
fn req_lat_005_each_flipper_has_its_own_flag() {
    on_sim_thread(|| {
        let mut sim = load();
        let left = id(&sim, "lower_left");
        let right = id(&sim, "lower_right");
        let mut out = FrameStateSnapshot::default();
        let t = sim.tick() + 1;
        step(
            &mut sim,
            &[button(t, CabinetInput::RightFlipper, true)],
            &mut out,
        );
        assert!(energised(&out, right));
        assert!(!energised(&out, left));
        let t = sim.tick() + 1;
        step(
            &mut sim,
            &[button(t, CabinetInput::LeftFlipper, true)],
            &mut out,
        );
        assert!(energised(&out, right));
        assert!(energised(&out, left));
        let t = sim.tick() + 1;
        step(
            &mut sim,
            &[button(t, CabinetInput::RightFlipper, false)],
            &mut out,
        );
        assert!(!energised(&out, right));
        assert!(energised(&out, left));
    });
}

/// The flag is a published view: the replay state hash of a run does not depend on it. Two
/// identical runs give equal hashes and equal snapshots (determinism, R3).
#[test]
fn req_lat_005_flag_is_deterministic_across_identical_runs() {
    on_sim_thread(|| {
        let run = || {
            let mut sim = load();
            let mut out = FrameStateSnapshot::default();
            let mut flags = Vec::new();
            for k in 1..=400u64 {
                let mut ev = Vec::new();
                if k % 37 == 5 {
                    ev.push(button(k, CabinetInput::LeftFlipper, true));
                }
                if k % 37 == 20 {
                    ev.push(button(k, CabinetInput::LeftFlipper, false));
                }
                sim.step_1ms(k, &ev, &mut out);
                flags.push(
                    out.flippers()
                        .iter()
                        .map(|f| f.coil_energised)
                        .collect::<Vec<_>>(),
                );
            }
            (sim.state_hash(), flags)
        };
        let a = run();
        let b = run();
        assert_eq!(a, b);
        assert!(a.1.iter().any(|f| f.iter().any(|&e| e)));
    });
}

/// One schedule step: which of the two buttons changes state in this tick (if any).
#[derive(Clone, Copy, Debug)]
enum Op {
    Idle,
    Toggle(usize),
    ToggleBoth,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => Just(Op::Idle),
        2 => (0usize..2).prop_map(Op::Toggle),
        1 => Just(Op::ToggleBoth),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// REQ-LAT-005 invariant: over random press/release schedules (simulated time), each
    /// dedicated-button flipper's published `coil_energised` equals "its staging button is
    /// held" in every tick's snapshot, from the applying tick on.
    #[test]
    fn req_lat_005_flag_equals_button_held_every_tick(ops in prop::collection::vec(op(), 1..300)) {
        let failure = on_sim_thread(move || -> Option<String> {
            let mut sim = load();
            let ids = [id(&sim, FLIPPERS[0].0), id(&sim, FLIPPERS[1].0)];
            let mut held = [false; 2];
            let mut out = FrameStateSnapshot::default();
            let mut ev = Vec::with_capacity(2);
            for op in ops {
                let tick = sim.tick() + 1;
                ev.clear();
                let mut toggle = |i: usize, ev: &mut Vec<InputEvent>| {
                    held[i] = !held[i];
                    ev.push(button(tick, FLIPPERS[i].1, held[i]));
                };
                match op {
                    Op::Idle => {}
                    Op::Toggle(i) => toggle(i, &mut ev),
                    Op::ToggleBoth => {
                        toggle(0, &mut ev);
                        toggle(1, &mut ev);
                    }
                }
                sim.step_1ms(tick, &ev, &mut out);
                for i in 0..2 {
                    if energised(&out, ids[i]) != held[i] {
                        return Some(format!(
                            "tick {tick}: {} coil_energised {} but held {}",
                            FLIPPERS[i].0,
                            !held[i],
                            held[i]
                        ));
                    }
                }
            }
            None
        });
        prop_assert!(failure.is_none(), "{}", failure.unwrap_or_default());
    }
}
