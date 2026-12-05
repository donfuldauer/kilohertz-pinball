//! #179 KP-085 Independent Tester: the web frame loop (D44; SPEC §0 row D44,
//! SPEC §2.2 "Web build"; REQ-WEB-017, REQ-WEB-019, REQ-LAT-004 on the
//! browser clock).
//!
//! Black-box tests of `pin_web::frame` written from the #179 brief alone:
//! exact tick placement of `event.timeStamp`-stamped inputs in all three
//! flipper staging modes (driven through the real `pin_input` ingest and
//! staging router), the 50-tick cap with dropped ticks counted, the
//! hidden-tab pause with a fresh epoch on resume, the validated `f64` tick
//! count API, the input queue rules, property tests against an independent
//! model of the loop written here, and zero heap allocations after
//! `FrameLoop::new`.
//!
//! Every clock here is an injected fake (R6, D8): nothing sleeps and nothing
//! reads `Instant` or `SystemTime`.

use arrayvec::ArrayVec;
use pin_core::flipper::FlipperStagingMode;
use pin_core::ids::FlipperId;
use pin_core::input::{CabinetAxis, CabinetInput, InputEvent, InputEventKind};
use pin_core::{FrameStateSnapshot, SimStep, TICK_NS};
use pin_input::{
    DEFAULT_LOWER_THRESHOLD, DEFAULT_UPPER_THRESHOLD, FlipperStage, FlipperStagingRouter,
    IngestConfig, InputIngest, StagingEntry,
};
use pin_sim::alloc_guard::{CountingAlloc, count_allocs, is_installed};
use pin_web::frame::{
    FrameError, FrameLoop, FrameReport, INPUT_QUEUE_CAPACITY, MAX_INPUTS_PER_TICK,
    MAX_TICKS_PER_CALL, MAX_TICKS_PER_FRAME, ms_to_ns, validate_tick_count,
};
use proptest::prelude::*;
use std::collections::VecDeque;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const MS: u64 = 1_000_000;

// ------------------------------------------------------------------ stubs

/// A clock that never moves: the 8 ms guard never trips.
fn still() -> impl FnMut() -> f64 {
    || 0.0
}

/// A clock that fails the test when read (hidden frames, `due == 0`).
fn forbidden() -> impl FnMut() -> f64 {
    || panic!("the clock must not be read here")
}

/// Records every `step_1ms` call: its tick and the events it received.
#[derive(Default)]
struct Rec {
    calls: Vec<(u64, Vec<InputEvent>)>,
}

impl SimStep for Rec {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        out.tick = tick;
        self.calls.push((tick, inputs.to_vec()));
    }
}

impl Rec {
    fn ticks(&self) -> Vec<u64> {
        self.calls.iter().map(|c| c.0).collect()
    }
    /// (tick, event) for every delivered event, in delivery order.
    fn delivered(&self) -> Vec<(u64, InputEvent)> {
        self.calls
            .iter()
            .flat_map(|(t, e)| e.iter().map(move |e| (*t, *e)))
            .collect()
    }
}

/// Feeds the delivered events into the real `pin_input` ingest (tick clock,
/// epoch 0, no debounce) and staging router, as the native sim does, and
/// records the tick of every flipper change.
struct Flip {
    ingest: InputIngest,
    router: FlipperStagingRouter,
    log: Vec<(u64, FlipperId, bool)>,
}

impl Flip {
    fn new(entries: &[StagingEntry]) -> Flip {
        Flip {
            ingest: InputIngest::new(IngestConfig {
                epoch_ns: 0,
                debounce_ms: 0,
            }),
            router: FlipperStagingRouter::new(entries).expect("router"),
            log: Vec::new(),
        }
    }
}

impl SimStep for Flip {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        out.tick = tick;
        for e in inputs {
            assert!(
                e.timestamp_ns <= tick * MS,
                "REQ-LAT-004: tick {tick} got an event stamped {} ns on the tick clock",
                e.timestamp_ns
            );
            self.ingest.push(*e).expect("ingest capacity");
        }
        let f = self.ingest.advance(tick);
        let mut changes = ArrayVec::new();
        self.router.update(&f, &mut changes);
        self.log
            .extend(changes.iter().map(|&(id, on)| (tick, id, on)));
    }
}

/// Counts ticks only; allocation-free.
#[derive(Default)]
struct Count {
    ticks: u64,
    last: u64,
    events: u64,
}

impl SimStep for Count {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        out.tick = tick;
        self.ticks += 1;
        self.last = tick;
        self.events += inputs.len() as u64;
    }
}

// --------------------------------------------------------- staging modes

/// The three staging modes under test and the event kinds that press and
/// release them.
#[derive(Clone, Copy, Debug)]
enum Mode {
    Dedicated,
    Parallel,
    Dual,
}

impl Mode {
    const ALL: [Mode; 3] = [Mode::Dedicated, Mode::Parallel, Mode::Dual];

    fn entries(self) -> Vec<StagingEntry> {
        let dual = FlipperStagingMode::DualStageThreshold {
            axis: CabinetAxis::RightFlipper,
            lower_threshold: DEFAULT_LOWER_THRESHOLD,
            upper_threshold: DEFAULT_UPPER_THRESHOLD,
        };
        match self {
            Mode::Dedicated => vec![StagingEntry {
                flipper: FlipperId(0),
                mode: FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
                stage: FlipperStage::Lower,
            }],
            Mode::Parallel => vec![
                StagingEntry {
                    flipper: FlipperId(0),
                    mode: FlipperStagingMode::ParallelLinked(CabinetInput::LeftFlipper),
                    stage: FlipperStage::Lower,
                },
                StagingEntry {
                    flipper: FlipperId(1),
                    mode: FlipperStagingMode::ParallelLinked(CabinetInput::LeftFlipper),
                    stage: FlipperStage::Upper,
                },
            ],
            Mode::Dual => vec![
                StagingEntry {
                    flipper: FlipperId(0),
                    mode: dual,
                    stage: FlipperStage::Lower,
                },
                StagingEntry {
                    flipper: FlipperId(1),
                    mode: dual,
                    stage: FlipperStage::Upper,
                },
            ],
        }
    }

    fn flippers(self) -> Vec<FlipperId> {
        self.entries().iter().map(|e| e.flipper).collect()
    }

    fn event(self, pressed: bool) -> InputEventKind {
        match self {
            Mode::Dedicated | Mode::Parallel => InputEventKind::Button {
                input: CabinetInput::LeftFlipper,
                pressed,
            },
            Mode::Dual => InputEventKind::Axis {
                axis: CabinetAxis::RightFlipper,
                value: if pressed { 1.0 } else { 0.0 },
            },
        }
    }
}

