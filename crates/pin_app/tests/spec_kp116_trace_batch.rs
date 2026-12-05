//! KP-116 (#246), REQ-LAT-004 and REQ-LAT-003 (SPEC §7.5): the latency
//! trace's stall allowance follows the scheduler's batch boundary (CodeRabbit
//! gate-review round 14, deferred finding). A stall record opened by a late
//! tick is kept through the catch-up of the same scheduler batch, but the
//! first tick of a NEW batch never inherits the previous batch's window: a
//! late first tick opens its own window (the previous tick's drain to its own
//! drain), and an on-time first tick after the catch-up ended has none.
//!
//! Black-box: only `pin_app::orchestrator` public API (`SimTraceWriter`,
//! `SimLoop`, `TraceCollector`) and the windowed verdict's own parser. All
//! time is simulated through a fake trace clock (R6): no sleeps, no wall-clock
//! assertion.

#[path = "windowed/verdict.rs"]
#[allow(dead_code)]
mod verdict;

use pin_app::orchestrator::trace::{
    CollectedTrace, FlipperBindings, FrameTraceWriter, InputRecord, STALL_GAP_NS, SimTraceWriter,
    TraceCollector, latency_trace_with_capacity,
};
use pin_app::orchestrator::{IdleSim, RUN_START_MARKER, SimLoop};
use pin_core::spsc::{SpscProducer, channel};
use pin_core::{CabinetInput, FrameStateSnapshot, InputEvent, TICK_NS, TripleBuffer};
use proptest::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// ------------------------------------------------------------ allocation guard

/// Counts allocations made on the current thread (the panicking-allocator
/// pattern of `spec_orchestrator_alloc.rs`: a thread-local counter around
/// the system allocator; the test asserts the count did not move).
struct Counting;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn bump() {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: forwards to the system allocator, only adding a thread-local counter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> u64 {
    ALLOCS.with(Cell::get)
}

// ------------------------------------------------------------ fake clock

thread_local! {
    static NOW: Cell<u64> = const { Cell::new(0) };
    static STEP: Cell<u64> = const { Cell::new(0) };
}

/// The trace clock: returns the current fake time, then advances it by the
/// per-read step (0 by default), so the ticks of one `run_ticks` batch can
/// drain at distinct, known times.
fn now() -> u64 {
    let t = NOW.with(Cell::get);
    NOW.with(|c| c.set(t + STEP.with(Cell::get)));
    t
}

fn set_now(t: u64) {
    NOW.with(|c| c.set(t));
}

fn set_step(s: u64) {
    STEP.with(|c| c.set(s));
}

/// SDL-clock epoch: tick `k` ends at `EPOCH + k * TICK_NS`.
const EPOCH: u64 = 10_000_000_000;
const MS: u64 = 1_000_000;
const US: u64 = 1_000;

/// SDL-clock time `ms` milliseconds plus `us` microseconds after the epoch.
fn at(ms: u64, us: u64) -> u64 {
    EPOCH + ms * MS + us * US
}

// ------------------------------------------------------------ direct rig

/// Drives a `SimTraceWriter` directly, the way `SimLoop::run_ticks` does:
/// `begin_tick`, `delivered` per event, `end_tick`.
struct Rig {
    writer: SimTraceWriter,
    collector: TraceCollector,
    _frames: FrameTraceWriter,
    /// Executed ticks so far.
    tick: u64,
    /// Ticks dropped by the catch-up cap so far (the epoch absorbs them).
    dropped: u64,
    snap: FrameStateSnapshot,
    /// Allocations counted inside `begin_tick` / `delivered` / `end_tick`.
    allocs: u64,
}

impl Rig {
    fn new() -> Self {
        set_step(0);
        set_now(EPOCH);
        let (collector, mut writer, frames) =
            latency_trace_with_capacity(FlipperBindings::new(), now, 4096, 16);
        writer.start(EPOCH);
        Self {
            writer,
            collector,
            _frames: frames,
            tick: 0,
            dropped: 0,
            snap: FrameStateSnapshot::default(),
            allocs: 0,
        }
    }

    /// The end (SDL clock) of the next tick to execute.
    fn next_end(&self) -> u64 {
        EPOCH + (self.tick + 1 + self.dropped) * TICK_NS
    }

    fn drop_ticks(&mut self, n: u64) {
        self.writer.ticks_dropped(n);
        self.dropped += n;
    }

