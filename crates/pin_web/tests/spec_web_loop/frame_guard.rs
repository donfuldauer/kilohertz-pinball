//! #179 KP-085 Independent Tester: the 8 ms frame guard and the "rules too
//! slow" signal (REQ-WEB-018; D44 "an 8 ms per-frame script-time guard
//! applies").
//!
//! Black-box tests of `pin_web::frame` from the #179 brief alone: the guard
//! with an injected clock (7.999 ms does not stop, 8.0 does; at least one
//! tick; owed ticks stay due and meet the 50 cap afresh; clock reads), a
//! rules module costing one or two 99 999-fuel callbacks per tick never
//! running more than one step past 8 ms (property test), the 2 s throttle
//! latch, and the CI fixture's replay hashes unchanged however the loop
//! splits, stops or drops time.
//!
//! Every clock is an injected fake (R6, D8): nothing sleeps and nothing
//! reads `Instant` or `SystemTime`.

use pin_core::input::InputEvent;
use pin_core::{FrameStateSnapshot, SimStep};
use pin_sim::Simulation;
use pin_web::fixtures::{CI_TICKS, ci_recording, replay_table_zip, table_hash};
use pin_web::frame::{
    FRAME_GUARD_MS, FrameLoop, FrameReport, RULES_TOO_SLOW_MESSAGE, THROTTLE_LIMIT_MS,
    rules_too_slow_message,
};
use pin_web::headless::{ParsedRecording, Player, RecordingKind, ext_hash, load_for, replay};
use proptest::prelude::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

// ------------------------------------------------------------------ stubs

/// Counts ticks; allocation-free; optionally charges `cost` ms of script
/// time per tick on a shared fake clock (`f64` bits, so the step is `Send`).
struct Stub<'a> {
    clock: Option<&'a AtomicU64>,
    cost: f64,
    ticks: Vec<u64>,
}

impl<'a> Stub<'a> {
    fn new() -> Stub<'a> {
        Stub {
            clock: None,
            cost: 0.0,
            ticks: Vec::new(),
        }
    }
    fn charging(clock: &'a AtomicU64, cost: f64) -> Stub<'a> {
        Stub {
            clock: Some(clock),
            cost,
            ticks: Vec::new(),
        }
    }
}

impl SimStep for Stub<'_> {
    fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        out.tick = tick;
        self.ticks.push(tick);
        if let Some(c) = self.clock {
            let now = f64::from_bits(c.load(SeqCst));
            c.store((now + self.cost).to_bits(), SeqCst);
        }
    }
}

fn read(c: &AtomicU64) -> f64 {
    f64::from_bits(c.load(SeqCst))
}

/// A clock returning `seq` in order (the last value repeats), counting reads.
struct Scripted {
    seq: Vec<f64>,
    reads: usize,
}

impl Scripted {
    fn new(seq: &[f64]) -> Scripted {
        Scripted {
            seq: seq.to_vec(),
            reads: 0,
        }
    }
    fn clock(&mut self) -> impl FnMut() -> f64 + '_ {
        || {
            let v = self.seq[self.reads.min(self.seq.len() - 1)];
            self.reads += 1;
            v
        }
    }
}

// ------------------------------------------------------- the 8 ms guard

/// REQ-WEB-018: the guard stops after the step that makes
/// `clock() - t0 >= 8.0`: 7.999 ms does not stop, 8.0 does (with t0 = 0 and
/// t0 = 1000); `guard_stopped` and `owed` are reported; the clock is read
/// once at the start and once after each executed tick.
#[test]
fn req_web_018_guard_stops_at_8_ms_not_before() {
    assert_eq!(FRAME_GUARD_MS, 8.0);
    for t0 in [0.0, 1000.0] {
        // 7.999 after tick 1 continues; 8.0 after tick 2 stops.
        let mut fl = FrameLoop::new(0.0).unwrap();
        let mut sim = Stub::new();
        let mut c = Scripted::new(&[t0, t0 + 7.999, t0 + 8.0, t0 + 50.0]);
        let r = fl.frame(&mut sim, 10.0, &mut c.clock()).unwrap();
        assert_eq!(
            r,
            FrameReport {
                ticks_run: 2,
                dropped: 0,
                guard_stopped: true,
                owed: 8,
                too_slow: false,
                paused: false,
            },
            "t0 {t0}"
        );
        assert_eq!(c.reads, 3, "once at the start, once after each tick");
        assert_eq!(fl.tick(), 2);
        // Never past 7.999: every due tick runs.
        let mut fl = FrameLoop::new(0.0).unwrap();
        let mut c = Scripted::new(&[t0, t0 + 7.999]);
        let r = fl.frame(&mut Stub::new(), 10.0, &mut c.clock()).unwrap();
        assert_eq!((r.ticks_run, r.guard_stopped, r.owed), (10, false, 0));
        assert_eq!(c.reads, 11);
    }
}

