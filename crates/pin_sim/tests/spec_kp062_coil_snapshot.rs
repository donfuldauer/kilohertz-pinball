//! KP-062 (#148), REQ-LAT-005 and REQ-LAT-004 (SPEC §7.5): the simulation
//! publishes `FlipperState::coil_energised` for every published flipper every
//! tick. On the Subphase 2.5 fixture (two `DedicatedButton` flippers, the
//! first bound to `left_flipper`, the second to `right_flipper`) a press
//! applied in tick N reads `true` in tick N's snapshot and while held, a
//! release applied in tick N reads `false` in tick N's snapshot, and an
//! unpressed flipper stays `false`. The flag is not part of the replay state
//! hash: the replay fixture's 10 000-tick pattern (flippers pressed) still
//! hashes to the golden committed before the flag existed.
//!
//! Black box: only `pin_sim::{Simulation, SimConfig}`,
//! `pin_sim::cli::record_pattern` (as `replay_determinism.rs` uses it) and
//! `pin_core` contracts. Simulated time only (R6).

#[path = "fixtures/spec_2_5/support.rs"]
mod support;

use pin_core::input::{CabinetInput, InputEvent};
use pin_core::sim::SimStep;
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::cli::record_pattern;
use pin_sim::{SimConfig, Simulation};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use std::path::Path;
use support::*;

const FLIPPERS: [CabinetInput; 2] = [CabinetInput::LeftFlipper, CabinetInput::RightFlipper];

/// The coil flags of the two fixture flippers in `out`.
fn flags(out: &FrameStateSnapshot) -> [bool; 2] {
    let f = out.flippers();
    assert_eq!(f.len(), 2, "the fixture publishes two flippers");
    [f[0].coil_energised, f[1].coil_energised]
}

/// Runs `ticks` ticks feeding each `(tick, input, pressed)` (stamped inside
/// its tick) in that tick, and returns every tick's snapshot.
fn run(events: &[(u64, CabinetInput, bool)], ticks: u64) -> Vec<FrameStateSnapshot> {
    let mut sim = load();
    let mut out = FrameStateSnapshot::default();
    let mut buf: Vec<InputEvent> = Vec::with_capacity(8);
    let mut snaps = Vec::with_capacity(ticks as usize);
    for tick in 1..=ticks {
        buf.clear();
        for &(t, input, pressed) in events {
            if t == tick {
                buf.push(button(t, input, pressed));
            }
        }
        assert_eq!(sim.tick() + 1, tick);
        sim.step_1ms(tick, &buf, &mut out);
        assert_eq!(out.tick, tick);
        snaps.push(out);
    }
    snaps
}

/// Whether `input` is held at the end of `tick` given the event list (the
/// last event of that input at or before `tick` decides).
fn held(events: &[(u64, CabinetInput, bool)], input: CabinetInput, tick: u64) -> bool {
    events
        .iter()
        .filter(|(t, i, _)| *i == input && *t <= tick)
        .max_by_key(|(t, _, _)| *t)
        .is_some_and(|e| e.2)
}

/// REQ-LAT-005 / REQ-LAT-004: false before the press, true in the applying
/// tick's snapshot and while held, false in the release's applying tick;
/// the other flipper stays false throughout.
#[test]
fn req_lat_005_press_and_release_flag_in_applying_ticks() {
    let snaps = on_sim_thread(|| {
        run(
            &[
                (40, CabinetInput::LeftFlipper, true),
                (90, CabinetInput::LeftFlipper, false),
            ],
            140,
        )
    });
    for s in &snaps {
        let t = s.tick;
        let [l, r] = flags(s);
        assert_eq!(l, (40..90).contains(&t), "left flag at tick {t}");
        assert!(!r, "right flipper never pressed, tick {t}");
    }
    // The pinned transitions (no staging delay for a dedicated button).
    assert!(!flags(&snaps[38])[0], "tick 39: before the press");
    assert!(flags(&snaps[39])[0], "tick 40: the applying tick");
    assert!(flags(&snaps[88])[0], "tick 89: still held");
    assert!(
        !flags(&snaps[89])[0],
        "tick 90: the release's applying tick"
    );
}