/// The first executed tick `k >= first` whose end `epoch + k` ms is at or
/// after `t` ms (all values exactly representable).
fn expected_tick(t_ms: f64, epoch_ms: f64, first: u64) -> u64 {
    let k = (t_ms - epoch_ms).ceil();
    let k = if k < 0.0 { 0 } else { k as u64 };
    k.max(first)
}

/// The log a press at tick `p` and a release at tick `r` produce.
fn expected_log(mode: Mode, p: u64, r: u64) -> Vec<(u64, FlipperId, bool)> {
    let mut v: Vec<_> = mode.flippers().into_iter().map(|f| (p, f, true)).collect();
    v.extend(mode.flippers().into_iter().map(|f| (r, f, false)));
    v
}

/// REQ-WEB-019, REQ-LAT-004 (browser clock), D44: with nothing dropped or
/// paused, a press or release stamped `t` ms actuates in exactly tick
/// `max(1, ceil(t - start))` in all three staging modes, for starts 0 and
/// 1234.5 ms, on a tick boundary and 0.5 ms either side of it, whatever the
/// frame cadence.
#[test]
fn req_web_019_tick_placement_exact_all_staging_modes() {
    for mode in Mode::ALL {
        for start in [0.0, 1234.5] {
            for base in [-0.5, 0.0, 0.5, 1.0, 9.5, 10.0, 10.5, 33.0] {
                for gap in [2.5, 3.0, 3.5, 17.0] {
                    for cadence in [1.0, 16.75, 49.0] {
                        let (tp, tr) = (start + base, start + base + gap);
                        if tp < 0.0 {
                            continue; // not a valid browser timestamp
                        }
                        let mut fl = FrameLoop::new(start).unwrap();
                        let mut sim = Flip::new(&mode.entries());
                        fl.push_input(tp, mode.event(true)).unwrap();
                        fl.push_input(tr, mode.event(false)).unwrap();
                        let mut raf = start;
                        while raf < start + 80.0 {
                            raf += cadence;
                            let r = fl.frame(&mut sim, raf, &mut still()).unwrap();
                            assert_eq!(r.dropped, 0);
                        }
                        let p = expected_tick(tp, start, 1);
                        let rl = expected_tick(tr, start, 1);
                        assert_eq!(p, (base.ceil().max(1.0)) as u64);
                        assert_eq!(
                            sim.log,
                            expected_log(mode, p, rl),
                            "{mode:?} start={start} press={tp} release={tr} cadence={cadence}"
                        );
                    }
                }
            }
        }
    }
}

/// REQ-WEB-019, REQ-LAT-004, REQ-WEB-017: after ticks were dropped the
/// epoch absorbs the drop: an event stamped after the drop actuates in the
/// tick whose end (on the shifted epoch) first reaches its stamp, and an
/// event stamped inside the dropped time is applied in the next executed
/// tick, in all three staging modes.
#[test]
fn req_web_019_tick_placement_after_drop_all_staging_modes() {
    for mode in Mode::ALL {
        for start in [0.0, 1234.5] {
            for off in [-0.5f64, 0.0, 0.5, 7.0, 7.5, 8.0] {
                let mut fl = FrameLoop::new(start).unwrap();
                let mut sim = Flip::new(&mode.entries());
                let r = fl.frame(&mut sim, start + 100.0, &mut still()).unwrap();
                assert_eq!((r.ticks_run, r.dropped), (50, 50));
                let epoch = start + 50.0;
                assert_eq!(fl.epoch_ns(), ms_to_ns(epoch).unwrap());
                // The press is stamped after the last executed tick's end
                // (start + 100), the release later still.
                let (tp, tr) = (start + 100.0 + off.max(0.25), start + 100.0 + off + 6.0);
                fl.push_input(tp, mode.event(true)).unwrap();
                fl.push_input(tr, mode.event(false)).unwrap();
                for k in 1..=40 {
                    let r = fl.frame(&mut sim, start + 100.0 + f64::from(k), &mut still());
                    assert_eq!(r.unwrap().dropped, 0);
                }
                let p = expected_tick(tp, epoch, 51);
                let rl = expected_tick(tr, epoch, 51);
                assert_eq!(
                    sim.log,
                    expected_log(mode, p, rl),
                    "{mode:?} start={start} off={off}"
                );
            }
            // Stamped inside the dropped time (pushed after the dropping
            // frame): applied in the next executed tick, 51.
            let mut fl = FrameLoop::new(start).unwrap();
            let mut sim = Flip::new(&mode.entries());
            fl.frame(&mut sim, start + 100.0, &mut still()).unwrap();
            fl.push_input(start + 20.5, mode.event(true)).unwrap();
            fl.push_input(start + 60.0, mode.event(false)).unwrap();
            fl.frame(&mut sim, start + 101.0, &mut still()).unwrap();
            fl.frame(&mut sim, start + 102.0, &mut still()).unwrap();
            // Both are due at tick 51: the press and release are applied in
            // the same tick, so the router sees the final (released) state.
            assert_eq!(fl.tick(), 52);
            assert_eq!(fl.queued_inputs(), 0);
            assert_eq!(fl.inputs_delivered(), 2);
            let mut fl = FrameLoop::new(start).unwrap();
            let mut sim = Flip::new(&mode.entries());
            fl.frame(&mut sim, start + 100.0, &mut still()).unwrap();
            fl.push_input(start + 20.5, mode.event(true)).unwrap();
            fl.frame(&mut sim, start + 101.0, &mut still()).unwrap();
            fl.push_input(start + 101.5, mode.event(false)).unwrap();
            fl.frame(&mut sim, start + 103.0, &mut still()).unwrap();
            assert_eq!(
                sim.log,
                expected_log(mode, 51, 52),
                "{mode:?} start={start}"
            );
        }
    }
}

/// REQ-WEB-019, REQ-LAT-004, REQ-WEB-017: after a pause and resume the
/// fresh epoch places events exactly (`epoch = now - tick` ms), and an
/// event stamped while the tab was hidden is applied in the first tick
/// after resume, in all three staging modes.
#[test]
fn req_web_019_tick_placement_after_pause_resume_all_staging_modes() {
    for mode in Mode::ALL {
        for start in [0.0, 1234.5] {
            for off in [3.5, 4.0, 4.5, 24.75] {
                let mut fl = FrameLoop::new(start).unwrap();
                let mut sim = Flip::new(&mode.entries());
                fl.frame(&mut sim, start + 20.0, &mut still()).unwrap();
                assert_eq!(fl.tick(), 20);
                fl.set_visible(false, start + 20.5);
                let r = fl.frame(&mut sim, start + 500.0, &mut forbidden()).unwrap();
                assert!(r.paused);
                // A press stamped while hidden.
                fl.push_input(start + 600.0, mode.event(true)).unwrap();
                let now = start + 1000.25;
                fl.set_visible(true, now);
                let epoch = now - 20.0;
                assert_eq!(fl.epoch_ns(), ms_to_ns(epoch).unwrap());
                let tr = now + off;
                fl.push_input(tr, mode.event(false)).unwrap();
                for k in 1..=40 {
                    let r = fl
                        .frame(&mut sim, now + f64::from(k), &mut still())
                        .unwrap();
                    assert_eq!((r.ticks_run, r.dropped), (1, 0));
                }
                let rl = expected_tick(tr, epoch, 21);
                assert_eq!(
                    sim.log,
                    expected_log(mode, 21, rl),
                    "{mode:?} start={start} off={off}"
                );
                assert_eq!(fl.tick(), 60);
            }
        }
    }
}

