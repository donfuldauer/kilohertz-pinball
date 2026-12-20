//! KP-223 (#520) pause, sim side: `SimClock::rebase`, `SimLoop::rebase_epoch_to`
//! and the sim thread's pause gate on simulated time (R6: explicit
//! nanosecond values, no sleeping).
//!
//! Requirements checked: 2 (no tick while held, no catch-up burst and no
//! drop on resume, latency bound after resume), 3 (replay continuity: the
//! same per-tick inputs and tick numbers with and without a pause), 11
//! (a tick-counting timer does not advance while paused), 12 (dropped and
//! due totals exclude the paused interval).

use pin_app::orchestrator::pause::{GateStep, PauseGate, PauseState};
use pin_app::orchestrator::trace::{FlipperBindings, latency_trace};
use pin_app::orchestrator::{SimClock, SimLoop};
use pin_core::spsc::{SpscProducer, channel};
use pin_core::{
    CabinetInput, FrameStateSnapshot, InputEvent, MAX_CATCH_UP_TICKS, SimStep, TICK_NS,
    TripleBuffer,
};
use proptest::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

const MS: u64 = 1_000_000;

/// Requirement 2: after `rebase(now)` nothing is due at `now`, the next tick
/// is due at `now + TICK_NS`, the totals are unchanged and the remainder is
/// gone.
#[test]
fn rebase_restarts_the_schedule_at_now() {
    let mut c = SimClock::new(1_000);
    assert_eq!(c.advance(1_000 + 5 * TICK_NS + 400_000), 5);
    let (due, dropped) = (c.ticks_due_total(), c.dropped_ticks());
    c.rebase(10 * TICK_NS * 1_000);
    assert_eq!(c.start_ns(), 10 * TICK_NS * 1_000);
    assert_eq!(c.advance(10 * TICK_NS * 1_000), 0);
    assert_eq!((c.ticks_due_total(), c.dropped_ticks()), (due, dropped));
    assert_eq!(c.next_due_ns(), 10 * TICK_NS * 1_000 + TICK_NS);
    // The 0.4 ms remainder from before the pause is gone.
    assert_eq!(c.advance(10 * TICK_NS * 1_000 + TICK_NS - 1), 0);
    assert_eq!(c.advance(10 * TICK_NS * 1_000 + TICK_NS), 1);
    assert_eq!(c.next_due_ns(), 10 * TICK_NS * 1_000 + 2 * TICK_NS);
}

/// Requirement 2: a `now` earlier than the last advance is clamped (time
/// never moves backwards).
#[test]
fn rebase_into_the_past_is_clamped() {
    let mut c = SimClock::new(0);
    c.advance(10 * TICK_NS + 300_000);
    c.rebase(2 * TICK_NS);
    assert_eq!(c.start_ns(), 10 * TICK_NS + 300_000);
    assert_eq!(c.next_due_ns(), 11 * TICK_NS + 300_000);
    assert_eq!(c.advance(5 * TICK_NS), 0);
    assert_eq!(c.advance(11 * TICK_NS + 300_000), 1);
}

/// Requirements 2 and 12: a long idle gap followed by a rebase gives no
/// catch-up burst and drops nothing, where the same gap without the rebase
/// hits the catch-up cap and drops.
#[test]
fn long_pause_then_rebase_has_no_burst_and_no_drop() {
    let gap = 3_600 * 1_000 * MS;
    let mut paused = SimClock::new(0);
    let mut plain = SimClock::new(0);
    for c in [&mut paused, &mut plain] {
        assert_eq!(c.advance(5 * TICK_NS), 5);
        assert_eq!(c.advance(10 * TICK_NS), 5);
    }
    paused.rebase(10 * TICK_NS + gap);
    assert_eq!(paused.advance(10 * TICK_NS + gap + TICK_NS), 1);
    assert_eq!(paused.dropped_ticks(), 0);
    assert_eq!(paused.ticks_due_total(), 11);
    assert_eq!(
        plain.advance(10 * TICK_NS + gap + TICK_NS),
        MAX_CATCH_UP_TICKS
    );
    assert!(plain.dropped_ticks() > 0);
}

