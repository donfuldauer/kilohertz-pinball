//! #179 KP-085 implementer tests of the 8 ms frame guard (REQ-WEB-018,
//! D44, D45), its acceptance mapping:
//!
//! 1. "A module using 99 999 fuel per callback never runs more than one
//!    callback past 8 ms": a stub step whose every tick runs one or two
//!    99 999-fuel callbacks (the per-tick budget is 200 000, so a tick
//!    holds at most two) and advances a deterministic fake clock by their
//!    cost; over many frames and costs, every step of a frame but the last
//!    starts before `t0 + 8 ms`, so at most one step ends at or past 8 ms
//!    and nothing runs after it in that frame. (A stub, not a real
//!    instrumented module: the fake clock must advance by the callback's
//!    cost, which only a stub can do without wall time, R6.)
//! 2. "The hashes are unchanged": the embedded CI fixture's real
//!    `Simulation`, driven through `FrameLoop::frame` with a clock that
//!    makes the guard stop frames and (in another run) with 200+ due ticks
//!    per frame so the cap drops time, gives on every executed tick the
//!    `state_hash`, `ext_hash` and queue hash of `headless::replay`. The
//!    recorded inputs are fed by tick number, as `headless::Player` does.

use pin_core::input::InputEvent;
use pin_core::sim::SimStep;
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::Simulation;
use pin_web::frame::{FRAME_GUARD_MS, FrameLoop, MAX_TICKS_PER_FRAME};
use pin_web::headless::{self, ParsedRecording, Player, RecordingKind, TickDigest};
use pin_web::selftest::{FIXTURE_BUNDLE, FIXTURE_RECORDING, FIXTURE_TICKS};
use proptest::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Fuel of one callback of the modelled rules module.
const FUEL_PER_CALLBACK: u64 = 99_999;
/// The per-tick budget shared by a tick's callbacks (D45).
const TICK_BUDGET: u64 = 200_000;

/// A deterministic fake `performance.now()` shared by the step and the
/// loop's clock (f64 bits in an atomic: `SimStep` is `Send`).
#[derive(Clone)]
struct FakeClock(Arc<AtomicU64>);

impl FakeClock {
    fn new(ms: f64) -> FakeClock {
        FakeClock(Arc::new(AtomicU64::new(ms.to_bits())))
    }
    fn now(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn advance(&self, ms: f64) {
        self.0.store((self.now() + ms).to_bits(), Ordering::Relaxed);
    }
}

/// The stub rules module: each tick runs `callbacks[tick % len]` (1 or 2)
/// callbacks of 99 999 fuel at `ms_per_callback`, logging each callback's
/// start time and tick.
struct FuelStub {
    clock: FakeClock,
    callbacks: Vec<u8>,
    ms_per_callback: f64,
    /// (tick, callback start, callback end).
    log: Vec<(u64, f64, f64)>,
}

impl SimStep for FuelStub {
    fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        let n = self.callbacks[(tick as usize) % self.callbacks.len()];
        assert!(u64::from(n) * FUEL_PER_CALLBACK <= TICK_BUDGET);
        for _ in 0..n {
            let start = self.clock.now();
            self.clock.advance(self.ms_per_callback);
            self.log.push((tick, start, self.clock.now()));
        }
        out.tick = tick;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ-WEB-018: per frame, every step but the last starts before
    /// `t0 + 8 ms`: at most one step (so at most one tick's callbacks, at
    /// most two 99 999-fuel callbacks) runs past 8 ms of script time, and
    /// nothing runs after it; a frame with due ticks runs at least one.
    #[test]
    fn at_most_one_step_past_8ms_req_web_018(
        // Fuel rate: 99 999 fuel in 0.05 .. 12 ms per callback.
        ms_per_callback in 0.05f64..12.0,
        callbacks in prop::collection::vec(1u8..=2, 1..8),
        frame_gaps in prop::collection::vec(1.0f64..250.0, 1..60),
        script_gap in 0.0f64..3.0,
    ) {
        let clock = FakeClock::new(0.0);
        let mut stub = FuelStub {
            clock: clock.clone(),
            callbacks,
            ms_per_callback,
            log: Vec::new(),
        };
        let mut l = FrameLoop::new(0.0).unwrap();
        let mut raf = 0.0;
        let mut ticks = 0u64;
        for gap in frame_gaps {
            raf += gap;
            stub.log.clear();
            // Wall time moves on between frames.
            clock.advance(script_gap);
            let c = clock.clone();
            let mut t0 = None;
            let mut read = || {
                let now = c.now();
                t0.get_or_insert(now);
                now
            };
            let r = l.frame(&mut stub, raf, &mut read).unwrap();
            ticks += u64::from(r.ticks_run);
            prop_assert!(r.ticks_run <= MAX_TICKS_PER_FRAME);
            if r.ticks_run == 0 {
                prop_assert!(stub.log.is_empty());
                continue;
            }
            let t0 = t0.unwrap();
            let last_tick = stub.log.last().unwrap().0;
            let mut step_starts = Vec::new();
            for &(tick, start, _) in &stub.log {
                if step_starts.last().is_none_or(|&(t, _)| t != tick) {
                    step_starts.push((tick, start));
                }
            }
            prop_assert_eq!(step_starts.len() as u32, r.ticks_run);
            for &(tick, start) in &step_starts[..step_starts.len() - 1] {
                prop_assert!(start - t0 < FRAME_GUARD_MS, "tick {} started at {}", tick, start - t0);
            }
            // Steps that end at or past 8 ms: at most one, the last.
            let ends: Vec<u64> = stub
                .log
                .iter()
                .filter(|&&(_, _, end)| end - t0 >= FRAME_GUARD_MS)
                .map(|&(t, _, _)| t)
                .collect();
            prop_assert!(ends.iter().all(|&t| t == last_tick));
            // Callbacks that start past 8 ms belong to the last step only.
            prop_assert!(stub
                .log
                .iter()
                .filter(|&&(_, s, _)| s - t0 >= FRAME_GUARD_MS)
                .all(|&(t, _, _)| t == last_tick));
            if r.guard_stopped {
                prop_assert!(r.owed > 0);
                prop_assert!(clock.now() - t0 >= FRAME_GUARD_MS);
            }
        }
        prop_assert_eq!(l.tick(), ticks);
    }
}

/// The real simulation behind `FrameLoop`: each step feeds the recording's
/// events for that tick number (as `headless::Player`), advances the fake
/// clock by `ms_per_tick` and records the tick's digest.
struct Replayed<'a> {
    sim: &'a mut Simulation,
    player: Player<'a>,
    clock: FakeClock,
    ms_per_tick: f64,
    digests: Vec<TickDigest>,
    scratch: Vec<u8>,
}

