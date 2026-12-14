//! KP-062 (#148), REQ-LAT-003 and REQ-LAT-005 (SPEC §7.5): the latency trace
//! records, for each flipper press, the first executed tick from the applying
//! tick on whose published snapshot has one of the press's bound flippers
//! `coil_energised` (`coil_tick`, the 20th and last CSV column), next to
//! `move_tick`. Black box: `SimLoop` drives a scripted stub `SimStep` whose
//! flippers' `coil_energised` and `angle_rad` are set per tick; the fake clock
//! is the test hook `spec_kp061_overflow.rs` uses (simulated time only, R6);
//! the CSV is read by header name.

use pin_app::orchestrator::SimLoop;
use pin_app::orchestrator::trace::{
    CollectedTrace, FlipperBindings, MOVE_TIMEOUT_TICKS, TraceCollector,
    latency_trace_with_capacity,
};
use pin_core::snapshot::FlipperState;
use pin_core::spsc::channel;
use pin_core::{
    CabinetInput, FlipperId, FrameStateSnapshot, InputEvent, SimStep, TICK_NS, TripleBuffer,
};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use std::cell::Cell;

thread_local! { static NOW: Cell<u64> = const { Cell::new(0) }; }

fn now() -> u64 {
    NOW.with(Cell::get)
}

fn set_now(t: u64) {
    NOW.with(|c| c.set(t));
}

/// SDL-clock epoch of the sim: tick `k` ends at `EPOCH + k * TICK_NS`.
const EPOCH: u64 = 10_000_000_000;

fn end(tick: u64) -> u64 {
    EPOCH + tick * TICK_NS
}

/// The 19-column event header before #148, written out here.
const HEADER19: &str = "event_seq,input,down,sdl_ts_ns,apply_tick,apply_tick_end_sdl_ns,\
prev_tick_end_sdl_ns,drain_sdl_ns,prev_drain_sdl_ns,dropped_ticks_at_apply,stall,move_tick,\
frame,frame_snap_tick,present_ns,frames_to_photon,received_sdl_ns,first_eligible_tick,\
buffer_deferred";

/// Number of stub flippers.
const N: usize = 3;

/// A stub step that publishes `N` flippers whose coil flag and angle are
/// scripted per tick (precomputed tables; no allocation in `step_1ms`).
struct Scripted {
    coil: Vec<[bool; N]>,
    angle: Vec<[f32; N]>,
}

impl SimStep for Scripted {
    fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        *out = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
        let k = tick as usize;
        let coil = self.coil.get(k).copied().unwrap_or([false; N]);
        let angle = self.angle.get(k).copied().unwrap_or([0.0; N]);
        for i in 0..N {
            out.push_flipper(FlipperState {
                id: FlipperId(i as u16),
                angle_rad: angle[i],
                coil_energised: coil[i],
                ..FlipperState::default()
            });
        }
    }
}

/// A test scenario: inputs fed in given ticks, and per-flipper tick ranges
/// (inclusive start, exclusive end) in which the coil is on or the bat is
/// raised (0.5 rad).
#[derive(Default)]
struct Scenario {
    events: Vec<(u64, CabinetInput, bool)>,
    coil: Vec<(usize, u64, u64)>,
    raised: Vec<(usize, u64, u64)>,
    ticks: u64,
}

/// LeftFlipper -> 0, RightFlipper -> 1, LeftUpper -> 0 and 2; `Start` is
/// not bound to a flipper.
fn bindings() -> FlipperBindings {
    let mut b = FlipperBindings::new();
    b.bind(CabinetInput::LeftFlipper, 0);
    b.bind(CabinetInput::RightFlipper, 1);
    b.bind(CabinetInput::LeftUpper, 0);
    b.bind(CabinetInput::LeftUpper, 2);
    b
}

struct Out {
    collected: CollectedTrace,
    csv: String,
}