// ------------------------------------------------------------ the 50 cap

/// REQ-WEB-017, D44, SPEC §2.2: due 49, 50, 51, 120 and 10 000 ticks run
/// 49, 50, 50, 50, 50 and drop 0, 0, 1, 70, 9 950; the epoch shifts by
/// exactly `dropped * TICK_NS`; the tick counter is the number of executed
/// ticks; step numbers are consecutive from 1.
#[test]
fn req_web_017_fifty_tick_cap_drops_and_counts() {
    assert_eq!(MAX_TICKS_PER_FRAME, 50);
    assert_eq!(TICK_NS, MS);
    for start in [0.0, 1234.5] {
        for (due, run, dropped) in [
            (49u64, 49u32, 0u64),
            (50, 50, 0),
            (51, 50, 1),
            (120, 50, 70),
            (10_000, 50, 9_950),
        ] {
            let mut fl = FrameLoop::new(start).unwrap();
            let mut sim = Rec::default();
            let e0 = fl.epoch_ns();
            assert_eq!(e0, ms_to_ns(start).unwrap());
            let raf = start + due as f64;
            let r = fl.frame(&mut sim, raf, &mut still()).unwrap();
            assert_eq!(
                r,
                FrameReport {
                    ticks_run: run,
                    dropped,
                    guard_stopped: false,
                    owed: 0,
                    too_slow: false,
                    paused: false,
                },
                "due {due}"
            );
            assert_eq!(fl.dropped_total(), dropped);
            assert_eq!(fl.epoch_ns(), e0 + dropped * TICK_NS);
            assert_eq!(fl.tick(), u64::from(run));
            assert_eq!(sim.ticks(), (1..=u64::from(run)).collect::<Vec<_>>());
            assert_eq!(fl.snapshot().tick, u64::from(run));
            // The next frame computes its due ticks on the shifted epoch.
            let r2 = fl.frame(&mut sim, raf + 10.0, &mut still()).unwrap();
            assert_eq!((r2.ticks_run, r2.dropped), (10, 0), "due {due}");
            assert_eq!(fl.tick(), u64::from(run) + 10);
            // Nothing more is due at the same timestamp.
            let r3 = fl.frame(&mut sim, raf + 10.0, &mut forbidden()).unwrap();
            assert_eq!((r3.ticks_run, r3.dropped), (0, 0));
            assert_eq!(sim.ticks(), (1..=u64::from(run) + 10).collect::<Vec<_>>());
        }
    }
}

/// REQ-WEB-017: over a run of frames with large gaps, `dropped_total`
/// accumulates the reported drops, `tick()` is the sum of `ticks_run`, and
/// the epoch has moved by exactly the dropped time.
#[test]
fn req_web_017_dropped_total_accumulates_tick_is_sum_of_runs() {
    let mut fl = FrameLoop::new(10.0).unwrap();
    let mut sim = Rec::default();
    let (mut sum_run, mut sum_drop) = (0u64, 0u64);
    let mut raf = 10.0;
    for gap in [16.5, 120.0, 51.0, 0.0, 3.25, 1000.0, 49.75, 50.0, 77.0] {
        raf += gap;
        let r = fl.frame(&mut sim, raf, &mut still()).unwrap();
        assert!(r.ticks_run <= 50);
        sum_run += u64::from(r.ticks_run);
        sum_drop += r.dropped;
        assert_eq!(fl.dropped_total(), sum_drop);
        assert_eq!(fl.tick(), sum_run);
        assert_eq!(fl.epoch_ns(), ms_to_ns(10.0).unwrap() + sum_drop * TICK_NS);
        // Every due tick up to `raf` has been run or dropped.
        assert_eq!(
            (ms_to_ns(raf).unwrap() - ms_to_ns(10.0).unwrap()) / TICK_NS,
            sum_run + sum_drop
        );
    }
    assert_eq!(sim.ticks(), (1..=sum_run).collect::<Vec<_>>());
}

/// REQ-WEB-017, D44: rAF timestamps at or before the last executed tick's
/// end, or running backwards, give 0 due ticks, no drop and no panic.
#[test]
fn req_web_017_backwards_and_early_raf_give_zero_due() {
    let mut fl = FrameLoop::new(100.0).unwrap();
    let mut sim = Rec::default();
    for raf in [0.0, 50.0, 99.5, 100.0, 100.999] {
        let r = fl.frame(&mut sim, raf, &mut forbidden()).unwrap();
        assert_eq!((r.ticks_run, r.dropped, r.owed), (0, 0, 0), "raf {raf}");
    }
    fl.frame(&mut sim, 130.0, &mut still()).unwrap();
    assert_eq!(fl.tick(), 30);
    for raf in [129.0, 0.0, 130.5, 130.0] {
        let r = fl.frame(&mut sim, raf, &mut forbidden()).unwrap();
        assert_eq!((r.ticks_run, r.dropped), (0, 0), "raf {raf}");
    }
    assert_eq!(fl.tick(), 30);
    assert_eq!(fl.dropped_total(), 0);
}

// -------------------------------------------------------- pause / resume

