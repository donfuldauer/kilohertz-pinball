//! KP-159 (#374), REQ-LAT-004 / REQ-LAT-003 (SPEC section 7.5): the trace's
//! `first_eligible_tick` is computed from the post-push publish stamp t1 when
//! one is installed, so a press whose receipt stamp t0 precedes a tick's drain
//! but whose event only became visible after that drain is not reported as
//! eligible in that tick, while a genuine engine skip still is.
//!
//! Black-box tests on the public API; simulated time only (no sleeping).

use pin_app::orchestrator::trace::FlipperBindings;
use pin_app::orchestrator::trace::{TraceCollector, latency_trace};
use pin_app::orchestrator::{INPUT_BUFFER_CAPACITY, SimLoop};
use pin_app::platform::EventForwarder;
use pin_core::spsc::{SpscProducer, channel};
use pin_core::{CabinetAxis, CabinetInput, FrameStateSnapshot, InputEvent, SimStep, TripleBuffer};
use proptest::prelude::*;
use std::cell::Cell;

const T0: u64 = 10_000_000_000;
const MS: u64 = 1_000_000;
const US: u64 = 1_000;

thread_local! {
    static NOW: Cell<u64> = const { Cell::new(0) };
    static COUNTER: Cell<u64> = const { Cell::new(0) };
}

fn now() -> u64 {
    NOW.with(Cell::get)
}

fn set_now(t: u64) {
    NOW.with(|c| c.set(t));
}

/// A clock that advances by 1 ns on every read.
fn counter_clock() -> u64 {
    COUNTER.with(|c| {
        c.set(c.get() + 1);
        c.get()
    })
}

/// A sim step that does nothing (the trace rows do not depend on it).
struct Idle;

impl SimStep for Idle {
    fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        *out = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
    }
}

fn bindings() -> FlipperBindings {
    let mut b = FlipperBindings::new();
    b.bind(CabinetInput::LeftFlipper, 0);
    b.bind(CabinetInput::RightFlipper, 1);
    b
}

/// A traced loop with receipt stamps and, when `publish`, publish stamps.
struct Rig {
    l: SimLoop<Idle>,
    tx: SpscProducer<InputEvent>,
    t0s: SpscProducer<u64>,
    t1s: SpscProducer<u64>,
    c: TraceCollector,
}

fn rig(publish: bool) -> Rig {
    let (tx, rx) = channel::<InputEvent>(1024);
    let (t0s, t0r) = channel::<u64>(1028);
    let (t1s, t1r) = channel::<u64>(1028);
    let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut l = SimLoop::new(Idle, rx, w);
    let (c, mut sim, _fw) = latency_trace(bindings(), now);
    sim.set_receipt_stamps(t0r);
    if publish {
        sim.set_publish_stamps(t1r);
    }
    l.set_latency_trace(sim);
    l.set_epoch_ns(T0);
    Rig { l, tx, t0s, t1s, c }
}

impl Rig {
    /// Runs executed tick `k` (ends T0 + k ms) with its drain 50 us later.
    fn tick(&mut self, k: u64) {
        set_now(T0 + k * MS + 50 * US);
        self.l.run_ticks(1);
    }

    fn button(&mut self, ts: u64) {
        self.tx
            .push(InputEvent::button(ts, CabinetInput::LeftFlipper, true))
            .unwrap();
    }

    /// (apply_tick, first_eligible_tick, buffer_deferred, received_sdl_ns).
    fn rows(self) -> Vec<(u64, u64, bool, u64)> {
        self.c
            .collect(T0 + 100 * MS)
            .rows
            .iter()
            .map(|r| {
                let i = &r.input;
                (
                    i.apply_tick,
                    i.first_eligible_tick,
                    i.buffer_deferred,
                    i.received_sdl_ns,
                )
            })
            .collect()
    }
}

/// The CI failure shape: the receipt stamp precedes tick 2's drain, the event
/// became visible (and its publish stamp t1 was taken) after it.
fn late_visibility(publish: bool) -> Vec<(u64, u64, bool, u64)> {
    let mut r = rig(publish);
    r.tick(1);
    r.t0s.push(T0 + 1_200 * US).unwrap();
    r.tick(2);
    r.button(T0 + 1_150 * US);
    if publish {
        r.t1s.push(T0 + 2_300 * US).unwrap();
    }
    r.tick(3);
    r.rows()
}

