//! #520 KP-223 (Pause): Independent Tester spec tests for the sim side of
//! pause, written from the brief's API contract alone.
//!
//! * `SimClock::rebase`: no catch-up burst on resume, no drop accounting
//!   (brief items 1 and 4).
//! * `SimLoop::rebase_epoch_to`: replay continuity (item 2), input across a
//!   pause and the input-latency rule (item 3), no drops (item 4).
//! * Timers that count executed ticks exclude paused time (item 9).
//!
//! Headless, simulated time only: every instant is an explicit nanosecond
//! value; nothing sleeps and nothing reads a wall clock (R6).

use pin_app::orchestrator::{SimClock, SimLoop};
use pin_core::spsc::{SpscProducer, channel};
use pin_core::{
    CabinetInput, FrameStateSnapshot, InputEvent, InputEventKind, MAX_CATCH_UP_TICKS, SimStep,
    TICK_NS, TripleBuffer,
};
use proptest::prelude::*;

/// Ten minutes, ns.
const TEN_MIN_NS: u64 = 600_000_000_000;
/// One hour, ns.
const HOUR_NS: u64 = 3_600_000_000_000;

// ---------------------------------------------------------------- helpers

/// A step that records `(tick, inputs by value)` per call.
#[derive(Default)]
struct Rec {
    log: Vec<(u64, Vec<InputEvent>)>,
}

impl SimStep for Rec {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], _out: &mut FrameStateSnapshot) {
        self.log.push((tick, inputs.to_vec()));
    }
}

/// A timer stub as a challenge or practice timer would be: one millisecond per
/// executed tick, nothing else.
#[derive(Default)]
struct TickTimer {
    elapsed_ms: u64,
}

impl SimStep for TickTimer {
    fn step_1ms(&mut self, _tick: u64, _inputs: &[InputEvent], _out: &mut FrameStateSnapshot) {
        self.elapsed_ms += 1;
    }
}

fn looped<S: SimStep>(sim: S) -> (SimLoop<S>, SpscProducer<InputEvent>) {
    let (tx, rx) = channel(1 << 12);
    let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
    (SimLoop::new(sim, rx, w), tx)
}

fn push(tx: &mut SpscProducer<InputEvent>, e: InputEvent) {
    assert!(tx.push(e).is_ok(), "test ring is large enough");
}

/// One scripted button event: lands in tick `tick` (1-based) of an unpaused run,
/// `off` ns (1..=TICK_NS) after the start of that tick.
#[derive(Clone, Copy, Debug)]
struct Ev {
    tick: u64,
    off: u64,
    input: usize,
    pressed: bool,
}

impl Ev {
    /// Timestamp in the unpaused run (epoch 0).
    fn ts(self) -> u64 {
        (self.tick - 1) * TICK_NS + self.off
    }
    fn event(self, shift: u64) -> InputEvent {
        InputEvent::button(
            self.ts() + shift,
            CabinetInput::ALL[self.input],
            self.pressed,
        )
    }
}

fn sorted(mut evs: Vec<Ev>) -> Vec<Ev> {
    // Stable: equal timestamps keep generation order.
    evs.sort_by_key(|e| e.ts());
    evs
}

/// One drive step of the sim thread's loop: advance the clock to `now`,
/// absorb newly dropped ticks, run the due ticks. Returns the due count.
fn drive<S: SimStep>(clock: &mut SimClock, lp: &mut SimLoop<S>, now: u64) -> u32 {
    let before = clock.dropped_ticks();
    let due = clock.advance(now);
    let dropped = clock.dropped_ticks() - before;
    if dropped > 0 {
        lp.skip_ticks(dropped);
    }
    lp.run_ticks(due);
    due
}

// ------------------------------------------------- item 1: SimClock::rebase