/// REQ-WEB-018: at least one tick runs when one is due, however slow it is;
/// the guard does not "stop" a frame whose last due tick crossed 8 ms.
#[test]
fn req_web_018_guard_runs_at_least_one_tick() {
    let mut fl = FrameLoop::new(0.0).unwrap();
    let mut c = Scripted::new(&[0.0, 100.0]);
    let r = fl.frame(&mut Stub::new(), 10.0, &mut c.clock()).unwrap();
    assert_eq!((r.ticks_run, r.guard_stopped, r.owed), (1, true, 9));
    assert_eq!(c.reads, 2);
    // Exactly one tick due and it takes 100 ms: no ticks remain, not stopped.
    let mut fl = FrameLoop::new(0.0).unwrap();
    let mut c = Scripted::new(&[0.0, 100.0]);
    let r = fl.frame(&mut Stub::new(), 1.0, &mut c.clock()).unwrap();
    assert_eq!((r.ticks_run, r.guard_stopped, r.owed), (1, false, 0));
    // Two due, the second ends at 8.0 exactly: both ran, nothing remains.
    let mut fl = FrameLoop::new(0.0).unwrap();
    let mut c = Scripted::new(&[0.0, 4.0, 8.0]);
    let r = fl.frame(&mut Stub::new(), 2.0, &mut c.clock()).unwrap();
    assert_eq!((r.ticks_run, r.guard_stopped, r.owed), (2, false, 0));
    assert!(!r.too_slow);
}

/// REQ-WEB-018, REQ-WEB-017: owed ticks are not dropped; they are due again
/// at the next frame, where the 50-tick cap applies afresh; a frame with
/// nothing due never reads the clock.
#[test]
fn req_web_018_owed_ticks_stay_due_and_cap_applies_afresh() {
    let mut fl = FrameLoop::new(0.0).unwrap();
    let mut sim = Stub::new();
    let mut c = Scripted::new(&[0.0, 7.0, 9.0]);
    let r = fl.frame(&mut sim, 40.0, &mut c.clock()).unwrap();
    assert_eq!((r.ticks_run, r.owed, r.dropped), (2, 38, 0));
    assert_eq!(fl.dropped_total(), 0, "owed ticks are not dropped");
    // Same timestamp: the owed 38 are due and run.
    let mut c = Scripted::new(&[0.0]);
    let r = fl.frame(&mut sim, 40.0, &mut c.clock()).unwrap();
    assert_eq!(
        (r.ticks_run, r.owed, r.dropped, r.guard_stopped),
        (38, 0, 0, false)
    );
    assert_eq!(c.reads, 39);
    // Nothing due: the clock is not read.
    let mut c = Scripted::new(&[0.0]);
    let r = fl.frame(&mut sim, 40.5, &mut c.clock()).unwrap();
    assert_eq!((r.ticks_run, r.owed), (0, 0));
    assert_eq!(c.reads, 0, "no clock read with due == 0");
    // Owe 49, then 10 ms later 59 are due: 50 run, 9 dropped.
    let mut c = Scripted::new(&[0.0, 8.0]);
    let r = fl.frame(&mut sim, 90.0, &mut c.clock()).unwrap();
    assert_eq!((r.ticks_run, r.owed), (1, 49));
    let mut c = Scripted::new(&[0.0]);
    let r = fl.frame(&mut sim, 100.0, &mut c.clock()).unwrap();
    assert_eq!((r.ticks_run, r.dropped, r.owed), (50, 9, 0));
    assert_eq!(fl.dropped_total(), 9);
    assert_eq!(fl.tick(), 91);
    assert_eq!(sim.ticks, (1..=91).collect::<Vec<_>>());
}