/// REQ-LAT-004: a press published after tick 2's drain is not first eligible
/// in tick 2; without a publish ring the old rule (from t0) applies.
#[test]
fn kp159_publish_stamp_after_the_drain_defers_first_eligible() {
    let rows = late_visibility(true);
    assert_eq!(rows, vec![(3, 3, false, T0 + 1_200 * US)]);
    let control = late_visibility(false);
    assert_eq!(control, vec![(3, 2, false, T0 + 1_200 * US)]);
}

/// REQ-LAT-004: an event popped before its publish stamp arrived is eligible
/// in its applying tick, and the late stamp is discarded rather than used
/// for the next event.
#[test]
fn kp159_event_popped_before_its_publish_stamp_is_owed() {
    let mut r = rig(true);
    r.t0s.push(T0 + 900 * US).unwrap();
    r.button(T0 + 500 * US);
    r.tick(1);
    r.t1s.push(T0 + 990 * US).unwrap();
    r.t0s.push(T0 + 1_300 * US).unwrap();
    r.button(T0 + 600 * US);
    r.t1s.push(T0 + 1_500 * US).unwrap();
    r.tick(2);
    let rows = r.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].0, rows[0].1), (1, 1), "A: first eligible = apply");
    assert_eq!(
        (rows[1].0, rows[1].1, rows[1].2),
        (2, 2, false),
        "B uses its own t1, not the stale 0.99 ms stamp"
    );
}

/// REQ-LAT-004: t0 and t1 before the drain; the overflow beyond the input
/// buffer is the only reason a press waits (a genuine skip stays visible as
/// first_eligible < apply with buffer_deferred set).
#[test]
fn kp159_publish_stamp_before_the_drain_keeps_a_real_skip_visible() {
    let mut r = rig(true);
    for i in 0..300u64 {
        r.t0s.push(T0 + 900 * US).unwrap();
        r.tx.push(InputEvent::button(
            T0 + 500 * US + i,
            if i % 2 == 0 {
                CabinetInput::LeftFlipper
            } else {
                CabinetInput::RightFlipper
            },
            i % 4 < 2,
        ))
        .unwrap();
        r.t1s.push(T0 + 950 * US).unwrap();
    }
    r.tick(1);
    r.tick(2);
    let rows = r.rows();
    assert_eq!(rows.len(), 300);
    for (n, &(apply, fe, deferred, rcv)) in rows.iter().enumerate() {
        let want = if n < INPUT_BUFFER_CAPACITY {
            (1, 1, false)
        } else {
            (2, 1, true)
        };
        assert_eq!((apply, fe, deferred), want, "row {n}");
        assert_eq!(rcv, T0 + 900 * US);
        // No unexplained skip: a wait past the first eligible tick is always
        // the input buffer's.
        assert!(fe == apply || deferred, "row {n} skipped without a reason");
    }
}

/// REQ-LAT-004: an ordinary press has first eligible == apply, whether its
/// stamps fall before tick 1's drain or between tick 1's and tick 2's.
#[test]
fn kp159_normal_press_first_eligible_equals_apply() {
    let mut r = rig(true);
    r.t0s.push(T0 + 800 * US).unwrap();
    r.button(T0 + 700 * US);
    r.t1s.push(T0 + 850 * US).unwrap();
    r.tick(1);
    r.t0s.push(T0 + 1_300 * US).unwrap();
    r.button(T0 + 1_200 * US);
    r.t1s.push(T0 + 1_350 * US).unwrap();
    r.tick(2);
    let rows = r.rows();
    assert_eq!(
        rows.iter().map(|x| (x.0, x.1, x.2)).collect::<Vec<_>>(),
        vec![(1, 1, false), (2, 2, false)]
    );
}