/// Item 1: after a rebase the clock owes nothing, loses nothing, and the next
/// tick is one tick after the rebase time.
fn check_rebase(start: u64, steps: &[u64], gap: u64) {
    let mut c = SimClock::new(start);
    let mut now = start;
    for &d in steps {
        now += d;
        c.advance(now);
    }
    let (dropped, total) = (c.dropped_ticks(), c.ticks_due_total());
    let resume = now + gap;
    c.rebase(resume);
    assert_eq!(c.advance(resume), 0, "no catch-up burst on resume");
    assert_eq!(c.dropped_ticks(), dropped, "a rebase drops nothing");
    assert_eq!(c.ticks_due_total(), total, "a rebase owes nothing");
    assert_eq!(c.next_due_ns(), resume + TICK_NS);
    for k in 1..=u64::from(MAX_CATCH_UP_TICKS) {
        let mut c2 = SimClock::new(start);
        let mut n2 = start;
        for &d in steps {
            n2 += d;
            c2.advance(n2);
        }
        c2.rebase(resume);
        assert_eq!(u64::from(c2.advance(resume + k * TICK_NS)), k, "k = {k}");
        assert_eq!(c2.dropped_ticks(), dropped);
    }
}

/// Item 1 (requirement: "rebase excludes the paused interval"): a worked example.
#[test]
fn clock_rebase_leaves_nothing_due_and_next_tick_one_ms_later() {
    check_rebase(
        5_000_000,
        &[1_000_000, 1_000_000, 400_000, 2_500_000],
        TEN_MIN_NS,
    );
    check_rebase(0, &[], 1);
    check_rebase(123, &[TICK_NS - 1], 0);
}

/// Item 1 (contrast): a 10-minute pause without a rebase is a burst of drops;
/// with the rebase it is none.
#[test]
fn clock_without_rebase_drops_and_with_rebase_does_not() {
    let start = 1_000_000_000;
    let mut without = SimClock::new(start);
    let mut with = SimClock::new(start);
    for i in 1..=50u64 {
        let t = start + i * TICK_NS;
        assert_eq!(without.advance(t), 1);
        assert_eq!(with.advance(t), 1);
    }
    let resume = start + 50 * TICK_NS + TEN_MIN_NS;
    assert_eq!(without.advance(resume), MAX_CATCH_UP_TICKS);
    assert!(
        without.dropped_ticks() > 500_000,
        "10 minutes is dropped time"
    );
    with.rebase(resume);
    assert_eq!(with.advance(resume), 0);
    assert_eq!(with.dropped_ticks(), 0);
    assert_eq!(with.advance(resume + TICK_NS), 1);
    assert_eq!(with.dropped_ticks(), 0);
}

/// Item 1: time never goes backwards: a rebase earlier than the last advance
/// is clamped to that advance.
#[test]
fn clock_rebase_earlier_than_last_advance_is_clamped() {
    let mut c = SimClock::new(0);
    for i in 1..=5u64 {
        assert_eq!(c.advance(i * TICK_NS), 1);
    }
    let last = 5 * TICK_NS;
    c.rebase(last - 3 * TICK_NS);
    assert_eq!(
        c.next_due_ns(),
        last + TICK_NS,
        "clamped to the last advance"
    );
    assert_eq!(c.advance(last), 0);
    assert_eq!(c.advance(last + TICK_NS), 1, "time did not move back");
    assert_eq!(c.dropped_ticks(), 0);
    // After a rebase to T, a later rebase to an earlier time clamps to T.
    c.rebase(last + 10 * TICK_NS);
    c.rebase(last + 2 * TICK_NS);
    assert_eq!(c.next_due_ns(), last + 11 * TICK_NS);
    assert_eq!(c.advance(last + 10 * TICK_NS), 0);
}

/// Item 1: the sub-tick remainder is zero after a rebase.
#[test]
fn clock_rebase_discards_the_sub_tick_remainder() {
    let mut c = SimClock::new(0);
    assert_eq!(c.advance(TICK_NS + 900_000), 1); // 0.9 ms into the next tick
    c.rebase(TICK_NS + 900_000);
    assert_eq!(c.next_due_ns(), 2 * TICK_NS + 900_000);
    assert_eq!(
        c.advance(2 * TICK_NS + 899_999),
        0,
        "the 0.9 ms is not carried"
    );
    assert_eq!(c.advance(2 * TICK_NS + 900_000), 1);
}

