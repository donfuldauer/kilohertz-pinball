//! #179 KP-085 implementer tests of the web loop's input placement and
//! allocation behaviour (D44; REQ-WEB-017, REQ-WEB-019, REQ-LAT-004 on the
//! browser clock; R4).
//!
//! The placement tests drive `pin_input`'s `InputIngest` and
//! `FlipperStagingRouter` (all three staging modes) from a stub step that
//! receives exactly the events `FrameLoop` delivers: a button or axis event
//! with `event.timeStamp = t` ms on a loop started at `s` ms actuates its
//! flipper in tick `max(1, ceil(t − s))`, not a tick early or late, also
//! after dropped ticks (the epoch absorbs the drop).

use arrayvec::ArrayVec;
use pin_core::flipper::FlipperStagingMode;
use pin_core::ids::FlipperId;
use pin_core::input::{CabinetAxis, CabinetInput, InputEvent, InputEventKind};
use pin_core::sim::{SimStep, TICK_NS};
use pin_core::snapshot::FrameStateSnapshot;
use pin_input::{
    DEFAULT_LOWER_THRESHOLD, DEFAULT_UPPER_THRESHOLD, FlipperStage, FlipperStagingRouter,
    IngestConfig, InputIngest, StagingEntry,
};
use pin_web::frame::{FrameLoop, MAX_TICKS_PER_FRAME};

#[global_allocator]
static GLOBAL: pin_sim::alloc_guard::CountingAlloc = pin_sim::alloc_guard::CountingAlloc;

/// Flipper 0: dedicated button; 1: parallel-linked (same button, upper
/// stage); 2 and 3: dual-stage on the right flipper axis.
fn entries() -> [StagingEntry; 4] {
    let dual = FlipperStagingMode::DualStageThreshold {
        axis: CabinetAxis::RightFlipper,
        lower_threshold: DEFAULT_LOWER_THRESHOLD,
        upper_threshold: DEFAULT_UPPER_THRESHOLD,
    };
    [
        StagingEntry {
            flipper: FlipperId(0),
            mode: FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
            stage: FlipperStage::Lower,
        },
        StagingEntry {
            flipper: FlipperId(1),
            mode: FlipperStagingMode::ParallelLinked(CabinetInput::LeftFlipper),
            stage: FlipperStage::Upper,
        },
        StagingEntry {
            flipper: FlipperId(2),
            mode: dual,
            stage: FlipperStage::Lower,
        },
        StagingEntry {
            flipper: FlipperId(3),
            mode: dual,
            stage: FlipperStage::Upper,
        },
    ]
}

/// A stub simulation: the delivered events go through the ingest (tick
/// clock, epoch 0, no debounce) and the staging router; every router
/// change is logged with its tick.
struct Staged {
    ingest: InputIngest,
    router: FlipperStagingRouter,
    log: Vec<(u64, FlipperId, bool)>,
}

impl Staged {
    fn new() -> Staged {
        Staged {
            ingest: InputIngest::new(IngestConfig {
                epoch_ns: 0,
                debounce_ms: 0,
            }),
            router: FlipperStagingRouter::new(&entries()).expect("router"),
            log: Vec::new(),
        }
    }
}

impl SimStep for Staged {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        for e in inputs {
            assert!(e.timestamp_ns <= tick * TICK_NS, "never after its tick");
            self.ingest.push(*e).expect("ingest");
        }
        let f = self.ingest.advance(tick);
        let mut changes = ArrayVec::new();
        self.router.update(&f, &mut changes);
        self.log
            .extend(changes.iter().map(|&(id, on)| (tick, id, on)));
        out.tick = tick;
    }
}

fn button(pressed: bool) -> InputEventKind {
    InputEventKind::Button {
        input: CabinetInput::LeftFlipper,
        pressed,
    }
}

fn axis(value: f32) -> InputEventKind {
    InputEventKind::Axis {
        axis: CabinetAxis::RightFlipper,
        value,
    }
}

/// `max(1, ceil(t − origin))` in whole ms (the inputs are exact in f64).
fn want_tick(t: f64, origin: f64) -> u64 {
    ((t - origin).ceil() as u64).max(1)
}

/// Runs frames every 16 ms from `from` until `until`, with a still clock.
fn frames(l: &mut FrameLoop, s: &mut Staged, from: f64, until: f64) {
    let mut t = from;
    while t <= until {
        l.frame(s, t, &mut || 0.0).expect("frame");
        t += 16.0;
    }
}

fn check_placement(start: f64, stamps: &[f64]) {
    let mut l = FrameLoop::new(start).unwrap();
    let mut s = Staged::new();
    for &t in stamps {
        // Press, then release 3.5 ms later; full travel, then rest.
        l.push_input(t, button(true)).unwrap();
        l.push_input(t, axis(1.0)).unwrap();
        l.push_input(t + 3.5, button(false)).unwrap();
        l.push_input(t + 3.5, axis(0.0)).unwrap();
        frames(&mut l, &mut s, start + 16.0, t + 40.0);
        let on = want_tick(t, start);
        let off = want_tick(t + 3.5, start);
        let got: Vec<_> = s.log.drain(..).collect();
        assert_eq!(
            got,
            vec![
                (on, FlipperId(0), true),
                (on, FlipperId(1), true),
                (on, FlipperId(2), true),
                (on, FlipperId(3), true),
                (off, FlipperId(0), false),
                (off, FlipperId(1), false),
                (off, FlipperId(2), false),
                (off, FlipperId(3), false),
            ],
            "start {start} stamp {t}"
        );
    }
}