/// REQ-WEB-017, D44, SPEC §2.2: hidden frames run nothing, report
/// `paused`, drop nothing and never read the clock; 1 s and 1 h hidden are
/// neither caught up nor counted; the first frame 1 ms after resume runs
/// exactly one tick.
#[test]
fn req_web_017_hidden_pauses_resume_takes_fresh_epoch() {
    for hidden_ms in [1_000.0, 3_600_000.0] {
        let mut fl = FrameLoop::new(0.0).unwrap();
        let mut sim = Rec::default();
        fl.frame(&mut sim, 20.0, &mut still()).unwrap();
        assert!(fl.visible());
        fl.set_visible(false, 20.0);
        assert!(!fl.visible());
        for raf in [21.0, 500.0, 20.0 + hidden_ms] {
            let r = fl.frame(&mut sim, raf, &mut forbidden()).unwrap();
            assert!(r.paused);
            assert_eq!((r.ticks_run, r.dropped, r.guard_stopped), (0, 0, false));
            assert!(!r.too_slow);
        }
        assert_eq!(fl.tick(), 20);
        let now = 20.0 + hidden_ms;
        fl.set_visible(true, now);
        assert!(fl.visible());
        assert_eq!(fl.epoch_ns(), ms_to_ns(now).unwrap() - 20 * TICK_NS);
        let r = fl.frame(&mut sim, now + 1.0, &mut still()).unwrap();
        assert_eq!((r.ticks_run, r.dropped, r.paused), (1, 0, false));
        let r = fl.frame(&mut sim, now + 17.0, &mut still()).unwrap();
        assert_eq!((r.ticks_run, r.dropped), (16, 0));
        assert_eq!(
            fl.dropped_total(),
            0,
            "hidden time is not counted as dropped"
        );
        assert_eq!(fl.tick(), 37);
        assert_eq!(sim.ticks(), (1..=37).collect::<Vec<_>>());
    }
}

/// REQ-WEB-017: `set_visible` is idempotent, `true` while visible changes
/// nothing, an invalid `now_ms` is ignored, and inputs queued while hidden
/// are delivered by the first tick after resume.
#[test]
fn req_web_017_set_visible_idempotent_invalid_ignored_hidden_inputs_kept() {
    let mut fl = FrameLoop::new(5.0).unwrap();
    let mut sim = Rec::default();
    fl.frame(&mut sim, 15.0, &mut still()).unwrap();
    let e = fl.epoch_ns();
    fl.set_visible(true, 999.0);
    assert_eq!(fl.epoch_ns(), e, "true while visible changes nothing");
    fl.set_visible(false, 16.0);
    fl.set_visible(false, 400.0);
    assert!(!fl.visible());
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        fl.set_visible(true, bad);
        assert!(!fl.visible(), "invalid now_ms {bad} is ignored");
        assert_eq!(fl.epoch_ns(), e);
        assert!(fl.frame(&mut sim, 500.0, &mut forbidden()).unwrap().paused);
    }
    let kind = |v: f32| InputEventKind::Axis {
        axis: CabinetAxis::Plunger,
        value: v,
    };
    fl.push_input(450.0, kind(0.25)).unwrap();
    fl.push_input(16.5, kind(0.5)).unwrap();
    assert_eq!(fl.queued_inputs(), 2);
    fl.set_visible(true, 1000.0);
    fl.set_visible(true, 2000.0);
    assert_eq!(fl.epoch_ns(), ms_to_ns(1000.0).unwrap() - 10 * TICK_NS);
    fl.frame(&mut sim, 1003.0, &mut still()).unwrap();
    assert_eq!(fl.queued_inputs(), 0);
    let d = sim.delivered();
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].0, 11, "first tick after resume");
    assert_eq!(d[1].0, 11);
    assert_eq!(d[0].1.kind, kind(0.25), "arrival order kept");
    assert_eq!(d[1].1.kind, kind(0.5));
    // Stamped before the fresh epoch: the tick-clock stamp saturates at 0.
    assert_eq!(d[0].1.timestamp_ns, 0);
    assert_eq!(d[1].1.timestamp_ns, 0);
}

// ------------------------------------------------------- tick-count API

/// The brief's rule for `validate_tick_count`, written independently.
fn tick_count_oracle(n: f64) -> Result<u32, FrameError> {
    if n.is_nan() || n.is_infinite() || n < 0.0 || n.fract() != 0.0 || n > 10_000.0 {
        Err(FrameError::BadTickCount)
    } else {
        Ok(n as u32)
    }
}

/// D44, REQ-WEB-017 (issue #179: "the API takes f64, validates it, and
/// refuses more than 10 000 ticks per call"): negative, fractional,
/// non-finite and over-limit counts are refused; 0, -0.0 and 10 000 pass.
#[test]
fn req_web_017_validate_tick_count_rules() {
    assert_eq!(MAX_TICKS_PER_CALL, 10_000);
    let cases: [(f64, Result<u32, FrameError>); 16] = [
        (-1.0, Err(FrameError::BadTickCount)),
        (-0.5, Err(FrameError::BadTickCount)),
        (-0.0, Ok(0)),
        (0.0, Ok(0)),
        (1.0, Ok(1)),
        (0.5, Err(FrameError::BadTickCount)),
        (f64::NAN, Err(FrameError::BadTickCount)),
        (f64::INFINITY, Err(FrameError::BadTickCount)),
        (f64::NEG_INFINITY, Err(FrameError::BadTickCount)),
        (10_000.0, Ok(10_000)),
        (10_001.0, Err(FrameError::BadTickCount)),
        (4_294_967_295.0, Err(FrameError::BadTickCount)),
        (4_294_967_296.0, Err(FrameError::BadTickCount)),
        (1e300, Err(FrameError::BadTickCount)),
        (-1e300, Err(FrameError::BadTickCount)),
        (9_999.999, Err(FrameError::BadTickCount)),
    ];
    for (n, want) in cases {
        assert_eq!(validate_tick_count(n), want, "n = {n}");
        assert_eq!(tick_count_oracle(n), want, "oracle self-check n = {n}");
    }
}

/// D44, REQ-WEB-017: a refused count runs no tick and changes nothing;
/// `run_ticks(10_000.0)` runs exactly 10 000 ticks back to back with no
/// clock, cap or guard; inputs are placed by the same per-tick rule.
#[test]
fn req_web_017_run_ticks_validated_and_exact() {
    let mut fl = FrameLoop::new(1234.5).unwrap();
    let mut sim = Rec::default();
    fl.push_input(
        1240.0,
        InputEventKind::Button {
            input: CabinetInput::Start,
            pressed: true,
        },
    )
    .unwrap();
    let e = fl.epoch_ns();
    for bad in [
        -1.0,
        -0.5,
        0.5,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        10_001.0,
        4_294_967_295.0,
        4_294_967_296.0,
        1e300,
        -1e300,
    ] {
        assert_eq!(
            fl.run_ticks(&mut sim, bad),
            Err(FrameError::BadTickCount),
            "{bad}"
        );
        assert_eq!(fl.tick(), 0);
        assert_eq!(fl.epoch_ns(), e);
        assert_eq!(fl.queued_inputs(), 1);
        assert!(sim.calls.is_empty());
    }
    assert_eq!(fl.run_ticks(&mut sim, 0.0), Ok(0));
    assert_eq!(fl.run_ticks(&mut sim, -0.0), Ok(0));
    assert!(sim.calls.is_empty());
    assert_eq!(fl.run_ticks(&mut sim, 10_000.0), Ok(10_000));
    assert_eq!(fl.tick(), 10_000);
    assert_eq!(fl.epoch_ns(), e, "run_ticks never drops");
    assert_eq!(fl.dropped_total(), 0);
    assert_eq!(sim.ticks(), (1..=10_000).collect::<Vec<_>>());
    let d = sim.delivered();
    assert_eq!(d.len(), 1);
    // 1240.0 - 1234.5 = 5.5 ms: tick 6.
    assert_eq!(d[0].0, 6);
    assert_eq!(d[0].1.timestamp_ns, 5_500_000);
    assert_eq!(fl.run_ticks(&mut sim, 1.0), Ok(1));
    assert_eq!(fl.tick(), 10_001);
}