/// REQ-LAT-005: the same for the right flipper with the left one idle.
#[test]
fn req_lat_005_right_flipper_flag_and_left_untouched() {
    let snaps = on_sim_thread(|| {
        run(
            &[
                (7, CabinetInput::RightFlipper, true),
                (8, CabinetInput::RightFlipper, false),
                (20, CabinetInput::RightFlipper, true),
                (61, CabinetInput::RightFlipper, false),
            ],
            80,
        )
    });
    for s in &snaps {
        let t = s.tick;
        let [l, r] = flags(s);
        assert!(!l, "left never pressed, tick {t}");
        assert_eq!(r, t == 7 || (20..61).contains(&t), "right flag at tick {t}");
    }
}

/// REQ-LAT-005: two identical runs publish equal snapshots, flag included.
#[test]
fn req_lat_005_two_identical_runs_publish_equal_snapshots() {
    let events = [
        (12, CabinetInput::LeftFlipper, true),
        (30, CabinetInput::RightFlipper, true),
        (55, CabinetInput::LeftFlipper, false),
        (70, CabinetInput::RightFlipper, false),
        (71, CabinetInput::LeftFlipper, true),
    ];
    let (a, b) = on_sim_thread(move || (run(&events, 120), run(&events, 120)));
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(b.iter()) {
        assert_eq!(x, y, "tick {}", x.tick);
        assert_eq!(flags(x), flags(y));
    }
    assert!(
        a.iter().any(|s| flags(s) == [true, true]),
        "both held at once"
    );
}

/// A random schedule: for each flipper, toggles at strictly increasing,
/// distinct ticks in `1..=ticks` (starting with a press).
fn schedule() -> impl Strategy<Value = Vec<(u64, CabinetInput, bool)>> {
    let one = || proptest::collection::btree_set(1u64..=300, 0..=10);
    (one(), one()).prop_map(|(l, r)| {
        let mut ev = Vec::new();
        for (input, ticks) in [(FLIPPERS[0], l), (FLIPPERS[1], r)] {
            for (k, t) in ticks.into_iter().enumerate() {
                ev.push((t, input, k.is_multiple_of(2)));
            }
        }
        ev.sort_by_key(|e| e.0);
        ev
    })
}

/// REQ-LAT-005 (R7, property): over random press/release schedules of both
/// flippers, every tick's flag equals whether that flipper's button is held
/// at that tick.
#[test]
fn req_lat_005_flag_equals_held_button_property() {
    on_sim_thread(|| {
        let mut runner = TestRunner::new(Config {
            cases: 24,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x062_0002),
            ..Config::default()
        });
        runner
            .run(&schedule(), |events| {
                let snaps = run(&events, 320);
                for s in &snaps {
                    let f = flags(s);
                    for (i, input) in FLIPPERS.iter().enumerate() {
                        prop_assert_eq!(
                            f[i],
                            held(&events, *input, s.tick),
                            "flipper {} tick {} events {:?}",
                            i,
                            s.tick,
                            &events
                        );
                    }
                }
                Ok(())
            })
            .unwrap();
    });
}

/// The golden `state_hash` of the replay fixture, read from the committed
/// `replay_table.golden` (it predates the flag).
fn golden() -> u64 {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay_table.golden");
    let text = std::fs::read_to_string(path).expect("read golden");
    parse_state_hash(&text).expect("golden has state_hash=<hex>")
}

/// REQ-LAT-005 / R3: the flag is not hashed: the replay fixture's 10 000-tick
/// pattern (flippers pressed, so the flag is set and cleared many times)
/// still ends at the golden hash, and an idle run (flag never set) is
/// deterministic.
#[test]
fn req_lat_005_flag_leaves_replay_state_hash_unchanged() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay_table");
    let want = golden();
    let (pressed, idle_a, idle_b) = on_sim_thread(move || {
        let hash = |idle: bool| {
            let sim = Simulation::load(&fixture, SimConfig::default()).unwrap();
            let (sim, rec) = record_pattern(sim, 10_000, idle);
            assert_eq!(rec.ticks, 10_000);
            if !idle {
                assert!(
                    sim.switch_hits("left_flipper").unwrap() > 0,
                    "flippers pressed"
                );
            }
            sim.state_hash()
        };
        (hash(false), hash(true), hash(true))
    });
    assert_eq!(
        pressed, want,
        "state_hash {pressed:016x} != golden {want:016x}"
    );
    assert_eq!(idle_a, idle_b);
}