fn run(s: &Scenario) -> Out {
    let len = s.ticks as usize + 2;
    let mut coil = vec![[false; N]; len];
    let mut angle = vec![[0.0f32; N]; len];
    for &(f, a, b) in &s.coil {
        for t in a..b.min(len as u64) {
            coil[t as usize][f] = true;
        }
    }
    for &(f, a, b) in &s.raised {
        for t in a..b.min(len as u64) {
            angle[t as usize][f] = 0.5;
        }
    }
    let (mut input, rx) = channel::<InputEvent>(4096);
    let (w, _reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut sim = SimLoop::new(Scripted { coil, angle }, rx, w);
    let (collector, writer, _fw): (TraceCollector, _, _) =
        latency_trace_with_capacity(bindings(), now, 8192, 16);
    sim.set_epoch_ns(EPOCH);
    sim.set_latency_trace(writer);
    for tick in 1..=s.ticks {
        for &(t, i, down) in &s.events {
            if t == tick {
                input
                    .push(InputEvent::button(end(tick) - 500_000, i, down))
                    .unwrap();
            }
        }
        set_now(end(tick) - 100_000);
        sim.run_ticks(1);
    }
    let collected = collector.collect(end(s.ticks) + 100_000);
    let csv = collected.to_csv();
    Out { collected, csv }
}

/// The event table read by header name.
struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn parse(csv: &str) -> Table {
        let mut lines = csv.lines();
        let header = lines
            .next()
            .unwrap()
            .split(',')
            .map(str::to_owned)
            .collect();
        let rows = lines
            .take_while(|l| !l.is_empty())
            .map(|l| l.split(',').map(str::to_owned).collect())
            .collect();
        Table { header, rows }
    }

    fn col(&self, name: &str) -> usize {
        self.header
            .iter()
            .position(|h| h == name)
            .unwrap_or_else(|| panic!("no column {name} in {:?}", self.header))
    }

    fn get(&self, row: usize, name: &str) -> &str {
        &self.rows[row][self.col(name)]
    }

    fn opt(&self, row: usize, name: &str) -> Option<u64> {
        let v = self.get(row, name);
        (!v.is_empty()).then(|| v.parse().unwrap_or_else(|_| panic!("{name}={v}")))
    }

    fn coil(&self, row: usize) -> Option<u64> {
        self.opt(row, "coil_tick")
    }

    fn moved(&self, row: usize) -> Option<u64> {
        self.opt(row, "move_tick")
    }

    fn apply(&self, row: usize) -> u64 {
        self.opt(row, "apply_tick").unwrap()
    }

    fn down(&self, row: usize) -> bool {
        self.get(row, "down") == "1"
    }
}

fn table(s: &Scenario) -> (Out, Table) {
    let out = run(s);
    let t = Table::parse(&out.csv);
    for (i, r) in t.rows.iter().enumerate() {
        assert_eq!(r.len(), 20, "row {i}: {r:?}");
    }
    // The collected rows carry the same value as the CSV.
    assert_eq!(out.collected.rows.len(), t.rows.len());
    for (i, r) in out.collected.rows.iter().enumerate() {
        assert_eq!(r.coil_tick, t.coil(i), "row {i}");
        assert_eq!(r.move_tick, t.moved(i), "row {i}");
    }
    (out, t)
}

fn left(t: u64, down: bool) -> (u64, CabinetInput, bool) {
    (t, CabinetInput::LeftFlipper, down)
}

/// REQ-LAT-003: `coil_tick` is the 20th and last column; the first 19 names
/// are the previous header.
#[test]
fn req_lat_003_coil_tick_is_the_appended_last_column() {
    let (out, t) = table(&Scenario {
        events: vec![left(5, true)],
        coil: vec![(0, 5, 100)],
        ticks: 20,
        ..Scenario::default()
    });
    assert_eq!(t.header.len(), 20);
    assert_eq!(t.col("coil_tick"), 19);
    assert_eq!(t.header.last().map(String::as_str), Some("coil_tick"));
    assert_eq!(t.header[..19].join(","), HEADER19);
    let header_line = out.csv.lines().next().unwrap();
    assert!(header_line.starts_with(HEADER19), "{header_line}");
}