proptest! {
    /// Item 1 (property): any history, any idle gap up to one hour.
    #[test]
    fn clock_rebase_property(
        start in 0u64..10_000_000_000,
        steps in proptest::collection::vec(0u64..20_000_000, 0..40),
        gap in 0u64..HOUR_NS,
    ) {
        check_rebase(start, &steps, gap);
    }

    /// Item 1 (property): a rebase to an earlier instant never moves time back.
    #[test]
    fn clock_rebase_never_goes_backwards(
        steps in proptest::collection::vec(1u64..5_000_000, 1..30),
        back in 0u64..50_000_000,
    ) {
        let mut c = SimClock::new(0);
        let mut now = 0;
        for d in steps { now += d; c.advance(now); }
        let dropped = c.dropped_ticks();
        c.rebase(now.saturating_sub(back));
        prop_assert_eq!(c.next_due_ns(), now + TICK_NS);
        prop_assert_eq!(c.advance(now), 0);
        prop_assert_eq!(c.dropped_ticks(), dropped);
    }
}

// --------------------------------------- item 2: replay continuity (SimLoop)

/// Runs scenario A (no pause) and scenario B (pause after `n1` ticks lasting
/// `gap` ns, resumed at `now = n1 * TICK_NS + gap`) over the same scripted
/// events, and checks the tick record is the same.
fn check_replay(n: u64, n1: u64, gap: u64, events: Vec<Ev>) {
    let events = sorted(events);
    // A: epoch 0, no pause.
    let (mut a, mut atx) = looped(Rec::default());
    a.set_epoch_ns(0);
    for e in &events {
        push(&mut atx, e.event(0));
    }
    a.run_ticks(n as u32);
    assert_eq!(a.tick(), n);

    // B: the same events; those after the pause are stamped later by exactly
    // the paused duration (the epoch the rebase installs).
    let now = n1 * TICK_NS + gap;
    let (mut b, mut btx) = looped(Rec::default());
    b.set_epoch_ns(0);
    for e in events.iter().filter(|e| e.tick <= n1) {
        push(&mut btx, e.event(0));
    }
    b.run_ticks(n1 as u32);
    assert_eq!(b.tick(), n1);
    // Paused: nothing runs.
    b.rebase_epoch_to(now);
    assert_eq!(b.tick(), n1, "the rebase itself runs no tick");
    assert_eq!(b.epoch_ns(), now - b.tick() * TICK_NS);
    assert_eq!(b.epoch_ns(), gap);
    for e in events.iter().filter(|e| e.tick > n1) {
        push(&mut btx, e.event(gap));
    }
    b.run_ticks((n - n1) as u32);
    assert_eq!(b.tick(), n);

    let (la, lb) = (&a.sim().log, &b.sim().log);
    let want: Vec<u64> = (1..=n).collect();
    assert_eq!(la.iter().map(|x| x.0).collect::<Vec<_>>(), want);
    assert_eq!(
        lb.iter().map(|x| x.0).collect::<Vec<_>>(),
        want,
        "contiguous 1..=N"
    );
    for ((ta, ia), (tb, ib)) in la.iter().zip(lb) {
        assert_eq!(ta, tb);
        let ka: Vec<_> = ia.iter().map(|e| e.kind).collect();
        let kb: Vec<_> = ib.iter().map(|e| e.kind).collect();
        assert_eq!(ka, kb, "tick {ta}: same inputs");
        // The loop hands the step sim-clock timestamps (stamp minus the
        // epoch), so a replay of the shifted session is identical in full.
        assert_eq!(
            ia, ib,
            "tick {ta}: identical events with sim-clock timestamps"
        );
    }
    assert_eq!(
        la.iter().map(|x| x.1.len()).sum::<usize>(),
        events.len(),
        "every event applied once"
    );
}