    /// Runs one tick whose trace-clock read (its drain) is `drain`; delivers
    /// `events` as (timestamp, press) of the left flipper.
    fn tick(&mut self, drain: u64, batch_start: bool, events: &[(u64, bool)]) {
        set_now(drain);
        let end_ns = self.next_end();
        self.tick += 1;
        let before = allocs();
        self.writer.begin_tick(end_ns, batch_start, &self.snap);
        let after_begin = allocs();
        for &(ts, down) in events {
            let ev = InputEvent::button(ts, CabinetInput::LeftFlipper, down);
            self.writer.delivered(self.tick, &ev);
        }
        self.snap.tick = self.tick;
        self.writer.end_tick(self.tick, &self.snap);
        let after = allocs();
        assert_eq!(after_begin - before, 0, "begin_tick allocated (R4, D5)");
        self.allocs += after - before;
    }

    fn finish(self, run_end: u64) -> (Vec<InputRecord>, String, u64) {
        let t: CollectedTrace = self.collector.collect(run_end);
        let csv = t.to_csv();
        (t.rows.iter().map(|r| r.input).collect(), csv, self.allocs)
    }
}

/// The extra allowance check a of the windowed verdict grants a row: the
/// observed stall `drain - prev_drain` when the row is flagged and its
/// timestamp lies in `[prev_drain, drain)`, else 0.
fn stall_allowance(r: &InputRecord) -> u64 {
    if r.stall && r.prev_drain_sdl_ns <= r.sdl_ts_ns && r.sdl_ts_ns < r.drain_sdl_ns {
        r.drain_sdl_ns - r.prev_drain_sdl_ns
    } else {
        0
    }
}

/// The verdict's check-a bound for each row, via the verdict's own parser.
fn verdict_bounds(csv: &str) -> Vec<(u64, u64)> {
    let p = verdict::Params::default();
    verdict::parse_trace(csv)
        .expect("trace parses")
        .rows
        .iter()
        .map(|r| (r.sdl_ts_ns, verdict::coil_bound_ns(r, &p)))
        .collect()
}

/// The ordinary (no stall) check-a bound: one tick plus the 2 ms tolerance.
const NORMAL_BOUND_NS: u64 = 3 * MS;

/// Runs the finding's scenario up to the end of the stalled batch: on-time
/// single-tick batches 1..=9 (drain 0.1 ms before each tick's end), then one
/// scheduler batch that wakes at 30 ms (tick 10, late: a 21.1 ms gap), catches
/// up ticks 11..=38 0.1 ms apart and is delayed once more before its last
/// tick 39, which drains at 39.9 ms. The batch's stall record runs from 8.9 ms
/// (tick 9's drain) to 39.9 ms: a ~31 ms window.
///
/// Delivers a press stamped at 20 ms in tick 20 and its release stamped at
/// 35 ms in tick 39 (both inside the stall).
fn stalled_batch(r: &mut Rig) {
    for k in 1..=9 {
        r.tick(at(k, 0) - 100 * US, true, &[]);
    }
    r.tick(at(30, 0), true, &[]); // tick 10: the late batch start
    for k in 11..=38u64 {
        let ev: &[(u64, bool)] = if k == 20 { &[(at(20, 0), true)] } else { &[] };
        r.tick(at(30, 0) + (k - 10) * 100 * US, false, ev);
    }
    // Tick 39: same batch, delayed again (7.1 ms after tick 38's drain).
    r.tick(at(39, 900), false, &[(at(35, 0), false)]);
    assert_eq!(r.tick, 39);
}

// ------------------------------------------------------------ case 1

/// REQ: REQ-LAT-004, REQ-LAT-003 (SPEC §7.5); KP-116 finding case 1.
/// The previous batch woke at 30 ms and its last tick drained at 39.9 ms; the
/// next tick wakes at 40 ms and starts a NEW scheduler batch on time (its end,
/// 40 ms, is after the previous drain: the catch-up is over). A press stamped
/// at 39.95 ms that it applies gets the normal 3 ms allowance, not the
/// previous stall's ~31 ms window.
///
/// Pre-fix the writer did not know the batch boundary and kept (extended) the
/// previous batch's record across it, so this row was flagged with the old
/// window `[8.9 ms, 40 ms)` and an allowance of ~31 ms.
#[test]
fn req_lat_004_new_batch_on_time_first_tick_gets_normal_allowance() {
    let mut r = Rig::new();
    stalled_batch(&mut r);
    // Tick 40: a new batch, woken at 40 ms.
    r.tick(at(40, 0), true, &[(at(39, 950), true)]);
    r.tick(at(41, 0) - 100 * US, true, &[]);
    let (rows, csv, allocs) = r.finish(at(42, 0));
    assert_eq!(allocs, 0, "the trace writer allocated on the sim thread");
    assert_eq!(rows.len(), 3);
    let row = rows[2];
    assert_eq!(row.apply_tick, 40);
    assert_eq!(row.sdl_ts_ns, at(39, 950));
    assert!(
        !row.stall,
        "the first tick of a new batch inherited the previous stall: {row:?}"
    );
    assert_eq!(stall_allowance(&row), 0, "{row:?}");
    assert_eq!(row.prev_drain_sdl_ns, at(39, 900), "{row:?}");
    assert_eq!(row.drain_sdl_ns, at(40, 0), "{row:?}");
    let bounds = verdict_bounds(&csv);
    assert_eq!(bounds[2], (at(39, 950), NORMAL_BOUND_NS), "verdict bound");
}

/// REQ: REQ-LAT-004 (SPEC §7.5); KP-116 finding case 1, late variant.
/// After the same ~31 ms stalled batch, the next batch's first tick wakes
/// LATE (45 ms, 5.1 ms after the previous drain). It opens its own window
/// `[39.9 ms, 45 ms)`: a release stamped at 40 ms in it gets the 5.1 ms stall,
/// and a release stamped at 35 ms (inside the OLD window only, arriving late)
/// gets none. Pre-fix the old record was extended to 45 ms, so both rows
/// carried the ~36 ms window starting at 8.9 ms.
#[test]
fn req_lat_004_new_batch_late_first_tick_opens_its_own_window() {
    let mut r = Rig::new();
    stalled_batch(&mut r);
    r.tick(at(45, 0), true, &[(at(35, 0), true), (at(40, 0), false)]);
    r.tick(at(45, 0), true, &[(at(41, 0), true)]);
    let (rows, csv, allocs) = r.finish(at(46, 0));
    assert_eq!(allocs, 0);
    assert_eq!(rows.len(), 5);
    // Tick 40 rows: stamped before / at the new window's start.
    let old = rows[2];
    assert_eq!(old.apply_tick, 40);
    assert_eq!(old.prev_drain_sdl_ns, at(39, 900), "{old:?}");
    assert!(
        !old.stall,
        "a press stamped in the previous batch's window was flagged: {old:?}"
    );
    let edge = rows[3];
    assert!(edge.stall, "stamped inside the new window: {edge:?}");
    assert_eq!(
        (edge.prev_drain_sdl_ns, edge.drain_sdl_ns),
        (at(39, 900), at(45, 0)),
        "the new window is the previous drain to this tick's drain"
    );
    assert_eq!(stall_allowance(&edge), 5_100 * US);
    // Tick 41 (a later new batch, on time but still catching up: its end,
    // 41 ms, is before the previous drain) may keep tick 40's window, but
    // never the old ~31 ms one.
    let later = rows[4];
    assert_eq!(later.apply_tick, 41);
    if later.stall {
        assert!(later.prev_drain_sdl_ns >= at(39, 900), "{later:?}");
        assert!(stall_allowance(&later) <= 5_100 * US, "{later:?}");
    }
    let bounds = verdict_bounds(&csv);
    assert_eq!(bounds[2].1, NORMAL_BOUND_NS);
    assert_eq!(bounds[3].1, NORMAL_BOUND_NS + 5_100 * US);
}

// ------------------------------------------------------------ case 2

/// REQ: REQ-LAT-004 (SPEC §7.5); KP-116 finding case 2.
/// A delay between two ticks of the SAME scheduler batch keeps the existing
/// stall window: the press stamped at 20 ms (applied in catch-up tick 20) and
/// the release stamped at 35 ms (applied in tick 39, delayed 7.1 ms after tick
/// 38) both keep the window that starts at the batch's original start (tick
/// 9's drain, 8.9 ms); tick 39's window ends at its own drain (39.9 ms).
#[test]
fn req_lat_004_delay_inside_one_batch_keeps_the_stall_window() {
    let mut r = Rig::new();
    stalled_batch(&mut r);
    let (rows, csv, allocs) = r.finish(at(40, 0));
    assert_eq!(allocs, 0);
    assert_eq!(rows.len(), 2);
    let press = rows[0];
    assert_eq!(press.apply_tick, 20);
    assert!(press.stall, "{press:?}");
    assert_eq!(press.prev_drain_sdl_ns, at(8, 900), "{press:?}");
    assert!(press.drain_sdl_ns >= at(30, 0), "{press:?}");
    assert!(stall_allowance(&press) >= 21_100 * US, "{press:?}");
    let release = rows[1];
    assert_eq!(release.apply_tick, 39);
    assert!(release.stall, "{release:?}");
    assert_eq!(
        (release.prev_drain_sdl_ns, release.drain_sdl_ns),
        (at(8, 900), at(39, 900)),
        "a late later tick of the batch extends the batch's record"
    );
    let bounds = verdict_bounds(&csv);
    assert_eq!(bounds[1].1, NORMAL_BOUND_NS + (at(39, 900) - at(8, 900)));
}

// ------------------------------------------------------------ SimLoop path

/// REQ: REQ-LAT-004, REQ-LAT-003 (SPEC §7.5); KP-116 finding case 1 through
/// the app's own batching: one `SimLoop::run_ticks(n)` call is one scheduler
/// batch (its first tick has `batch_start = true`). Batch 10..=39 wakes at
/// 30 ms (late) and drains its ticks 0.33 ms apart (last at 39.57 ms); the
/// next `run_ticks(1)` at 40 ms is a new, on-time batch after the catch-up.
/// A press stamped at 20 ms (inside the stall) keeps the stall; a release
/// stamped at 39.8 ms applied in tick 40 gets the normal 3 ms bound.
#[test]
fn req_lat_004_run_ticks_call_is_the_batch_boundary() {
    set_step(0);
    set_now(EPOCH);
    let (mut input, rx): (SpscProducer<InputEvent>, _) = channel::<InputEvent>(64);
    let (w, _reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut sim = SimLoop::new(IdleSim, rx, w);
    let (collector, writer, _fw) =
        latency_trace_with_capacity(FlipperBindings::new(), now, 256, 16);
    sim.set_epoch_ns(EPOCH);
    sim.set_latency_trace(writer);
    for k in 1..=9 {
        set_now(at(k, 0) - 100 * US);
        sim.run_ticks(1);
    }
    input
        .push(InputEvent::button(
            at(20, 0),
            CabinetInput::LeftFlipper,
            true,
        ))
        .unwrap();
    set_now(at(30, 0));
    set_step(330 * US);
    sim.run_ticks(30); // ticks 10..=39, drains 30.00 .. 39.57 ms
    set_step(0);
    input
        .push(InputEvent::button(
            at(39, 800),
            CabinetInput::LeftFlipper,
            false,
        ))
        .unwrap();
    set_now(at(40, 0));
    sim.run_ticks(1); // tick 40: a new batch
    assert_eq!(sim.tick(), 40);
    let trace = collector.collect(at(41, 0));
    let rows: Vec<InputRecord> = trace.rows.iter().map(|r| r.input).collect();
    assert_eq!(rows.len(), 2);
    let press = rows[0];
    assert_eq!(press.apply_tick, 20);
    assert!(press.stall, "{press:?}");
    assert_eq!(press.prev_drain_sdl_ns, at(8, 900), "{press:?}");
    let release = rows[1];
    assert_eq!(release.apply_tick, 40);
    assert!(
        !release.stall,
        "run_ticks' first tick inherited the previous batch's stall: {release:?}"
    );
    assert_eq!(release.prev_drain_sdl_ns, at(39, 570), "{release:?}");
    assert_eq!(release.drain_sdl_ns, at(40, 0), "{release:?}");
    let bounds = verdict_bounds(&trace.to_csv());
    assert_eq!(bounds[1], (at(39, 800), NORMAL_BOUND_NS));
}

/// REQ: REQ-LAT-003 (SPEC §7.5): the run-start marker the windowed harness
/// waits for is the documented line.
#[test]
fn req_lat_003_run_start_marker_text() {
    assert_eq!(RUN_START_MARKER, "pin_app: latency trace: run started");
}

// ------------------------------------------------------------ case 3

/// One scheduler batch of the generated schedule.
#[derive(Clone, Debug)]
struct Batch {
    /// Ticks the catch-up cap drops just before the batch (often 0).
    dropped: u64,
    /// Gap from the previous executed tick's drain to this batch's first
    /// drain, ns (at least 2 ns so the window has an interior).
    wake_gap: u64,
    /// Gaps between the drains of the batch's later ticks, ns.
    later_gaps: Vec<u64>,
}

fn gap() -> impl Strategy<Value = u64> {
    prop_oneof![
        3 => 2u64..=STALL_GAP_NS,                     // on time
        2 => (STALL_GAP_NS + 1)..=40 * MS,            // a stall
        1 => 2u64..=200 * US,                         // a quick re-wake
    ]
}

fn later_gap() -> impl Strategy<Value = u64> {
    prop_oneof![
        6 => 0u64..=1_500 * US,
        1 => (STALL_GAP_NS + 1)..=20 * MS,
    ]
}

fn batch() -> impl Strategy<Value = Batch> {
    (
        prop_oneof![5 => Just(0u64), 1 => 1u64..=4],
        gap(),
        prop::collection::vec(later_gap(), 0..8),
    )
        .prop_map(|(dropped, wake_gap, later_gaps)| Batch {
            dropped,
            wake_gap,
            later_gaps,
        })
}

/// What a first-tick row must satisfy.
#[derive(Clone, Copy, Debug)]
enum Expect {
    /// Late first tick: flagged exactly when stamped in
    /// `[prev_drain, drain)`, and then with exactly that window.
    Late { prev_drain: u64, drain: u64 },
    /// On-time first tick after the catch-up ended: never flagged.
    Clear { prev_drain: u64 },
    /// No requirement (catch-up still running, or not a first tick).
    Any,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ: REQ-LAT-004, REQ-LAT-003 (SPEC §7.5), R4; KP-116 finding case 3.
    /// For random schedules of scheduler batches (simulated ns), the first
    /// tick of every batch never inherits the previous batch's stall window:
    /// a LATE first tick (drain gap over `STALL_GAP_NS`, or ticks newly
    /// dropped) has exactly the window `[previous drain, own drain)`, and an
    /// on-time first tick after the catch-up ended (its end after the
    /// previous drain) has none. `begin_tick` (and the whole tick) never
    /// allocates.
    #[test]
    fn req_lat_004_first_tick_of_a_batch_never_inherits(
        batches in prop::collection::vec(batch(), 1..24),
        first_drain_us in 0u64..=900,
    ) {
        let mut r = Rig::new();
        // Tick 1: an on-time batch, so every generated batch has a predecessor.
        let mut drain = EPOCH + first_drain_us * US;
        r.tick(drain, true, &[]);
        let mut expect: Vec<Expect> = Vec::new();
        for b in &batches {
            if b.dropped > 0 {
                r.drop_ticks(b.dropped);
            }
            let prev_drain = drain;
            drain = prev_drain + b.wake_gap;
            let end_ns = r.next_end();
            let late = b.wake_gap > STALL_GAP_NS || b.dropped > 0;
            // Two events, both stamped at or before this tick's end (as the
            // sim delivers them): one before the previous drain (inside any
            // older window only) and one in `[prev_drain, drain)` when the
            // tick's end allows it.
            let early = end_ns.min(prev_drain).saturating_sub(500 * US).max(EPOCH);
            let mid = if end_ns >= prev_drain {
                Some(prev_drain + ((drain - prev_drain) / 2).min(end_ns - prev_drain))
            } else {
                None
            };
            let mut events = vec![(early, true)];
            if let Some(m) = mid {
                events.push((m, false));
            }
            let e = if late {
                Expect::Late { prev_drain, drain }
            } else if end_ns > prev_drain {
                Expect::Clear { prev_drain }
            } else {
                Expect::Any
            };
            for _ in &events {
                expect.push(e);
            }
            r.tick(drain, true, &events);
            for g in &b.later_gaps {
                drain += g;
                let ts = r.next_end().min(drain);
                r.tick(drain, false, &[(ts, true)]);
                expect.push(Expect::Any);
            }
        }
        let (rows, _csv, allocs) = r.finish(drain + MS);
        prop_assert_eq!(allocs, 0, "the trace writer allocated");
        prop_assert_eq!(rows.len(), expect.len());
        for (row, e) in rows.iter().zip(&expect) {
            match *e {
                Expect::Late { prev_drain, drain } => {
                    prop_assert_eq!(row.prev_drain_sdl_ns, prev_drain, "{:?}", row);
                    let inside = prev_drain <= row.sdl_ts_ns && row.sdl_ts_ns < drain;
                    prop_assert_eq!(row.stall, inside, "late first tick: {:?}", row);
                    if row.stall {
                        prop_assert_eq!(row.drain_sdl_ns, drain, "{:?}", row);
                        prop_assert_eq!(stall_allowance(row), drain - prev_drain);
                    }
                }
                Expect::Clear { prev_drain } => {
                    prop_assert_eq!(row.prev_drain_sdl_ns, prev_drain, "{:?}", row);
                    prop_assert!(!row.stall, "on-time first tick after the catch-up: {:?}", row);
                }
                Expect::Any => {}
            }
        }
    }
}