/// 99 999 fuel, the cost of one callback of the rules module under test (a
/// tick's budget is 200 000, so at most two such callbacks run per tick).
const FUEL_PER_CALLBACK: f64 = 99_999.0;

/// A step costing one or two 99 999-fuel callbacks (by `pattern`) at
/// `ns_per_fuel`, recording each step's start and end on the fake clock.
struct Fuel<'a> {
    clock: &'a AtomicU64,
    ms_per_callback: f64,
    pattern: Vec<u8>,
    steps: Vec<(f64, f64)>,
}

impl SimStep for Fuel<'_> {
    fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        out.tick = tick;
        let calls = self.pattern[(tick as usize) % self.pattern.len()];
        let start = read(self.clock);
        let end = start + self.ms_per_callback * f64::from(calls);
        self.clock.store(end.to_bits(), SeqCst);
        self.steps.push((start, end));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// REQ-WEB-018 (acceptance: "a module using 99 999 fuel per callback
    /// never runs more than one callback past 8 ms"): over many frames and
    /// costs, in every frame at most ONE step ends at or past 8 ms of
    /// script time, no step starts after that, and stepping resumes in the
    /// next frame.
    #[test]
    fn req_web_018_fuel_callbacks_never_more_than_one_past_8_ms(
        ns_per_fuel in 1u32..120,
        pattern in proptest::collection::vec(1u8..=2, 1..8),
        gaps in proptest::collection::vec(1u32..200, 1..60),
        idle in 0u32..20,
    ) {
        let clock = AtomicU64::new(0f64.to_bits());
        let ms_per_callback = FUEL_PER_CALLBACK * f64::from(ns_per_fuel) / 1e6;
        let mut sim = Fuel { clock: &clock, ms_per_callback, pattern, steps: Vec::new() };
        let mut fl = FrameLoop::new(0.0).unwrap();
        let mut raf = 0.0;
        let mut prev_stopped = false;
        for g in gaps {
            raf += f64::from(g) * 0.5;
            // Idle time between frames passes on the clock too.
            clock.store((read(&clock) + f64::from(idle)).to_bits(), SeqCst);
            let first = sim.steps.len();
            let mut reads: Vec<f64> = Vec::with_capacity(64);
            let r = {
                let mut clk = || {
                    let v = read(&clock);
                    reads.push(v);
                    v
                };
                fl.frame(&mut sim, raf, &mut clk).unwrap()
            };
            let steps = &sim.steps[first..];
            prop_assert_eq!(steps.len(), r.ticks_run as usize);
            prop_assert!(r.ticks_run <= 50);
            if steps.is_empty() {
                prop_assert!(reads.is_empty());
                prop_assert!(!prev_stopped, "owed ticks are due again and run next frame");
                prev_stopped = false;
                continue;
            }
            prop_assert_eq!(reads.len(), steps.len() + 1);
            let t0 = reads[0];
            let past = steps.iter().filter(|s| s.1 - t0 >= 8.0).count();
            prop_assert!(past <= 1, "{} steps ended past 8 ms in one frame", past);
            for (i, s) in steps.iter().enumerate() {
                prop_assert!(s.0 - t0 < 8.0, "step {} started at {} ms of script time", i, s.0 - t0);
                if s.1 - t0 >= 8.0 {
                    prop_assert_eq!(i, steps.len() - 1, "the step past 8 ms is the frame's last");
                }
            }
            prop_assert_eq!(r.guard_stopped, past == 1 && r.owed > 0);
            prev_stopped = r.guard_stopped;
        }
    }
}

// ------------------------------------------------------- 2 s throttle