/// REQ-LAT-005: coil energised in the applying tick gives
/// `coil_tick == apply_tick`, and `move_tick` keeps its meaning.
#[test]
fn req_lat_005_coil_in_applying_tick() {
    let (_, t) = table(&Scenario {
        events: vec![left(10, true)],
        coil: vec![(0, 10, 200)],
        raised: vec![(0, 12, 200)],
        ticks: 40,
    });
    assert_eq!(t.rows.len(), 1);
    assert!(t.down(0));
    assert_eq!(t.get(0, "input"), "left_flipper");
    assert_eq!(t.apply(0), 10);
    assert_eq!(t.coil(0), Some(10));
    assert_eq!(t.moved(0), Some(12));
}

/// REQ-LAT-005: coil 3 ticks after the applying tick and the bat 4 ticks
/// after the coil give `apply + 3` and `apply + 7`.
#[test]
fn req_lat_005_late_coil_and_later_move_give_both_values() {
    let (_, t) = table(&Scenario {
        events: vec![left(10, true)],
        coil: vec![(0, 13, 200)],
        raised: vec![(0, 17, 200)],
        ticks: 40,
    });
    assert_eq!(t.apply(0), 10);
    assert_eq!(t.coil(0), Some(13));
    assert_eq!(t.moved(0), Some(17));
}

/// REQ-LAT-005: a coil with no bat move still records `coil_tick`; the
/// move is empty.
#[test]
fn req_lat_005_coil_without_move_is_recorded() {
    let (_, t) = table(&Scenario {
        events: vec![left(10, true)],
        coil: vec![(0, 11, 200)],
        ticks: 60,
        ..Scenario::default()
    });
    assert_eq!(t.coil(0), Some(11));
    assert_eq!(t.moved(0), None);
}

/// REQ-LAT-005: no coil within the watch gives an empty field even when the
/// bat moves; a coil of an unbound flipper (2 is not bound to left_flipper)
/// is not attributed.
#[test]
fn req_lat_005_no_coil_gives_empty_field() {
    let (_, t) = table(&Scenario {
        events: vec![left(10, true)],
        coil: vec![(1, 10, 200), (2, 10, 200)],
        raised: vec![(0, 12, 200)],
        ticks: 60,
    });
    assert_eq!(t.moved(0), Some(12));
    assert_eq!(t.coil(0), None);
}

/// REQ-LAT-005: release rows and a press of an input not bound to a
/// flipper have an empty `coil_tick`, even while coils are on.
#[test]
fn req_lat_005_release_and_unbound_rows_are_empty() {
    let (_, t) = table(&Scenario {
        events: vec![
            left(10, true),
            (12, CabinetInput::Start, true),
            left(20, false),
            (22, CabinetInput::Start, false),
        ],
        coil: vec![(0, 0, 100), (1, 0, 100), (2, 0, 100)],
        ticks: 40,
        ..Scenario::default()
    });
    assert_eq!(t.rows.len(), 4);
    assert_eq!(t.coil(0), Some(10), "the left press");
    for i in 1..4 {
        assert_eq!(t.coil(i), None, "row {i}: {:?}", t.rows[i]);
    }
    assert!(t.down(1) && !t.down(2) && !t.down(3));
}

/// REQ-LAT-005: the watch ends at the release, the release tick included:
/// a flag first set in the release tick is attributed, one first set after
/// it is not.
#[test]
fn req_lat_005_watch_ends_at_release_inclusive() {
    let in_release = table(&Scenario {
        events: vec![left(10, true), left(20, false)],
        coil: vec![(0, 20, 21)],
        ticks: 40,
        ..Scenario::default()
    })
    .1;
    assert_eq!(in_release.coil(0), Some(20));
    assert_eq!(in_release.coil(1), None, "the release row");

    let after = table(&Scenario {
        events: vec![left(10, true), left(20, false)],
        coil: vec![(0, 21, 40)],
        ticks: 40,
        ..Scenario::default()
    })
    .1;
    assert_eq!(after.coil(0), None);
    assert_eq!(after.coil(1), None);
}