proptest! {
    /// Requirement 2 property: for any sequence of advances and rebases,
    /// `dropped_ticks()` equals the drops the catch-up cap alone gives on
    /// the advance intervals, every rebase leaves both totals unchanged,
    /// and the first advance after a rebase never exceeds the ticks of its
    /// own interval.
    #[test]
    fn rebase_never_changes_the_drop_count(
        steps in proptest::collection::vec((0u64..50_000_000u64, any::<bool>()), 1..80)
    ) {
        let mut c = SimClock::new(0);
        let mut now = 0u64;
        let mut expect_dropped = 0u64;
        let mut expect_due = 0u64;
        // The sub-tick remainder the model carries (reset by a rebase).
        let mut rem = 0u64;
        for (dt, rebase) in steps {
            now += dt;
            if rebase {
                let (due, dropped) = (c.ticks_due_total(), c.dropped_ticks());
                c.rebase(now);
                rem = 0;
                prop_assert_eq!((c.ticks_due_total(), c.dropped_ticks()), (due, dropped));
                prop_assert_eq!(c.next_due_ns(), now + TICK_NS);
                prop_assert_eq!(c.advance(now), 0);
            } else {
                let whole = (rem + dt) / TICK_NS;
                rem = (rem + dt) % TICK_NS;
                let due = whole.min(u64::from(MAX_CATCH_UP_TICKS));
                expect_dropped += whole - due;
                expect_due += due;
                prop_assert_eq!(u64::from(c.advance(now)), due);
            }
            prop_assert_eq!(c.dropped_ticks(), expect_dropped);
            prop_assert_eq!(c.ticks_due_total(), expect_due);
        }
    }
}

/// A step that records each tick's number and inputs (re-stamped onto the
/// tick clock), and counts ticks like a challenge timer would.
#[derive(Default)]
struct Recorder {
    ticks: Vec<(u64, Vec<InputEvent>)>,
    /// A tick-counting timer (requirement 11): it advances once per tick.
    timer_ticks: u64,
}

impl SimStep for Recorder {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        self.ticks.push((tick, inputs.to_vec()));
        self.timer_ticks += 1;
        *out = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
    }
}

/// One emulated real-time run of the sim thread's loop (the same
/// gate / rebase / advance order as `sim_thread`) on a simulated wall clock
/// stepping 250 µs: `pause` is `[start, end)` of wall time held. Each input
/// is `(tick k, input, pressed)`: stamped 0.5 ms before tick k's end on the
/// timeline the run is on at the moment it is pushed (`at_resume` inputs
/// are pushed at the resume, before the first tick after it). Returns the
/// recording, the loop's last tick, the clock and the timer readings taken
/// at the pause's start and end.
struct Run {
    rec: Recorder,
    clock: SimClock,
    timer_at_pause: Option<(u64, u64)>,
    resume_epoch: Option<u64>,
    tick_at_resume: Option<u64>,
}