// ----------------------------------------------------------------- inputs

/// REQ-WEB-019: invalid stamps are refused with `BadTimestamp` and change
/// nothing; `FrameLoop::new` and `frame` refuse invalid timestamps too.
#[test]
fn req_web_019_invalid_stamps_refused() {
    for bad in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.0,
        -1e-9,
        -1e300,
    ] {
        assert_eq!(ms_to_ns(bad), Err(FrameError::BadTimestamp), "{bad}");
        assert!(matches!(FrameLoop::new(bad), Err(FrameError::BadTimestamp)));
        let mut fl = FrameLoop::new(0.0).unwrap();
        let mut sim = Rec::default();
        let k = InputEventKind::Button {
            input: CabinetInput::Tilt,
            pressed: true,
        };
        assert_eq!(fl.push_input(bad, k), Err(FrameError::BadTimestamp));
        assert_eq!(fl.queued_inputs(), 0);
        assert_eq!(
            fl.frame(&mut sim, bad, &mut forbidden()),
            Err(FrameError::BadTimestamp)
        );
        fl.set_visible(false, 0.0);
        assert_eq!(
            fl.frame(&mut sim, bad, &mut forbidden()),
            Err(FrameError::BadTimestamp),
            "step 1 (validation) comes before step 2 (hidden)"
        );
        assert_eq!(fl.tick(), 0);
    }
    assert_eq!(ms_to_ns(0.0), Ok(0));
    assert_eq!(ms_to_ns(1234.5), Ok(1_234_500_000));
    assert_eq!(ms_to_ns(1e-7), Ok(0));
    assert_eq!(ms_to_ns(0.00075), Ok(750));
    assert_eq!(ms_to_ns(0.25), Ok(250_000));
}

/// REQ-WEB-019: the queue holds `INPUT_QUEUE_CAPACITY` events; one more is
/// refused with `InputQueueFull` and counted; none are lost.
#[test]
fn req_web_019_input_queue_capacity_and_refused_counter() {
    assert_eq!(INPUT_QUEUE_CAPACITY, 1024);
    let mut fl = FrameLoop::new(0.0).unwrap();
    let k = |i: usize| InputEventKind::Axis {
        axis: CabinetAxis::NudgeX,
        value: i as f32,
    };
    for i in 0..INPUT_QUEUE_CAPACITY {
        fl.push_input(0.5, k(i)).unwrap();
    }
    assert_eq!(fl.queued_inputs(), INPUT_QUEUE_CAPACITY);
    assert_eq!(fl.push_input(0.5, k(9999)), Err(FrameError::InputQueueFull));
    assert_eq!(fl.push_input(0.5, k(9999)), Err(FrameError::InputQueueFull));
    assert_eq!(fl.inputs_refused(), 2);
    assert_eq!(fl.queued_inputs(), INPUT_QUEUE_CAPACITY);
    let mut sim = Rec::default();
    fl.frame(&mut sim, 4.0, &mut still()).unwrap();
    let d = sim.delivered();
    assert_eq!(d.len(), INPUT_QUEUE_CAPACITY);
    for (i, (_, e)) in d.iter().enumerate() {
        assert_eq!(e.kind, k(i));
    }
    assert_eq!(fl.inputs_delivered(), INPUT_QUEUE_CAPACITY as u64);
    assert_eq!(fl.queued_inputs(), 0);
    fl.push_input(5.0, k(1)).unwrap();
    assert_eq!(fl.queued_inputs(), 1);
}

/// REQ-WEB-019, REQ-LAT-004: at most 256 events per tick; the rest are
/// delivered in the next executed tick, in arrival order.
#[test]
fn req_web_019_at_most_256_inputs_per_tick() {
    assert_eq!(MAX_INPUTS_PER_TICK, 256);
    let mut fl = FrameLoop::new(0.0).unwrap();
    let k = |i: usize| InputEventKind::Axis {
        axis: CabinetAxis::Plunger,
        value: i as f32,
    };
    for i in 0..600 {
        fl.push_input(0.5, k(i)).unwrap();
    }
    let mut sim = Rec::default();
    fl.frame(&mut sim, 2.0, &mut still()).unwrap();
    assert_eq!(sim.calls[0].1.len(), 256);
    assert_eq!(sim.calls[1].1.len(), 256);
    assert_eq!(fl.queued_inputs(), 88);
    fl.frame(&mut sim, 10.0, &mut still()).unwrap();
    assert_eq!(
        sim.calls[2].1.len(),
        88,
        "the rest in the next executed tick"
    );
    let d = sim.delivered();
    assert_eq!(d.len(), 600);
    for (i, (_, e)) in d.iter().enumerate() {
        assert_eq!(e.kind, k(i), "arrival order");
        assert_eq!(e.timestamp_ns, 500_000);
    }
}

/// REQ-LAT-004: head-of-line: delivery stops at the first queued event
/// whose stamp is after the tick's end; events behind it wait.
#[test]
fn req_lat_004_head_of_line_delivery() {
    let mut fl = FrameLoop::new(0.0).unwrap();
    let k = |v: f32| InputEventKind::Axis {
        axis: CabinetAxis::NudgeY,
        value: v,
    };
    fl.push_input(0.25, k(1.0)).unwrap();
    fl.push_input(5.0, k(2.0)).unwrap();
    fl.push_input(1.0, k(3.0)).unwrap();
    fl.push_input(2.0, k(4.0)).unwrap();
    fl.push_input(5.5, k(5.0)).unwrap();
    let mut sim = Rec::default();
    fl.frame(&mut sim, 10.0, &mut still()).unwrap();
    let got: Vec<(u64, InputEventKind, u64)> = sim
        .delivered()
        .into_iter()
        .map(|(t, e)| (t, e.kind, e.timestamp_ns))
        .collect();
    assert_eq!(
        got,
        vec![
            (1, k(1.0), 250_000),
            (5, k(2.0), 5_000_000),
            (5, k(3.0), 1_000_000),
            (5, k(4.0), 2_000_000),
            (6, k(5.0), 5_500_000),
        ]
    );
}