/// REQ-LAT-005: without a release the watch ends `MOVE_TIMEOUT_TICKS` after
/// the applying tick: a coil well inside is attributed, one well beyond is
/// not.
#[test]
fn req_lat_005_watch_times_out() {
    let inside = MOVE_TIMEOUT_TICKS - 1000;
    let beyond = MOVE_TIMEOUT_TICKS + 1000;
    let (_, t) = table(&Scenario {
        events: vec![left(10, true), (10, CabinetInput::RightFlipper, true)],
        coil: vec![
            (0, 10 + inside, 10 + inside + 5),
            (1, 10 + beyond, 10 + beyond + 5),
        ],
        ticks: 10 + beyond + 10,
        ..Scenario::default()
    });
    let left_row = (0..2)
        .find(|&i| t.get(i, "input") == "left_flipper")
        .unwrap();
    let right_row = 1 - left_row;
    assert_eq!(t.coil(left_row), Some(10 + inside));
    assert_eq!(t.coil(right_row), None);
}

/// REQ-LAT-005: a second press gets its own `coil_tick`, not the first's.
#[test]
fn req_lat_005_second_press_has_its_own_coil_tick() {
    let (_, t) = table(&Scenario {
        events: vec![
            left(10, true),
            left(15, false),
            left(30, true),
            left(45, false),
        ],
        coil: vec![(0, 10, 15), (0, 33, 45)],
        ticks: 60,
        ..Scenario::default()
    });
    assert_eq!(t.rows.len(), 4);
    assert_eq!(t.coil(0), Some(10));
    assert_eq!(t.apply(2), 30);
    assert_eq!(t.coil(2), Some(33));
}

/// REQ-LAT-005: presses of different inputs bound to different flippers are
/// independent.
#[test]
fn req_lat_005_presses_of_different_flippers_are_independent() {
    let (_, t) = table(&Scenario {
        events: vec![left(10, true), (12, CabinetInput::RightFlipper, true)],
        coil: vec![(0, 11, 60), (1, 16, 60)],
        raised: vec![(0, 14, 60), (1, 19, 60)],
        ticks: 60,
    });
    let l = (0..2)
        .find(|&i| t.get(i, "input") == "left_flipper")
        .unwrap();
    let r = (0..2)
        .find(|&i| t.get(i, "input") == "right_flipper")
        .unwrap();
    assert_eq!((t.coil(l), t.moved(l)), (Some(11), Some(14)));
    assert_eq!((t.coil(r), t.moved(r)), (Some(16), Some(19)));
}

/// REQ-LAT-005: a bound flipper already energised before the press (by the
/// other press, still held) gives the applying tick.
#[test]
fn req_lat_005_already_energised_flipper_gives_applying_tick() {
    let (_, t) = table(&Scenario {
        events: vec![left(10, true), (25, CabinetInput::LeftUpper, true)],
        coil: vec![(0, 10, 100)],
        ticks: 60,
        ..Scenario::default()
    });
    let up = (0..2).find(|&i| t.get(i, "input") == "left_upper").unwrap();
    assert_eq!(t.apply(up), 25);
    assert_eq!(t.coil(up), Some(25));
}

/// REQ-LAT-005: any of the press's bound flippers counts (left_upper is
/// bound to 0 and 2; only 2 is energised).
#[test]
fn req_lat_005_any_bound_flipper_counts() {
    let (_, t) = table(&Scenario {
        events: vec![(10, CabinetInput::LeftUpper, true)],
        coil: vec![(2, 12, 30)],
        ticks: 40,
        ..Scenario::default()
    });
    assert_eq!(t.coil(0), Some(12));
}

/// A scenario with presses and releases of several inputs.
fn mixed() -> Scenario {
    Scenario {
        events: vec![
            left(5, true),
            (6, CabinetInput::Start, true),
            (7, CabinetInput::RightFlipper, true),
            left(9, false),
            (11, CabinetInput::Start, false),
            (14, CabinetInput::RightFlipper, false),
        ],
        coil: vec![(0, 5, 9), (1, 8, 14)],
        raised: vec![(0, 6, 9), (1, 10, 14)],
        ticks: 20,
    }
}

