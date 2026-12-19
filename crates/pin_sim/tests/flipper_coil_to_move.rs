//! How many ticks a flipper bat takes to move once its coil energises, on
//! the replay fixture table (`tests/fixtures/replay_table`), measured the
//! way the windowed latency trace measures it: from the first tick whose
//! snapshot shows the coil energised to the first tick whose bat is at
//! least 1 degree past its angle at the start of the applying tick.
//!
//! The windowed latency check allows 8 ticks from coil to move. That
//! assumes a bat at rest: from rest the bat moves 5 ticks after its coil
//! energises. A bat re-pressed while it still falls from the previous
//! release must first be stopped and reversed, which takes longer
//! (11 ticks when re-pressed 51 ticks after the release), so a press the
//! driver's plan cannot produce (a re-press within ~80 ms of the release)
//! can exceed the limit with the simulation behaving correctly.
//!
//! Black box: `pin_sim::{Simulation, SimConfig}` and `pin_core` contracts.
//! Simulated time only.

use pin_core::input::{CabinetInput, InputEvent};
use pin_core::sim::{SimStep, tick_end_ns};
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::{SimConfig, Simulation};
use std::path::Path;

/// The windowed trace's raise threshold: 1 degree, in radians.
const RAISE_THRESHOLD_RAD: f32 = 0.017_453_292;

/// The windowed latency check's coil-to-move limit, ticks.
const COIL_TO_MOVE_LIMIT: u64 = 8;

/// Ticks the table settles before the first press.
const SETTLE_TICKS: u64 = 500;

/// How long each first press is held before its release, ticks.
const HOLD_TICKS: u64 = 155;

/// Ticks watched after a press for its coil and its move.
const WATCH_TICKS: u64 = 300;

/// The two fixture flippers: `(input, flipper id)`.
const FLIPPERS: [(CabinetInput, &str); 2] = [
    (CabinetInput::LeftFlipper, "lower_left"),
    (CabinetInput::RightFlipper, "lower_right"),
];

/// A button event stamped inside tick `tick` (epoch 0).
fn button(tick: u64, input: CabinetInput, pressed: bool) -> InputEvent {
    InputEvent::button(tick_end_ns(0, tick) - 500_000, input, pressed)
}

/// One fixture simulation and the flipper under test.
struct Bench {
    sim: Simulation,
    out: FrameStateSnapshot,
    flipper: pin_core::FlipperId,
}

impl Bench {
    fn new(name: &str) -> Self {
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay_table");
        let sim = Simulation::load(&bundle, SimConfig::default())
            .unwrap_or_else(|e| panic!("Simulation::load({}) failed: {e}", bundle.display()));
        let flipper = sim
            .ids()
            .flipper(name)
            .unwrap_or_else(|| panic!("the fixture has no flipper {name}"));
        let mut b = Self {
            sim,
            out: FrameStateSnapshot::default(),
            flipper,
        };
        for _ in 0..SETTLE_TICKS {
            b.step(&[]);
        }
        b
    }

    /// Steps one tick; returns the flipper's angle and coil flag after it.
    fn step(&mut self, events: &[InputEvent]) -> (f32, bool) {
        let tick = self.sim.tick() + 1;
        self.sim.step_1ms(tick, events, &mut self.out);
        self.state()
    }

    fn state(&self) -> (f32, bool) {
        let f = self
            .out
            .flippers()
            .iter()
            .find(|f| f.id == self.flipper)
            .expect("the flipper is published");
        (f.angle_rad, f.coil_energised)
    }