/// Item 2 (acceptance 2): a worked example with events around the pause.
#[test]
fn replay_with_a_pause_equals_replay_without() {
    let evs = vec![
        Ev {
            tick: 1,
            off: 1,
            input: 0,
            pressed: true,
        },
        Ev {
            tick: 7,
            off: TICK_NS,
            input: 0,
            pressed: false,
        },
        Ev {
            tick: 10,
            off: 500_000,
            input: 1,
            pressed: true,
        },
        Ev {
            tick: 11,
            off: 1,
            input: 1,
            pressed: false,
        },
        Ev {
            tick: 11,
            off: 1,
            input: 2,
            pressed: true,
        },
        Ev {
            tick: 15,
            off: TICK_NS,
            input: 3,
            pressed: true,
        },
        Ev {
            tick: 30,
            off: 1,
            input: 7,
            pressed: true,
        },
    ];
    for (n1, gap) in [(10, TEN_MIN_NS), (0, 5_000_000), (30, 123_456_789), (10, 0)] {
        check_replay(30, n1, gap, evs.clone());
    }
}

fn ev_strategy(n: u64) -> impl Strategy<Value = Ev> {
    (1..=n, 1..=TICK_NS, 0usize..8, any::<bool>()).prop_map(|(tick, off, input, pressed)| Ev {
        tick,
        off,
        input,
        pressed,
    })
}

proptest! {
    /// Item 2 (property): random pause position, length (0..10 min) and inputs.
    #[test]
    fn replay_continuity_property(
        n in 1u64..120,
        pos in 0.0f64..=1.0,
        gap in 0u64..=TEN_MIN_NS,
        events in proptest::collection::vec(ev_strategy(120), 0..40),
    ) {
        let n1 = ((n as f64) * pos) as u64;
        let events: Vec<Ev> = events.into_iter().filter(|e| e.tick <= n).collect();
        check_replay(n, n1.min(n), gap, events);
    }
}

// --------------------------------------------- item 3: input across a pause

/// Item 3 (acceptance 1): events stamped inside the paused interval are all
/// applied by the first tick after the rebase in order, an event just after
/// the rebase time by the first tick, later ones by the tick whose end is not
/// before them.
#[test]
fn inputs_across_a_pause_follow_the_applied_tick_rule() {
    let n1 = 10u64;
    let now = n1 * TICK_NS + 50_000_000;
    let (mut lp, mut tx) = looped(Rec::default());
    lp.set_epoch_ns(0);
    lp.run_ticks(n1 as u32);
    let b = |ts: u64, i: CabinetInput, p: bool| InputEvent::button(ts, i, p);
    // Stamped during the pause, pushed during the pause (before the rebase).
    let in_pause = [
        b(n1 * TICK_NS + 1, CabinetInput::LeftFlipper, true),
        b(n1 * TICK_NS + 20_000_000, CabinetInput::LeftFlipper, false),
        b(now - 1, CabinetInput::RightFlipper, true),
        b(now, CabinetInput::RightFlipper, false),
    ];
    for e in in_pause {
        push(&mut tx, e);
    }
    lp.rebase_epoch_to(now);
    assert_eq!(lp.tick(), n1);
    assert_eq!(lp.epoch_ns(), now - n1 * TICK_NS);
    let after = [
        b(now + 300_000, CabinetInput::Launch, true),
        b(now + 1_500_000, CabinetInput::Launch, false),
        b(now + 2 * TICK_NS, CabinetInput::Action, true),
        b(now + 2 * TICK_NS + 1, CabinetInput::Action, false),
    ];
    for e in after {
        push(&mut tx, e);
    }
    lp.run_ticks(4);
    let log = &lp.sim().log;
    assert_eq!(
        log.iter().map(|x| x.0).collect::<Vec<_>>(),
        (1..=14).collect::<Vec<_>>()
    );
    for (t, ins) in &log[..n1 as usize] {
        assert!(ins.is_empty(), "tick {t}: nothing before the pause");
    }
    let first = &log[n1 as usize].1;
    // The step sees sim-clock timestamps: the stamp minus the new epoch,
    // saturating at 0.
    let epoch = now - n1 * TICK_NS;
    let sim = |e: InputEvent| InputEvent {
        timestamp_ns: e.timestamp_ns.saturating_sub(epoch),
        kind: e.kind,
    };
    let mut want_first: Vec<InputEvent> = in_pause.iter().copied().map(sim).collect();
    want_first.push(sim(after[0]));
    assert_eq!(
        *first, want_first,
        "first tick: paused-interval events in order, then +0.3 ms"
    );
    assert_eq!(log[n1 as usize + 1].1, vec![sim(after[1]), sim(after[2])]);
    assert_eq!(log[n1 as usize + 2].1, vec![sim(after[3])]);
    assert!(log[n1 as usize + 3].1.is_empty());
    assert_eq!(lp.inputs_delivered(), 8, "none lost, none twice");
}