/// REQ-LAT-004: every delivered event, axis or button, consumes one publish
/// stamp, so a button after an axis event pairs with its own t1.
#[test]
fn kp159_axis_events_consume_their_publish_stamps() {
    let mut r = rig(true);
    r.tick(1);
    // Axis: stamps before tick 1's drain (a wrong pairing would give 1).
    r.t0s.push(T0 + 900 * US).unwrap();
    r.tx.push(InputEvent::axis(T0 + 500 * US, CabinetAxis::Plunger, 0.5))
        .unwrap();
    r.t1s.push(T0 + 950 * US).unwrap();
    // Button: stamps after tick 1's drain.
    r.t0s.push(T0 + 1_300 * US).unwrap();
    r.button(T0 + 600 * US);
    r.t1s.push(T0 + 1_350 * US).unwrap();
    r.tick(2);
    let rows = r.rows();
    assert_eq!(rows.len(), 1, "only the button has a trace row");
    assert_eq!((rows[0].0, rows[0].1, rows[0].2), (2, 2, false));
    assert_eq!(rows[0].3, T0 + 1_300 * US);
}

fn key(down: bool, ts: u64) -> sdl3::event::Event {
    use sdl3::event::Event;
    use sdl3::keyboard::{Mod, Scancode};
    let (timestamp, window_id, keycode, scancode, keymod, repeat, which, raw) =
        (ts, 1, None, Some(Scancode::LShift), Mod::NOMOD, false, 0, 0);
    if down {
        Event::KeyDown {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        }
    } else {
        Event::KeyUp {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        }
    }
}

/// REQ-LAT-003: the forwarder hands out its receipt and publish rings once
/// each, only after stamping is enabled, and stamps t0 <= t1 around the push.
#[test]
fn kp159_forwarder_publish_ring_handout() {
    let (itx, mut irx) = channel::<InputEvent>(64);
    let (wtx, _wrx) = channel(4);
    let mut f = EventForwarder::new(itx, wtx);
    assert!(f.take_publish_stamps().is_none(), "before enabling");
    f.enable_receipt_stamps(counter_clock);
    let mut t0s = f.take_receipt_stamps().expect("receipt ring once");
    assert!(f.take_receipt_stamps().is_none());
    let mut t1s = f.take_publish_stamps().expect("publish ring once");
    assert!(f.take_publish_stamps().is_none());

    f.forward(&key(true, 500));
    assert!(irx.pop().is_some(), "one event in the input ring");
    assert!(irx.pop().is_none());
    let t0 = t0s.pop().expect("one receipt stamp");
    let t1 = t1s.pop().expect("one publish stamp");
    assert!(t0s.pop().is_none() && t1s.pop().is_none());
    assert!(t1 >= t0, "t0 {t0} t1 {t1}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// REQ-LAT-004: with a publish stamp for every event, first eligible is
    /// never after the applying tick and matches the first tick whose drain
    /// is at or after t1 (events may become visible some ticks late).
    #[test]
    fn kp159_first_eligible_follows_the_publish_stamp(
        evs in prop::collection::vec((1u64..=6, 0u64..800, 0u64..100, 0u64..3), 1..=40),
    ) {
        // (tick of the stamps, t0 offset us, t1 - t0 us, ticks of lateness)
        let mut evs = evs;
        evs.sort_by_key(|&(q, o, _, _)| (q, o));
        let mut r = rig(true);
        let mut plan = Vec::new(); // (push tick, t1)
        let mut prev_p = 1;
        for &(q, o, d, lag) in &evs {
            let p = prev_p.max(q + lag);
            prev_p = p;
            let t0 = T0 + (q - 1) * MS + 100 * US + o * US;
            plan.push((p, t0, t0 + d * US));
        }
        let mut next = 0;
        for k in 1..=9u64 {
            while next < plan.len() && plan[next].0 == k {
                let (_, t0, t1) = plan[next];
                r.t0s.push(t0).unwrap();
                r.button(t0);
                r.t1s.push(t1).unwrap();
                next += 1;
            }
            r.tick(k);
        }
        let rows = r.rows();
        prop_assert_eq!(rows.len(), plan.len());
        for (row, &(p, t0, t1)) in rows.iter().zip(&plan) {
            prop_assert_eq!(row.0, p);
            prop_assert!(row.1 <= row.0);
            let first_drain = (1..=9u64)
                .find(|e| T0 + e * MS + 50 * US >= t1 && T0 + e * MS >= t0)
                .unwrap();
            prop_assert!(row.1 >= first_drain.min(row.0));
            prop_assert_eq!(row.1, first_drain.min(row.0));
        }
    }
}