/// REQ-LAT-004: the delivered `timestamp_ns` is the tick-clock stamp
/// `raw - epoch` (saturating at 0), including after a drop; an event pushed
/// after its tick ran is applied in the next executed tick.
#[test]
fn req_lat_004_delivered_stamp_is_tick_clock() {
    let mut fl = FrameLoop::new(1234.5).unwrap();
    let k = InputEventKind::Button {
        input: CabinetInput::Action,
        pressed: true,
    };
    let mut sim = Rec::default();
    fl.push_input(1240.25, k).unwrap();
    fl.push_input(1000.0, k).unwrap();
    fl.frame(&mut sim, 1244.5, &mut still()).unwrap();
    assert_eq!(fl.tick(), 10);
    // Late: stamped in tick 3, which has run.
    fl.push_input(1236.75, k).unwrap();
    fl.frame(&mut sim, 1246.5, &mut still()).unwrap();
    // A drop: the epoch moves by 100 ms.
    fl.frame(&mut sim, 1246.5 + 150.0, &mut still()).unwrap();
    assert_eq!(fl.dropped_total(), 100);
    fl.push_input(1246.5 + 150.0 + 0.5, k).unwrap();
    fl.frame(&mut sim, 1246.5 + 152.0, &mut still()).unwrap();
    let got: Vec<(u64, u64)> = sim
        .delivered()
        .into_iter()
        .map(|(t, e)| (t, e.timestamp_ns))
        .collect();
    let epoch2 = 1_334_500_000u64; // 1234.5 ms + 100 dropped ms
    assert_eq!(
        got,
        vec![
            (6, 5_750_000),
            (6, 0),
            (11, 2_250_000),
            (63, 1_397_000_000 - epoch2),
        ]
    );
}

// -------------------------------------------------- independent model

/// The loop as the #179 brief specifies it, written independently (the
/// oracle of the property tests). The fake clock charges `cost` ms per
/// executed tick.
#[derive(Clone, Debug)]
struct Model {
    tick: u64,
    epoch: u64,
    visible: bool,
    dropped_total: u64,
    queue: VecDeque<(u64, InputEventKind)>,
    refused: u64,
    delivered: u64,
    run_start: Option<f64>,
    too_slow: bool,
}

fn ns_oracle(ms: f64) -> Option<u64> {
    if ms.is_nan() || ms.is_infinite() || ms < 0.0 {
        None
    } else {
        Some((ms * 1e6).round() as u64)
    }
}

impl Model {
    fn new(start: f64) -> Option<Model> {
        Some(Model {
            tick: 0,
            epoch: ns_oracle(start)?,
            visible: true,
            dropped_total: 0,
            queue: VecDeque::new(),
            refused: 0,
            delivered: 0,
            run_start: None,
            too_slow: false,
        })
    }

    fn push(&mut self, ms: f64, kind: InputEventKind) -> Result<(), FrameError> {
        let raw = ns_oracle(ms).ok_or(FrameError::BadTimestamp)?;
        if self.queue.len() == 1024 {
            self.refused += 1;
            return Err(FrameError::InputQueueFull);
        }
        self.queue.push_back((raw, kind));
        Ok(())
    }

    fn one_tick(&mut self, out: &mut Vec<(u64, InputEvent)>) {
        self.tick += 1;
        let end = self.epoch.saturating_add(self.tick.saturating_mul(TICK_NS));
        let mut n = 0;
        while let Some(&(raw, kind)) = self.queue.front() {
            if raw > end || n == 256 {
                break;
            }
            self.queue.pop_front();
            n += 1;
            self.delivered += 1;
            out.push((
                self.tick,
                InputEvent {
                    timestamp_ns: raw.saturating_sub(self.epoch),
                    kind,
                },
            ));
        }
    }

    fn frame(
        &mut self,
        raf: f64,
        cost: f64,
        out: &mut Vec<(u64, InputEvent)>,
    ) -> Result<(FrameReport, u64), FrameError> {
        let raf_ns = ns_oracle(raf).ok_or(FrameError::BadTimestamp)?;
        if !self.visible {
            self.run_start = None;
            self.too_slow = false;
            return Ok((
                FrameReport {
                    ticks_run: 0,
                    dropped: 0,
                    guard_stopped: false,
                    owed: 0,
                    too_slow: false,
                    paused: true,
                },
                0,
            ));
        }
        let mut due = (raf_ns.saturating_sub(self.epoch) / TICK_NS).saturating_sub(self.tick);
        let dropped = due.saturating_sub(50);
        if dropped > 0 {
            self.epoch = self.epoch.saturating_add(dropped.saturating_mul(TICK_NS));
            self.dropped_total = self.dropped_total.saturating_add(dropped);
            due = 50;
        }
        let mut ran = 0u64;
        let mut stopped = false;
        let mut elapsed = 0.0;
        let mut reads = 0;
        if due > 0 {
            reads = 1;
            while ran < due {
                self.one_tick(out);
                ran += 1;
                elapsed += cost;
                reads += 1;
                if elapsed >= 8.0 && ran < due {
                    stopped = true;
                    break;
                }
            }
        }
        let throttled = stopped || dropped > 0;
        if throttled {
            let t0 = *self.run_start.get_or_insert(raf);
            if raf - t0 >= 2000.0 {
                self.too_slow = true;
            }
        } else {
            self.run_start = None;
            self.too_slow = false;
        }
        Ok((
            FrameReport {
                ticks_run: ran as u32,
                dropped,
                guard_stopped: stopped,
                owed: due - ran,
                too_slow: self.too_slow,
                paused: false,
            },
            reads,
        ))
    }

    /// An invalid `now_ms` makes the whole call a no-op (DECISIONS "#179
    /// KP-085 tests — set_visible with an invalid now_ms"); hiding and
    /// resuming both end the throttle run (brief step 7).
    fn set_visible(&mut self, v: bool, now: f64) {
        let Some(ns) = ns_oracle(now) else { return };
        if v {
            if self.visible {
                return;
            }
            self.epoch = ns.saturating_sub(self.tick.saturating_mul(TICK_NS));
            self.visible = true;
        } else {
            self.visible = false;
        }
        self.run_start = None;
        self.too_slow = false;
    }

    fn run_ticks(&mut self, n: f64, out: &mut Vec<(u64, InputEvent)>) -> Result<u32, FrameError> {
        let n = tick_count_oracle(n)?;
        for _ in 0..n {
            self.one_tick(out);
        }
        Ok(n)
    }
}

/// A stub step charging `cost` ms of script time per tick on a shared fake
/// clock (stored as `f64` bits so the step stays `Send`).
struct Charging<'a> {
    clock: &'a std::sync::atomic::AtomicU64,
    cost: f64,
    rec: Rec,
}