proptest! {
    /// Item 3 (property): every event is applied exactly once, in order, by
    /// the first executed tick whose end is not before it, and (for events
    /// stamped after the rebase time) at most one tick of latency.
    #[test]
    fn input_latency_rule_holds_after_a_rebase(
        n1 in 0u64..50,
        gap in 0u64..=TEN_MIN_NS,
        offs in proptest::collection::vec(0u64..20_000_000, 0..30),
        during in proptest::collection::vec(0u64..=TEN_MIN_NS, 0..10),
    ) {
        let now = n1 * TICK_NS + gap;
        let (mut lp, mut tx) = looped(Rec::default());
        lp.set_epoch_ns(0);
        lp.run_ticks(n1 as u32);
        // Stamps inside the paused interval (n1*T, now].
        let mut pre: Vec<u64> = during.iter().map(|d| n1 * TICK_NS + 1 + d % (gap + 1)).collect();
        pre.retain(|&t| t <= now);
        pre.sort_unstable();
        for &t in &pre {
            push(&mut tx, InputEvent::button(t, CabinetInput::Tilt, true));
        }
        lp.rebase_epoch_to(now);
        let mut post: Vec<u64> = offs.iter().map(|o| now + 1 + o).collect();
        post.sort_unstable();
        for &t in &post {
            push(&mut tx, InputEvent::button(t, CabinetInput::Launch, true));
        }
        lp.run_ticks(25);
        let epoch = lp.epoch_ns();
        prop_assert_eq!(epoch, now - n1 * TICK_NS);
        // (applying tick end on the wall clock, sim-clock timestamp, input)
        let mut seen: Vec<(u64, u64, CabinetInput)> = Vec::new();
        for (t, ins) in &lp.sim().log[n1 as usize..] {
            for e in ins {
                let InputEventKind::Button { input, .. } = e.kind else { unreachable!() };
                seen.push((epoch + t * TICK_NS, e.timestamp_ns, input));
            }
        }
        prop_assert_eq!(seen.len(), pre.len() + post.len(), "none lost, none twice");
        prop_assert_eq!(lp.inputs_delivered(), (pre.len() + post.len()) as u64);
        let (seen_pre, seen_post) = seen.split_at(pre.len());
        for ((end, ts, input), orig) in seen_pre.iter().zip(&pre) {
            prop_assert_eq!(*input, CabinetInput::Tilt, "paused-interval events come first, in order");
            prop_assert_eq!(*ts, orig.saturating_sub(epoch));
            prop_assert_eq!(*end, now + TICK_NS, "paused-interval events: first tick");
        }
        for ((end, ts, input), orig) in seen_post.iter().zip(&post) {
            prop_assert_eq!(*input, CabinetInput::Launch);
            prop_assert_eq!(*ts + epoch, *orig, "order kept");
            prop_assert!(*end >= *orig, "never applied before its time");
            prop_assert!(*end - *orig <= TICK_NS, "at most 1 ms from stamp to applying tick end");
        }
    }
}

// ------------------------------------------------ item 4: no drop accounting