fn emulate(
    ticks: u64,
    pause: Option<(u64, u64)>,
    before: &[(u64, CabinetInput, bool)],
    after: &[(u64, CabinetInput, bool)],
    extra_at_resume: &[InputEvent],
) -> Run {
    let (mut tx, rx) = channel::<InputEvent>(64);
    let (writer, mut reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut sim = SimLoop::new(Recorder::default(), rx, writer);
    sim.set_epoch_ns(0);
    let mut clock = SimClock::new(0);
    let state = PauseState::new();
    let mut gate = PauseGate::new();
    let push =
        |tx: &mut SpscProducer<InputEvent>, epoch: u64, list: &[(u64, CabinetInput, bool)]| {
            for &(k, input, pressed) in list {
                let ts = epoch + k * TICK_NS - TICK_NS / 2;
                tx.push(InputEvent::button(ts, input, pressed)).unwrap();
            }
        };
    push(&mut tx, 0, before);
    if pause.is_none() {
        push(&mut tx, 0, after);
    }
    let mut timer_at_pause = None;
    let mut resume_epoch = None;
    let mut tick_at_resume = None;
    let mut start_timer: Option<u64> = None;
    let mut wall = 0u64;
    let mut last = 0u64;
    while sim.tick() < ticks {
        wall += 250_000;
        let held = pause.is_some_and(|(a, b)| (a..b).contains(&wall));
        state.set_reason(pin_app::orchestrator::pause::PauseReason::Manual, held);
        match gate.observe(state.is_held()) {
            GateStep::Hold => {
                start_timer.get_or_insert(sim.sim().timer_ticks);
                continue;
            }
            GateStep::Resume => {
                clock.rebase(wall);
                sim.rebase_epoch_to(wall);
                tick_at_resume = Some(sim.tick());
                timer_at_pause = start_timer.map(|t| (t, sim.sim().timer_ticks));
                resume_epoch = Some(sim.epoch_ns());
                push(&mut tx, sim.epoch_ns(), after);
                for ev in extra_at_resume {
                    tx.push(*ev).unwrap();
                }
            }
            GateStep::Run => {}
        }
        let due = clock.advance(wall);
        sim.run_ticks(due);
        // Every snapshot is the next tick (no gap, requirement 3).
        let got = reader.read().tick;
        assert!(
            got == last || got == last + u64::from(due),
            "{got} after {last}"
        );
        last = got;
    }
    Run {
        rec: sim.into_sim(),
        clock,
        timer_at_pause,
        resume_epoch,
        tick_at_resume,
    }
}

const BEFORE: [(u64, CabinetInput, bool); 3] = [
    (3, CabinetInput::LeftFlipper, true),
    (20, CabinetInput::LeftFlipper, false),
    (35, CabinetInput::RightFlipper, true),
];
const AFTER: [(u64, CabinetInput, bool); 3] = [
    (60, CabinetInput::RightFlipper, false),
    (61, CabinetInput::Start, true),
    (90, CabinetInput::LeftFlipper, true),
];

/// Requirement 3 (acceptance "Replay of a paused session has a continuous
/// tick record identical to the same input sequence without pause"): the
/// same per-tick inputs (re-stamped onto the tick clock) and contiguous
/// tick numbers.
#[test]
fn paused_run_records_the_same_ticks_as_the_unpaused_run() {
    let plain = emulate(120, None, &BEFORE, &AFTER, &[]);
    let paused = emulate(
        120,
        Some((50 * MS + 100_000, 2_050 * MS)),
        &BEFORE,
        &AFTER,
        &[],
    );
    assert_eq!(plain.rec.ticks.len(), 120);
    assert_eq!(plain.rec.ticks, paused.rec.ticks);
    for (i, (tick, _)) in paused.rec.ticks.iter().enumerate() {
        assert_eq!(*tick, i as u64 + 1);
    }
    // Requirement 12: the paused interval is neither due nor dropped.
    assert_eq!(paused.clock.dropped_ticks(), 0);
    assert_eq!(paused.clock.ticks_due_total(), 120);
    assert_eq!(plain.clock.ticks_due_total(), 120);
}

/// Requirement 11 (acceptance "Challenge/practice timers exclude paused
/// time"): a tick-counting timer stub reads the same before and after a
/// two-second pause.
#[test]
fn tick_counting_timer_does_not_advance_while_paused() {
    let run = emulate(100, Some((40 * MS, 2_040 * MS)), &[], &[], &[]);
    let (at_start, at_end) = run.timer_at_pause.expect("paused once");
    assert_eq!(at_start, at_end);
    assert!((39..=40).contains(&at_start), "{at_start}");
    assert_eq!(run.rec.timer_ticks, 100);
}

/// Requirements 2 and 5: an input stamped inside the paused interval is
/// applied by the first tick after the resume; one stamped just after the
/// resume by the first tick whose end is not before it (the latency bound
/// holds after the resume).
#[test]
fn inputs_around_the_resume_meet_the_latency_bound() {
    let (a, b) = (30 * MS, 1_030 * MS);
    let inside = InputEvent::button(a + 500 * MS, CabinetInput::LeftFlipper, true);
    let just_after = InputEvent::button(b + 1_300_000, CabinetInput::RightFlipper, true);
    let run = emulate(60, Some((a, b)), &[], &[], &[inside, just_after]);
    let epoch = run.resume_epoch.expect("resumed");
    // The tick that ran last before the pause.
    let p = run.tick_at_resume.expect("resumed");
    let applied = |input| {
        run.rec
            .ticks
            .iter()
            .find(|(_, evs)| {
                evs.iter().any(|e| {
                    matches!(e.kind, pin_core::InputEventKind::Button { input: i, .. } if i == input)
                })
            })
            .map(|(t, _)| *t)
            .unwrap()
    };
    assert_eq!(applied(CabinetInput::LeftFlipper), p + 1);
    assert_eq!(applied(CabinetInput::RightFlipper), p + 2);
    // Tick p+1 ends at resume + 1 ms; tick p+2 at resume + 2 ms: the press
    // stamped 1.3 ms after the resume is applied 0.7 ms after its stamp.
    assert_eq!(epoch + (p + 1) * TICK_NS, b + TICK_NS);
    let late = epoch + (p + 2) * TICK_NS - just_after.timestamp_ns;
    assert!(late <= TICK_NS, "{late}");
}

static TRACE_NOW: AtomicU64 = AtomicU64::new(0);
fn trace_now() -> u64 {
    TRACE_NOW.load(Ordering::Relaxed)
}

/// Requirement 2: an installed latency trace keeps recording correctly
/// across a pause; the first press after the resume is not a stall row,
/// and no tick is counted as dropped.
#[test]
fn latency_trace_has_no_stall_row_after_a_pause() {
    let (mut tx, rx) = channel::<InputEvent>(16);
    let (writer, _reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut sim = SimLoop::new(Recorder::default(), rx, writer);
    let (collector, sim_writer, _frames) = latency_trace(FlipperBindings::new(), trace_now);
    sim.set_latency_trace(sim_writer);
    sim.set_epoch_ns(0);
    let mut clock = SimClock::new(0);
    for k in 1..=10u64 {
        TRACE_NOW.store(k * TICK_NS - 900_000, Ordering::Relaxed);
        let due = clock.advance(k * TICK_NS);
        sim.run_ticks(due);
    }
    // A five-second pause, then the resume and a press 0.4 ms later.
    let resume = 5_010 * MS;
    clock.rebase(resume);
    sim.rebase_epoch_to(resume);
    tx.push(InputEvent::button(
        resume + 400_000,
        CabinetInput::LeftFlipper,
        true,
    ))
    .unwrap();
    for k in 1..=3u64 {
        TRACE_NOW.store(resume + k * TICK_NS - 900_000, Ordering::Relaxed);
        let due = clock.advance(resume + k * TICK_NS);
        assert_eq!(due, 1);
        sim.run_ticks(due);
    }
    let trace = collector.collect(resume + 4 * TICK_NS);
    assert_eq!(trace.rows.len(), 1);
    let r = trace.rows[0].input;
    assert!(!r.stall, "{r:?}");
    assert_eq!(r.apply_tick, 11);
    assert_eq!(r.apply_tick_end_sdl_ns, resume + TICK_NS);
    assert_eq!(r.prev_tick_end_sdl_ns, resume);
    assert_eq!(r.dropped_ticks_at_apply, 0);
    assert!(r.apply_tick_end_sdl_ns - r.sdl_ts_ns <= TICK_NS);
}

/// `rebase_epoch_to` makes tick `tick() + 1` end at `now + TICK_NS`, with
/// a saturating epoch.
#[test]
fn rebase_epoch_places_the_next_tick() {
    let (_tx, rx) = channel::<InputEvent>(4);
    let (writer, _reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut sim = SimLoop::new(Recorder::default(), rx, writer);
    sim.run_ticks(7);
    sim.rebase_epoch_to(1_000 * MS);
    assert_eq!(sim.epoch_ns(), 1_000 * MS - 7 * TICK_NS);
    assert_eq!(sim.epoch_ns() + 8 * TICK_NS, 1_000 * MS + TICK_NS);
    sim.rebase_epoch_to(3 * TICK_NS);
    assert_eq!(sim.epoch_ns(), 0, "saturates");
    assert_eq!(sim.tick(), 7);
}