impl SimStep for Charging<'_> {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        use std::sync::atomic::Ordering::SeqCst;
        let now = f64::from_bits(self.clock.load(SeqCst));
        self.clock.store((now + self.cost).to_bits(), SeqCst);
        self.rec.step_1ms(tick, inputs, out);
    }
}

#[derive(Clone, Debug)]
enum Op {
    /// Push stamped `now + offset` ms.
    Push(f64, u8),
    /// Advance `now` by the gap and run a frame at `now`.
    Frame(f64),
    /// A frame at `now - back` (a timestamp running backwards).
    Back(f64),
    Hide,
    /// Advance `now` by the gap and resume.
    Show(f64),
    /// `run_ticks(n)` while visible.
    Run(f64),
}

fn quarter(lo: i64, hi: i64) -> impl Strategy<Value = f64> {
    (lo..hi).prop_map(|q| q as f64 * 0.25)
}

fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (quarter(-40, 40), 0u8..4).prop_map(|(o, k)| Op::Push(o, k)),
        5 => quarter(0, 600).prop_map(Op::Frame),
        1 => quarter(0, 40).prop_map(Op::Frame).prop_map(|o| match o {
            Op::Frame(b) => Op::Back(b),
            o => o,
        }),
        1 => Just(Op::Hide),
        1 => prop_oneof![quarter(0, 400), Just(3_600_000.0)].prop_map(Op::Show),
        1 => prop_oneof![
            (0i64..120).prop_map(|n| n as f64),
            Just(-1.0),
            Just(0.5),
            Just(10_001.0),
        ]
        .prop_map(Op::Run),
    ]
}

fn kind_of(k: u8, seq: u32) -> InputEventKind {
    match k {
        0 => InputEventKind::Button {
            input: CabinetInput::LeftFlipper,
            pressed: seq.is_multiple_of(2),
        },
        1 => InputEventKind::Button {
            input: CabinetInput::RightFlipper,
            pressed: !seq.is_multiple_of(2),
        },
        // The sequence number in the value identifies each event.
        _ => InputEventKind::Axis {
            axis: CabinetAxis::Plunger,
            value: seq as f32,
        },
    }
}

fn check_accessors(fl: &FrameLoop, m: &Model) -> Result<(), TestCaseError> {
    prop_assert_eq!(fl.tick(), m.tick);
    prop_assert_eq!(fl.epoch_ns(), m.epoch);
    prop_assert_eq!(fl.dropped_total(), m.dropped_total);
    prop_assert_eq!(fl.visible(), m.visible);
    prop_assert_eq!(fl.too_slow(), m.too_slow);
    prop_assert_eq!(fl.inputs_delivered(), m.delivered);
    prop_assert_eq!(fl.inputs_refused(), m.refused);
    prop_assert_eq!(fl.queued_inputs(), m.queue.len());
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// D44, REQ-WEB-017, REQ-WEB-019, REQ-LAT-004: random schedules of
    /// pushes, frames (forwards and backwards), hide/resume and `run_ticks`,
    /// with a fake clock charging 0-20 ms per tick, behave exactly as the
    /// independent model: same reports, same accessors, same deliveries;
    /// and the invariants hold (`ticks_run <= 50`, tick = sum of runs,
    /// step ticks consecutive from 1, no event before its stamp's tick,
    /// none lost, duplicated or reordered, `timestamp_ns <= tick * 1 ms`,
    /// `dropped_total` = sum of reported drops).
    #[test]
    fn req_web_017_019_schedules_match_independent_model(
        start_q in 0i64..8000,
        cost in prop_oneof![Just(0.0), Just(0.5), Just(1.0), Just(2.0), Just(3.0), Just(4.5), Just(8.0), Just(20.0)],
        ops in proptest::collection::vec(arb_op(), 1..60),
    ) {
        let start = start_q as f64 * 0.25;
        let clock = std::sync::atomic::AtomicU64::new(0f64.to_bits());
        let mut fl = FrameLoop::new(start).unwrap();
        let mut m = Model::new(start).unwrap();
        let mut sim = Charging { clock: &clock, cost, rec: Rec::default() };
        let mut want: Vec<(u64, InputEvent)> = Vec::new();
        let mut now = start;
        let mut seq = 0u32;
        let (mut sum_run, mut sum_drop) = (0u64, 0u64);
        let mut pushed: Vec<(f64, InputEventKind)> = Vec::new();
        for op in ops {
            match op {
                Op::Push(off, k) => {
                    let kind = kind_of(k, seq);
                    seq += 1;
                    let t = (now + off).max(0.0);
                    prop_assert_eq!(fl.push_input(t, kind), m.push(t, kind));
                    pushed.push((t, kind));
                }
                Op::Frame(_) | Op::Back(_) => {
                    let raf = match op {
                        Op::Frame(g) => { now += g; now }
                        Op::Back(b) => (now - b).max(0.0),
                        _ => unreachable!(),
                    };
                    let mut reads = 0u64;
                    let mut clk = || {
                        reads += 1;
                        f64::from_bits(clock.load(std::sync::atomic::Ordering::SeqCst))
                    };
                    let got = fl.frame(&mut sim, raf, &mut clk).unwrap();
                    let (exp, exp_reads) = m.frame(raf, cost, &mut want).unwrap();
                    if exp.paused {
                        prop_assert!(got.paused);
                        prop_assert_eq!(
                            (got.ticks_run, got.dropped, got.guard_stopped, got.too_slow),
                            (0, 0, false, false)
                        );
                    } else {
                        prop_assert_eq!(&got, &exp, "raf {} cost {}", raf, cost);
                    }
                    prop_assert_eq!(reads, exp_reads, "clock reads");
                    prop_assert!(got.ticks_run <= 50);
                    sum_run += u64::from(got.ticks_run);
                    sum_drop += got.dropped;
                }
                Op::Hide => {
                    fl.set_visible(false, now);
                    m.set_visible(false, now);
                }
                Op::Show(g) => {
                    now += g;
                    fl.set_visible(true, now);
                    m.set_visible(true, now);
                }
                Op::Run(n) => {
                    if m.visible {
                        let got = fl.run_ticks(&mut sim, n);
                        let exp = m.run_ticks(n, &mut want);
                        prop_assert_eq!(&got, &exp);
                        if let Ok(k) = got {
                            sum_run += u64::from(k);
                        }
                    }
                }
            }
            check_accessors(&fl, &m)?;
        }
        prop_assert_eq!(fl.tick(), sum_run);
        prop_assert_eq!(fl.dropped_total(), sum_drop);
        let ticks = sim.rec.ticks();
        prop_assert_eq!(&ticks, &(1..=sum_run).collect::<Vec<_>>());
        let got = sim.rec.delivered();
        prop_assert_eq!(&got, &want);
        // Invariants stated directly (also implied by the model).
        for (t, e) in &got {
            prop_assert!(e.timestamp_ns <= t * MS);
        }
        // In order, no loss, no duplicate: delivered ++ queued == pushed
        // (the accepted ones).
        let kinds: Vec<InputEventKind> = got.iter().map(|(_, e)| e.kind).collect();
        let accepted: Vec<InputEventKind> = pushed
            .iter()
            .take(kinds.len())
            .map(|p| p.1)
            .collect();
        prop_assert_eq!(kinds, accepted);
        prop_assert_eq!(got.len() + fl.queued_inputs(), pushed.len() - fl.inputs_refused() as usize);
    }

    /// D44, R11-style robustness: arbitrary `f64` into `ms_to_ns`,
    /// `validate_tick_count`, `FrameLoop::new`, `push_input`, `frame`,
    /// `set_visible` and `run_ticks` never panics, never wraps, and agrees
    /// with the independent model.
    #[test]
    fn d44_arbitrary_f64_never_panics_or_wraps(
        start in any::<f64>(),
        vals in proptest::collection::vec((any::<f64>(), 0u8..6), 1..40),
    ) {
        prop_assert_eq!(ms_to_ns(start).ok(), ns_oracle(start));
        prop_assert_eq!(validate_tick_count(start), tick_count_oracle(start));
        let fl = FrameLoop::new(start);
        let Some(mut m) = Model::new(start) else {
            prop_assert!(matches!(fl, Err(FrameError::BadTimestamp)));
            return Ok(());
        };
        let mut fl = fl.unwrap();
        let mut sim = Rec::default();
        let mut want = Vec::new();
        for (v, op) in vals {
            prop_assert_eq!(ms_to_ns(v).ok(), ns_oracle(v));
            prop_assert_eq!(validate_tick_count(v), tick_count_oracle(v));
            match op {
                0 => {
                    let k = kind_of(2, 0);
                    prop_assert_eq!(fl.push_input(v, k), m.push(v, k));
                }
                1 | 2 => {
                    let got = fl.frame(&mut sim, v, &mut || 0.0);
                    let exp = m.frame(v, 0.0, &mut want).map(|r| r.0);
                    match (&got, &exp) {
                        (Ok(g), Ok(e)) if e.paused => prop_assert!(g.paused),
                        _ => prop_assert_eq!(&got, &exp),
                    }
                }
                3 => {
                    fl.set_visible(false, v);
                    m.set_visible(false, v);
                }
                4 => {
                    fl.set_visible(true, v);
                    m.set_visible(true, v);
                }
                _ => {
                    if m.visible && v.abs() < 200.0 {
                        prop_assert_eq!(fl.run_ticks(&mut sim, v), m.run_ticks(v, &mut want));
                    }
                }
            }
            check_accessors(&fl, &m)?;
        }
        prop_assert_eq!(sim.delivered(), want);
    }
}