    /// Presses `input` in the next tick and watches it: returns the ticks
    /// from the first coil-energised tick to the first tick with the bat
    /// raised by the threshold from its angle before the press (`None`:
    /// the coil never energised or the bat never moved). `raise` is the
    /// sign of the energised direction. Leaves the key held.
    fn press(&mut self, input: CabinetInput, raise: f32) -> Option<u64> {
        let base = self.state().0;
        let pressed = self.sim.tick() + 1;
        let mut coil = None;
        for k in 0..WATCH_TICKS {
            let ev = [button(pressed + k, input, true)];
            let (angle, energised) = self.step(if k == 0 { &ev } else { &[] });
            let tick = pressed + k;
            if energised && coil.is_none() {
                coil = Some(tick);
            }
            if let Some(c) = coil
                && (angle - base) * raise >= RAISE_THRESHOLD_RAD
            {
                return Some(tick - c);
            }
        }
        None
    }

    /// Releases `input` in the next tick, then steps until `gap` ticks
    /// after the release tick (the next press lands in that tick).
    fn release_and_wait(&mut self, input: CabinetInput, gap: u64) {
        let released = self.sim.tick() + 1;
        self.step(&[button(released, input, false)]);
        while self.sim.tick() + 1 < released + gap {
            self.step(&[]);
        }
    }
}

/// The energised direction of `name`'s bat: the sign of its swing under a
/// long hold.
fn raise_sign(input: CabinetInput, name: &str) -> f32 {
    let mut b = Bench::new(name);
    let rest = b.state().0;
    let first = b.sim.tick() + 1;
    b.step(&[button(first, input, true)]);
    for _ in 0..100 {
        b.step(&[]);
    }
    let up = b.state().0;
    assert!(
        (up - rest).abs() > 10.0 * RAISE_THRESHOLD_RAD,
        "{name}: a held bat swings well past the threshold ({rest} -> {up})"
    );
    (up - rest).signum()
}

/// The coil-to-move ticks of a press from rest and of a re-press `gap`
/// ticks after that press's release.
fn from_rest_then_repress(input: CabinetInput, name: &str, gap: u64) -> (u64, u64) {
    let raise = raise_sign(input, name);
    let mut b = Bench::new(name);
    let pressed = b.sim.tick() + 1;
    let rest = b
        .press(input, raise)
        .unwrap_or_else(|| panic!("{name}: the bat never moved from rest"));
    // Held HOLD_TICKS ticks in all, the press tick included.
    while b.sim.tick() < pressed + HOLD_TICKS - 1 {
        b.step(&[]);
    }
    b.release_and_wait(input, gap);
    let again = b
        .press(input, raise)
        .unwrap_or_else(|| panic!("{name}: the re-pressed bat never moved"));
    (rest, again)
}

/// From rest, the bat is raised 1 degree exactly 5 ticks after its coil
/// energises (inside the 8-tick limit), on both flippers.
#[test]
fn a_press_from_rest_moves_the_bat_5_ticks_after_the_coil() {
    for (input, name) in FLIPPERS {
        let raise = raise_sign(input, name);
        let mut b = Bench::new(name);
        let ticks = b
            .press(input, raise)
            .unwrap_or_else(|| panic!("{name}: the bat never moved"));
        assert!(
            ticks <= COIL_TO_MOVE_LIMIT,
            "{name}: {ticks} ticks from coil to move"
        );
        assert_eq!(ticks, 5, "{name}: coil to move from rest");
    }
}

/// A re-press 51 ticks after the release meets a falling bat: 11 ticks
/// from coil to move, the same on both flippers; a re-press long after
/// the release (the bat back at rest) is 5 again.
#[test]
fn a_re_press_of_a_falling_bat_takes_longer_to_move() {
    let mut seen = Vec::new();
    for (input, name) in FLIPPERS {
        let (rest, again) = from_rest_then_repress(input, name, 51);
        assert_eq!(rest, 5, "{name}: the first press, from rest");
        assert_eq!(again, 11, "{name}: re-pressed 51 ticks after the release");
        let (_, settled) = from_rest_then_repress(input, name, 120);
        assert_eq!(settled, 5, "{name}: re-pressed 120 ticks after the release");
        seen.push((rest, again, settled));
    }
    assert_eq!(seen[0], seen[1], "left and right behave the same");
}