/// Runs cap-dropping frames (each 100 ms after the last) at `rafs`,
/// returning the reports.
fn frames(fl: &mut FrameLoop, sim: &mut Stub<'_>, rafs: &[f64]) -> Vec<FrameReport> {
    rafs.iter()
        .map(|&raf| fl.frame(sim, raf, &mut || 0.0).unwrap())
        .collect()
}

fn hundreds(from: u32, to: u32) -> Vec<f64> {
    (from..=to).map(|k| f64::from(k) * 100.0).collect()
}

/// REQ-WEB-018: after 2 s of consecutive throttled frames (here: cap drops)
/// the report says `too_slow`: false at 1999.9 ms, true at 2000.0 ms, and
/// the message says the rules are too slow.
#[test]
fn req_web_018_too_slow_after_2_s_of_throttling() {
    assert_eq!(THROTTLE_LIMIT_MS, 2000.0);
    assert!(rules_too_slow_message().contains("rules too slow"));
    assert_eq!(rules_too_slow_message(), RULES_TOO_SLOW_MESSAGE);
    // 1999.9 ms: never too slow.
    let mut fl = FrameLoop::new(0.0).unwrap();
    let mut sim = Stub::new();
    let mut rafs = hundreds(1, 20);
    rafs.push(2099.9);
    for (raf, r) in rafs.iter().zip(frames(&mut fl, &mut sim, &rafs)) {
        assert!(r.dropped > 0, "raf {raf} is throttled");
        assert!(!r.too_slow, "raf {raf}: {} ms throttled", raf - 100.0);
    }
    assert!(!fl.too_slow());
    // 2000.0 ms: too slow, latched through further throttled frames.
    let mut fl = FrameLoop::new(0.0).unwrap();
    let rafs = hundreds(1, 25);
    let reps = frames(&mut fl, &mut sim, &rafs);
    for (raf, r) in rafs.iter().zip(&reps) {
        assert!(r.dropped > 0);
        assert_eq!(r.too_slow, *raf >= 2100.0, "raf {raf}");
    }
    assert!(fl.too_slow());
    // The first non-throttled frame clears it.
    let r = fl.frame(&mut sim, 2501.0, &mut || 0.0).unwrap();
    assert_eq!(
        (r.ticks_run, r.dropped, r.guard_stopped, r.too_slow),
        (1, 0, false, false)
    );
    assert!(!fl.too_slow());
    // A new run starts from its own first throttled frame.
    let r = fl.frame(&mut sim, 2601.0, &mut || 0.0).unwrap();
    assert!(r.dropped > 0 && !r.too_slow);
    // A frame with 0 due is not throttled: it ends the run too.
    let mut fl = FrameLoop::new(0.0).unwrap();
    frames(&mut fl, &mut sim, &hundreds(1, 21));
    assert!(fl.too_slow());
    let r = fl.frame(&mut sim, 2100.0, &mut || 0.0).unwrap();
    assert_eq!((r.ticks_run, r.too_slow), (0, false));
    assert!(!fl.too_slow());
}

/// REQ-WEB-018: one non-throttled frame in the middle resets the run; a
/// hide/resume resets it.
#[test]
fn req_web_018_throttle_run_resets() {
    let mut sim = Stub::new();
    let mut fl = FrameLoop::new(0.0).unwrap();
    frames(&mut fl, &mut sim, &hundreds(1, 10));
    let r = fl.frame(&mut sim, 1001.0, &mut || 0.0).unwrap();
    assert_eq!((r.dropped, r.guard_stopped), (0, false));
    // New run from 1100: 1000 ms at 2100, 1999.9-ish at 3000, 2000 at 3100.
    let rafs = hundreds(11, 31);
    let reps = frames(&mut fl, &mut sim, &rafs);
    for (raf, r) in rafs.iter().zip(&reps) {
        assert_eq!(r.too_slow, *raf >= 3100.0, "raf {raf}");
    }
    // Hide and resume end the run.
    let mut fl = FrameLoop::new(0.0).unwrap();
    frames(&mut fl, &mut sim, &hundreds(1, 21));
    assert!(fl.too_slow());
    fl.set_visible(false, 2100.0);
    let r = fl.frame(&mut sim, 2150.0, &mut || 0.0).unwrap();
    assert!(r.paused && !r.too_slow);
    fl.set_visible(true, 2200.0);
    assert!(!fl.too_slow());
    let rafs = hundreds(23, 42);
    for (raf, r) in rafs.iter().zip(frames(&mut fl, &mut sim, &rafs)) {
        assert!(r.dropped > 0);
        assert!(!r.too_slow, "raf {raf}: the run restarted at 2300");
    }
    let r = fl.frame(&mut sim, 4300.0, &mut || 0.0).unwrap();
    assert!(r.too_slow);
}