/// REQ-WEB-019, REQ-LAT-004: start 0, all three staging modes.
#[test]
fn placement_exact_start_zero_req_web_019() {
    check_placement(0.0, &[0.0, 50.25, 100.0, 150.5, 200.75, 1000.0]);
}

/// REQ-WEB-019, REQ-LAT-004: a nonzero start (1234.5 ms).
#[test]
fn placement_exact_nonzero_start_req_web_019() {
    check_placement(1234.5, &[1234.0, 1300.5, 1400.0, 1500.25, 1612.0]);
}

/// REQ-WEB-019, REQ-LAT-004, REQ-WEB-017: after ticks were dropped the
/// epoch absorbs the drop; an event stamped after it is placed on the new
/// epoch, and one stamped inside the dropped time is applied by the next
/// executed tick.
#[test]
fn placement_exact_after_drop_req_web_019() {
    let origin = 500.0 + 250.0;
    for t in [803.5, 840.0, 861.25, 900.0] {
        let mut l = FrameLoop::new(500.0).unwrap();
        let mut s = Staged::new();
        // 300 ms in one frame: 250 dropped, 50 run (ticks end at 751..800 ms).
        let r = l.frame(&mut s, 800.0, &mut || 0.0).unwrap();
        assert_eq!((r.ticks_run, r.dropped), (MAX_TICKS_PER_FRAME, 250));
        assert_eq!(l.epoch_ns(), 750 * TICK_NS);
        l.push_input(t, button(true)).unwrap();
        l.push_input(t, axis(0.9)).unwrap();
        l.push_input(t + 2.0, button(false)).unwrap();
        l.push_input(t + 2.0, axis(0.0)).unwrap();
        frames(&mut l, &mut s, 816.0, t + 20.0);
        let on = want_tick(t, origin);
        let off = want_tick(t + 2.0, origin);
        let mut got = s.log.clone();
        got.sort_by_key(|&(tick, id, on)| (tick, !on, id.0));
        assert_eq!(
            got,
            vec![
                (on, FlipperId(0), true),
                (on, FlipperId(1), true),
                (on, FlipperId(2), true),
                (on, FlipperId(3), true),
                (off, FlipperId(0), false),
                (off, FlipperId(1), false),
                (off, FlipperId(2), false),
                (off, FlipperId(3), false),
            ],
            "stamp {t}"
        );
    }
    // Stamped in dropped time (before the epoch's new origin): the next
    // executed tick applies it.
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Staged::new();
    l.frame(&mut s, 10.0, &mut || 0.0).unwrap();
    l.push_input(100.0, button(true)).unwrap();
    let r = l.frame(&mut s, 200.0, &mut || 0.0).unwrap();
    assert_eq!(r.dropped, 140);
    assert_eq!(s.log[0], (11, FlipperId(0), true));
}

/// R4: after `new`, `frame` (with drops, guard stops and inputs),
/// `run_ticks`, `push_input` and `set_visible` allocate nothing.
#[test]
fn frame_loop_allocates_nothing_r4() {
    struct Quiet(u64);
    impl SimStep for Quiet {
        fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
            self.0 = self.0.wrapping_add(tick + inputs.len() as u64);
            out.tick = tick;
        }
    }
    assert!(pin_sim::alloc_guard::is_installed());
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Quiet(0);
    let mut t = 0.0f64;
    let mut clock = move || {
        t += 1.5;
        t
    };
    let ((), n) = pin_sim::alloc_guard::count_allocs(|| {
        for k in 0..2_000u32 {
            let now = f64::from(k) * 16.5;
            for j in 0..3 {
                let _ = l.push_input(now - f64::from(j), button(j % 2 == 0));
            }
            let _ = l.frame(&mut s, now, &mut clock);
            if k % 400 == 0 {
                let _ = l.frame(&mut s, now + 500.0, &mut clock);
            }
            if k % 300 == 7 {
                l.set_visible(false, now);
                let _ = l.frame(&mut s, now + 5.0, &mut clock);
                l.set_visible(true, now + 1000.0);
            }
            let _ = l.run_ticks(&mut s, 3.0);
            let _ = l.run_ticks(&mut s, -1.0);
        }
        for _ in 0..2_000 {
            let _ = l.push_input(1.0, button(true));
        }
    });
    assert_eq!(n, 0, "allocations after FrameLoop::new");
    assert!(l.inputs_delivered() > 0);
    assert!(l.dropped_total() > 0);
    assert!(l.owed_total() > 0);
    assert!(l.inputs_refused() > 0);
}