/// Item 4 (acceptance 1): driving a clock and a loop the way the sim thread
/// does, a 10-minute pause changes neither the dropped-tick count nor the tick
/// counter; the first tick after the resume is one tick after it.
#[test]
fn pause_adds_no_dropped_ticks_and_no_ticks() {
    let start = 1_000_000_000u64;
    let (mut lp, mut tx) = looped(Rec::default());
    let mut clock = SimClock::new(start);
    lp.set_epoch_ns(start);
    let mut now = start;
    for _ in 0..100 {
        now += TICK_NS;
        assert_eq!(drive(&mut clock, &mut lp, now), 1);
    }
    let (tick, dropped, total) = (lp.tick(), clock.dropped_ticks(), clock.ticks_due_total());
    assert_eq!((tick, dropped), (100, 0));

    // Paused: the thread parks. Resume ten minutes later.
    let resume = now + TEN_MIN_NS;
    clock.rebase(resume);
    lp.rebase_epoch_to(resume);
    assert_eq!(lp.tick(), tick, "the pause runs no tick");
    assert_eq!(clock.dropped_ticks(), dropped, "the pause drops no tick");
    assert_eq!(clock.ticks_due_total(), total);
    assert_eq!(drive(&mut clock, &mut lp, resume), 0, "no catch-up burst");
    assert_eq!(lp.tick(), tick);

    // The first input after the resume is applied by the first tick.
    push(
        &mut tx,
        InputEvent::button(resume + 100_000, CabinetInput::Start, true),
    );
    let mut t = resume;
    for _ in 0..50 {
        t += TICK_NS;
        assert_eq!(drive(&mut clock, &mut lp, t), 1);
    }
    assert_eq!(lp.tick(), tick + 50);
    assert_eq!(clock.dropped_ticks(), 0);
    assert_eq!(clock.ticks_due_total(), total + 50);
    let log = &lp.sim().log;
    assert_eq!(
        log.iter().map(|x| x.0).collect::<Vec<_>>(),
        (1..=150).collect::<Vec<_>>()
    );
    assert_eq!(
        log[100].1.len(),
        1,
        "applied by tick 101, the first after the resume"
    );
    assert_eq!(lp.inputs_delivered(), 1);
}

/// Item 4 (contrast): the same pause without a rebase is dropped time.
#[test]
fn pause_without_rebase_would_drop_ticks() {
    let start = 0;
    let (mut lp, _tx) = looped(Rec::default());
    let mut clock = SimClock::new(start);
    lp.set_epoch_ns(start);
    for i in 1..=10u64 {
        drive(&mut clock, &mut lp, i * TICK_NS);
    }
    drive(&mut clock, &mut lp, 10 * TICK_NS + TEN_MIN_NS);
    assert!(clock.dropped_ticks() > 0);
}

/// Item 3/4: a rebase to an instant before `tick() * TICK_NS` saturates the
/// epoch at zero and never panics.
#[test]
fn rebase_epoch_saturates_at_zero() {
    let (mut lp, _tx) = looped(Rec::default());
    lp.run_ticks(10);
    lp.rebase_epoch_to(3 * TICK_NS);
    assert_eq!(lp.epoch_ns(), 0);
    assert_eq!(lp.tick(), 10);
    lp.rebase_epoch_to(u64::MAX);
    assert_eq!(lp.epoch_ns(), u64::MAX - 10 * TICK_NS);
}

// ------------------------------------------------------- item 9: timers

/// Item 9 (acceptance 3): a timer counting executed ticks does not advance
/// across a pause and reads the same as an unpaused run of the same ticks.
#[test]
fn tick_timers_exclude_paused_time() {
    let start = 0u64;
    let (mut lp, _tx) = looped(TickTimer::default());
    let mut clock = SimClock::new(start);
    lp.set_epoch_ns(start);
    let mut now = start;
    for _ in 0..70 {
        now += TICK_NS;
        drive(&mut clock, &mut lp, now);
    }
    assert_eq!(lp.sim().elapsed_ms, 70);
    let resume = now + TEN_MIN_NS;
    clock.rebase(resume);
    lp.rebase_epoch_to(resume);
    assert_eq!(lp.sim().elapsed_ms, 70, "frozen across the pause");
    assert_eq!(drive(&mut clock, &mut lp, resume), 0);
    assert_eq!(lp.sim().elapsed_ms, 70, "and not owed afterwards");
    let mut t = resume;
    for _ in 0..30 {
        t += TICK_NS;
        drive(&mut clock, &mut lp, t);
    }
    // Unpaused twin over the same 100 executed ticks.
    let (mut twin, _ttx) = looped(TickTimer::default());
    twin.run_ticks(100);
    assert_eq!(lp.sim().elapsed_ms, twin.sim().elapsed_ms);
    assert_eq!(lp.sim().elapsed_ms, 100);
}