impl SimStep for Replayed<'_> {
    fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], _out: &mut FrameStateSnapshot) {
        let t = self.player.prepare(self.sim).expect("prepare");
        assert_eq!(t, tick, "the loop's tick is the recording's tick");
        self.player.step(self.sim, t);
        self.digests
            .push(TickDigest::of(self.sim, &mut self.scratch));
        self.clock.advance(self.ms_per_tick);
    }
}

/// Drives the fixture through frames `gap_ms` apart until `FIXTURE_TICKS`
/// ticks ran; returns the digests and (guard stops, dropped ticks, a
/// too-slow frame seen).
fn drive(gap_ms: f64, ms_per_tick: f64) -> (Vec<TickDigest>, u64, u64, bool) {
    let (rec, mut engine) =
        headless::load_for(FIXTURE_BUNDLE, FIXTURE_RECORDING, RecordingKind::Input).expect("load");
    let rec: &ParsedRecording = &rec;
    let clock = FakeClock::new(0.0);
    let mut step = Replayed {
        sim: engine.sim_mut(),
        player: Player::new(rec),
        clock: clock.clone(),
        ms_per_tick,
        digests: Vec::with_capacity(FIXTURE_TICKS as usize),
        scratch: Vec::with_capacity(4096),
    };
    let mut l = FrameLoop::new(0.0).unwrap();
    let (mut stops, mut too_slow) = (0, false);
    let mut raf = 0.0;
    while l.tick() < FIXTURE_TICKS {
        raf += gap_ms;
        let remaining = FIXTURE_TICKS - l.tick();
        let r = if remaining < u64::from(MAX_TICKS_PER_FRAME) {
            // The last ticks through the tick API (exactly up to the end).
            l.run_ticks(&mut step, remaining as f64).unwrap();
            break;
        } else {
            let c = clock.clone();
            l.frame(&mut step, raf, &mut || c.now()).unwrap()
        };
        stops += u64::from(r.guard_stopped);
        too_slow |= r.too_slow;
    }
    assert_eq!(l.tick(), FIXTURE_TICKS);
    (step.digests, stops, l.dropped_total(), too_slow)
}

fn assert_same_as_replay(got: &[TickDigest]) {
    let want =
        headless::replay(FIXTURE_BUNDLE, FIXTURE_RECORDING, RecordingKind::Input).expect("replay");
    assert_eq!(want.len() as u64, FIXTURE_TICKS + 1);
    assert_eq!(got.len() as u64, FIXTURE_TICKS);
    for d in got {
        assert_eq!(*d, want[d.tick as usize], "tick {}", d.tick);
    }
}

fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// REQ-WEB-018: guard-stopped frames (3 ms per tick: 3 ticks per 16 ms
/// frame, owed ticks piling up until the cap drops them) leave every
/// executed tick's hashes equal to the headless replay's.
#[test]
fn guard_stops_keep_replay_hashes_req_web_018() {
    on_big_stack(|| {
        let (digests, stops, dropped, too_slow) = drive(16.0, 3.0);
        assert!(stops > 1_000, "the guard stopped frames: {stops}");
        assert!(dropped > 0, "owed ticks were capped and dropped");
        assert!(too_slow, "two seconds of throttling were reported");
        assert_same_as_replay(&digests);
    });
}

/// REQ-WEB-017, REQ-WEB-018: 250 ms between frames (200 ticks dropped per
/// frame by the cap) leaves every executed tick's hashes equal to the
/// headless replay's.
#[test]
fn capped_frames_keep_replay_hashes_req_web_017() {
    on_big_stack(|| {
        let (digests, stops, dropped, _) = drive(250.0, 0.0);
        assert_eq!(stops, 0);
        assert!(dropped >= 200 * 190, "dropped {dropped}");
        assert_same_as_replay(&digests);
    });
}