/// REQ-LAT-003: every event row has 20 fields; `parse(to_csv())` round
/// trips; rows of 19 or 21 fields are rejected.
#[test]
fn req_lat_003_rows_have_20_fields_round_trip_and_width_is_strict() {
    let out = run(&mixed());
    let lines: Vec<&str> = out
        .csv
        .lines()
        .skip(1)
        .take_while(|l| !l.is_empty())
        .collect();
    assert_eq!(lines.len(), 6);
    for l in &lines {
        assert_eq!(l.split(',').count(), 20, "{l}");
    }
    let parsed = CollectedTrace::parse(&out.csv).expect("round trip");
    assert_eq!(parsed.rows, out.collected.rows);
    assert_eq!(parsed.to_csv(), out.csv);
    assert!(parsed.rows.iter().any(|r| r.coil_tick.is_some()));

    let short = &lines[0][..lines[0].rfind(',').unwrap()];
    assert!(
        CollectedTrace::parse(&out.csv.replacen(lines[0], short, 1)).is_err(),
        "19 fields"
    );
    let long = format!("{},7", lines[0]);
    assert!(
        CollectedTrace::parse(&out.csv.replacen(lines[0], &long, 1)).is_err(),
        "21 fields"
    );
}

/// REQ-LAT-003: the trailer keeps exactly the four counters.
#[test]
fn req_lat_003_trailer_keeps_exactly_four_counters() {
    let out = run(&mixed());
    let trailer: Vec<&str> = out
        .csv
        .lines()
        .filter(|l| l.starts_with("# overflows:"))
        .collect();
    assert_eq!(trailer.len(), 1);
    let keys: Vec<&str> = trailer[0]["# overflows:".len()..]
        .split_whitespace()
        .map(|kv| kv.split('=').next().unwrap())
        .collect();
    assert_eq!(keys, ["input", "move", "frame", "pending"]);
}

/// REQ-LAT-005: a trace of 120 presses has a coil record for each.
#[test]
fn req_lat_005_coil_recorded_for_every_press_of_a_long_trace() {
    let mut s = Scenario {
        ticks: 120 * 20 + 20,
        ..Scenario::default()
    };
    for i in 0..120u64 {
        let (input, f) = if i.is_multiple_of(2) {
            (CabinetInput::LeftFlipper, 0)
        } else {
            (CabinetInput::RightFlipper, 1)
        };
        let t = 10 + i * 20;
        s.events.push((t, input, true));
        s.events.push((t + 10, input, false));
        let c = t + i % 4;
        s.coil.push((f, c, t + 10));
        s.raised.push((f, c + 2, t + 10));
    }
    let (_, t) = table(&s);
    let presses: Vec<usize> = (0..t.rows.len()).filter(|&i| t.down(i)).collect();
    assert_eq!(presses.len(), 120);
    for (k, &i) in presses.iter().enumerate() {
        let apply = t.apply(i);
        assert_eq!(t.coil(i), Some(apply + k as u64 % 4), "press {k}");
        assert_eq!(t.moved(i), Some(apply + k as u64 % 4 + 2), "press {k}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        rng_seed: RngSeed::Fixed(0x062_0003),
        ..ProptestConfig::default()
    })]

    /// R11: `CollectedTrace::parse` never panics on arbitrary text, on a real
    /// 20-column trace with junk inserted, or on its truncations.
    #[test]
    fn req_lat_003_parse_survives_random_bytes_and_truncation(
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
        cut in 0usize..2000,
        junk in ".{0,16}",
    ) {
        let _ = CollectedTrace::parse(&String::from_utf8_lossy(&bytes));
        let csv = run(&mixed()).csv;
        let at = csv.char_indices().map(|(i, _)| i).nth(cut).unwrap_or(csv.len());
        let _ = CollectedTrace::parse(&csv[..at]);
        let mut m = csv.clone();
        m.insert_str(at, &junk);
        let _ = CollectedTrace::parse(&m);
    }
}