/// REQ-WEB-018: guard stops count as throttling as well as cap drops: one
/// frame per ms, each owing a tick because every tick costs 10 ms of script
/// time, goes "too slow" at 2000 ms and never drops.
#[test]
fn req_web_018_guard_stops_count_as_throttled() {
    let clock = AtomicU64::new(0f64.to_bits());
    let mut sim = Stub::charging(&clock, 10.0);
    let mut fl = FrameLoop::new(0.0).unwrap();
    for k in 2..=2010u32 {
        let raf = f64::from(k);
        let r = fl.frame(&mut sim, raf, &mut || read(&clock)).unwrap();
        assert_eq!(
            (r.ticks_run, r.dropped, r.guard_stopped, r.owed),
            (1, 0, true, 1)
        );
        assert_eq!(r.too_slow, raf - 2.0 >= 2000.0, "raf {raf}");
    }
    assert!(fl.too_slow());
    // Cheap ticks: the owed tick and the new one run, the run ends.
    sim.cost = 0.0;
    let r = fl.frame(&mut sim, 2011.0, &mut || read(&clock)).unwrap();
    assert_eq!(
        (r.ticks_run, r.guard_stopped, r.too_slow),
        (2, false, false)
    );
    assert!(!fl.too_slow());
}

// ------------------------------------------------- hashes unchanged

/// The CI fixture: the bundle zip and the recording bytes.
fn ci_fixture() -> &'static (Vec<u8>, Vec<u8>) {
    static F: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
    F.get_or_init(|| {
        let zip = replay_table_zip().expect("replay_table zip");
        let th = table_hash(&zip).expect("table hash");
        (zip.clone(), ci_recording(th).to_bytes())
    })
}

fn big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .name("spec-web-frame-guard".into())
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// `headless::replay`'s (state_hash, ext_hash) for ticks 0..=10 000 (the
/// oracle, computed once).
fn oracle() -> &'static Vec<(u64, u64)> {
    static O: OnceLock<Vec<(u64, u64)>> = OnceLock::new();
    O.get_or_init(|| {
        big_stack(|| {
            let (zip, rec) = ci_fixture();
            let d = replay(zip, rec, RecordingKind::Input).expect("replay");
            assert_eq!(d.len() as u64, CI_TICKS + 1);
            d.iter()
                .enumerate()
                .map(|(i, t)| {
                    assert_eq!(t.tick, i as u64);
                    (t.state_hash, t.ext_hash)
                })
                .collect()
        })
    })
}

/// Drives the real simulation through the recording by tick number, as
/// `headless::Player` does, recording each tick's hashes and charging
/// `cost` ms per tick on the fake clock.
struct Fixture<'a> {
    sim: &'a mut Simulation,
    player: Player<'a>,
    hashes: Vec<(u64, u64, u64)>,
    clock: &'a AtomicU64,
    cost: f64,
}

impl SimStep for Fixture<'_> {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], _out: &mut FrameStateSnapshot) {
        assert!(inputs.is_empty(), "no inputs were pushed to the loop");
        let t = self.player.prepare(self.sim).expect("prepare");
        assert_eq!(t, tick, "the loop's tick numbers are the simulation's");
        self.player.step(self.sim, t);
        self.hashes
            .push((tick, self.sim.state_hash(), ext_hash(self.sim)));
        let now = read(self.clock);
        self.clock.store((now + self.cost).to_bits(), SeqCst);
    }
}