/// D44: timestamps near the top of the `u64` nanosecond range (a huge
/// drop to the end of time, then `run_ticks` and pushes beyond it) never
/// panic or wrap and agree with the independent model.
#[test]
fn d44_saturating_near_end_of_time() {
    for raf in [1.8e13, 1.9e13, 1e300, f64::MAX] {
        let mut fl = FrameLoop::new(0.0).unwrap();
        let mut m = Model::new(0.0).unwrap();
        let mut sim = Rec::default();
        let mut want = Vec::new();
        let k = kind_of(2, 7);
        fl.push_input(5.5, k).unwrap();
        m.push(5.5, k).unwrap();
        let got = fl.frame(&mut sim, raf, &mut || 0.0).unwrap();
        assert_eq!(got, m.frame(raf, 0.0, &mut want).unwrap().0, "raf {raf}");
        for v in [raf, f64::MAX, 1e19] {
            assert_eq!(fl.push_input(v, k), m.push(v, k));
        }
        assert_eq!(
            fl.run_ticks(&mut sim, 10_000.0),
            m.run_ticks(10_000.0, &mut want)
        );
        assert_eq!(
            fl.frame(&mut sim, raf, &mut || 0.0),
            m.frame(raf, 0.0, &mut want).map(|r| r.0)
        );
        fl.set_visible(false, raf);
        m.set_visible(false, raf);
        fl.set_visible(true, raf);
        m.set_visible(true, raf);
        assert_eq!(fl.run_ticks(&mut sim, 3.0), m.run_ticks(3.0, &mut want));
        check_accessors(&fl, &m).unwrap();
        assert_eq!(sim.delivered(), want);
    }
}

// ------------------------------------------------------------ allocation

/// D44, R4, SPEC §2.2: after `FrameLoop::new`, `push_input`, `frame` (cap
/// drops, guard, pause/resume included) and `run_ticks` with an
/// allocation-free stub step make zero heap allocations.
#[test]
fn d44_r4_frame_loop_allocation_free_after_new() {
    assert!(is_installed(), "the counting allocator is installed");
    let mut fl = FrameLoop::new(1234.5).unwrap();
    let mut sim = Count::default();
    let ((), n) = count_allocs(|| {
        let k = InputEventKind::Button {
            input: CabinetInput::LeftFlipper,
            pressed: true,
        };
        for i in 0..INPUT_QUEUE_CAPACITY {
            let _ = fl.push_input(1234.5 + (i % 300) as f64 * 0.25, k);
        }
        let _ = fl.push_input(1300.0, k);
        let mut raf = 1234.5;
        for gap in [16.0, 16.5, 200.0, 0.0, 33.25, 10_000.0] {
            raf += gap;
            let _ = fl.frame(&mut sim, raf, &mut || 0.0);
        }
        let mut t = 0.0;
        let mut guard_clock = || {
            t += 5.0;
            t
        };
        raf += 40.0;
        let _ = fl.frame(&mut sim, raf, &mut guard_clock);
        fl.set_visible(false, raf);
        let _ = fl.frame(&mut sim, raf + 500.0, &mut || 0.0);
        fl.set_visible(true, raf + 1000.0);
        let _ = fl.frame(&mut sim, raf + 1010.0, &mut || 0.0);
        let _ = fl.run_ticks(&mut sim, 10_000.0);
        let _ = fl.run_ticks(&mut sim, -1.0);
    });
    assert_eq!(n, 0, "heap allocations after FrameLoop::new");
    assert!(sim.ticks > 10_000);
    assert_eq!(sim.last, fl.tick());
    assert_eq!(sim.events, INPUT_QUEUE_CAPACITY as u64);
    // Self-check: the guard counts.
    let ((), n) = count_allocs(|| drop(std::hint::black_box(vec![1u8; 16])));
    assert_eq!(n, 1);
}