#[derive(Clone, Copy, Debug)]
enum Pressure {
    /// 3 ms per tick, a frame every 16 ms: the guard stops most frames.
    Guard,
    /// A frame every 250 ms: 50 run, 200 dropped per frame.
    Cap,
    /// A frame every 16 ms, free ticks.
    None,
}

/// Runs the CI fixture through `FrameLoop::frame` under `p`; returns the
/// per-tick hashes and (frames with a guard stop, total dropped).
fn drive(p: Pressure) -> (Vec<(u64, u64, u64)>, u64, u64) {
    big_stack(move || {
        let (zip, rec) = ci_fixture();
        let (parsed, mut engine): (ParsedRecording, _) =
            load_for(zip, rec, RecordingKind::Input).expect("load_for");
        let clock = AtomicU64::new(0f64.to_bits());
        let (cost, gap) = match p {
            Pressure::Guard => (3.0, 16.0),
            Pressure::Cap => (0.0, 250.0),
            Pressure::None => (0.0, 16.0),
        };
        let mut fx = Fixture {
            sim: engine.sim_mut(),
            player: Player::new(&parsed),
            hashes: Vec::with_capacity(CI_TICKS as usize + 64),
            clock: &clock,
            cost,
        };
        let mut fl = FrameLoop::new(500.0).unwrap();
        let (mut raf, mut stops, mut frames) = (500.0, 0u64, 0u64);
        while fl.tick() < CI_TICKS {
            raf += gap;
            frames += 1;
            let r = fl.frame(&mut fx, raf, &mut || read(&clock)).unwrap();
            assert!(r.ticks_run >= 1 && r.ticks_run <= 50);
            if r.guard_stopped {
                stops += 1;
            }
            assert!(frames < 100_000);
        }
        (fx.hashes, stops, fl.dropped_total())
    })
}

fn assert_hashes_unchanged(p: Pressure, hashes: &[(u64, u64, u64)]) {
    let o = oracle();
    assert!(hashes.len() as u64 >= CI_TICKS);
    for (i, &(tick, s, e)) in hashes.iter().enumerate() {
        assert_eq!(tick, i as u64 + 1, "{p:?}: consecutive ticks");
        if tick > CI_TICKS {
            break;
        }
        assert_eq!(
            (s, e),
            o[tick as usize],
            "{p:?}: tick {tick} (state_hash, ext_hash) differ from headless::replay"
        );
    }
    let last = hashes[CI_TICKS as usize - 1];
    assert_eq!(last.0, CI_TICKS);
    assert_eq!(
        (last.1, last.2),
        (0x2509_7c21_c2c3_adc1, 0x282e_b5e2_d661_04e8),
        "{p:?}: the golden tick-10 000 hashes"
    );
}

/// REQ-WEB-018 ("replay hashes are unchanged"): with the guard stopping
/// frames early, every tick's `state_hash` and `ext_hash` equal
/// `headless::replay`'s, and tick 10 000 equals the golden.
#[test]
fn req_web_018_hashes_unchanged_under_guard() {
    let (h, stops, dropped) = drive(Pressure::Guard);
    assert!(stops > 100, "the guard stopped {stops} frames");
    let _ = dropped;
    assert_hashes_unchanged(Pressure::Guard, &h);
}

/// REQ-WEB-018, REQ-WEB-017: with the 50-tick cap dropping time on every
/// frame, the hashes are unchanged (dropping moves the epoch, never a tick
/// number).
#[test]
fn req_web_018_hashes_unchanged_under_cap_drops() {
    let (h, _stops, dropped) = drive(Pressure::Cap);
    assert!(dropped >= 30_000, "dropped {dropped} ticks");
    assert_hashes_unchanged(Pressure::Cap, &h);
}

/// REQ-WEB-018, D44: with no guard pressure and no drops the hashes are
/// unchanged.
#[test]
fn req_web_018_hashes_unchanged_without_pressure() {
    let (h, stops, dropped) = drive(Pressure::None);
    assert_eq!((stops, dropped), (0, 0));
    assert_hashes_unchanged(Pressure::None, &h);
}
