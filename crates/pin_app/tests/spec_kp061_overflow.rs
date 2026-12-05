//! KP-061 (#147), REQ-LAT-003 (SPEC §7.5) and REQ-LAT-004 (SPEC §7): the
//! trace `SimLoop` records carries the receipt stamp, the first eligible
//! tick and the buffer-deferred flag, at the per-tick input buffer limit
//! (256 events) with one tick of overflow and with a multi-tick backlog.
//! Fake clock, simulated time only.

#[path = "windowed/verdict.rs"]
#[allow(dead_code)]
mod verdict;

use pin_app::orchestrator::SimLoop;
use pin_app::orchestrator::trace::{CollectedTrace, FlipperBindings, latency_trace_with_capacity};
use pin_core::spsc::{SpscProducer, channel};
use pin_core::{CabinetInput, FrameStateSnapshot, InputEvent, SimStep, TICK_NS, TripleBuffer};
use proptest::prelude::*;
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

/// A step that does nothing but publish its tick.
struct Idle;

impl SimStep for Idle {
    fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        *out = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
    }
}

struct Rig {
    sim: SimLoop<Idle>,
    input: SpscProducer<InputEvent>,
    stamps: Option<SpscProducer<u64>>,
    collector: pin_app::orchestrator::trace::TraceCollector,
}

impl Rig {
    fn new(with_stamps: bool) -> Self {
        let (input, rx) = channel::<InputEvent>(2048);
        let (w, _reader) = TripleBuffer::new(FrameStateSnapshot::default());
        let mut sim = SimLoop::new(Idle, rx, w);
        let (collector, mut writer, _fw) =
            latency_trace_with_capacity(FlipperBindings::new(), now, 4096, 16);
        let stamps = if with_stamps {
            let (stx, srx) = channel::<u64>(2048);
            writer.set_receipt_stamps(srx);
            Some(stx)
        } else {
            None
        };
        sim.set_epoch_ns(EPOCH);
        sim.set_latency_trace(writer);
        Self {
            sim,
            input,
            stamps,
            collector,
        }
    }

    /// Pushes the stamp, then the event (the lockstep order).
    fn push(&mut self, ts: u64, stamp: u64, down: bool) {
        if let Some(s) = self.stamps.as_mut() {
            s.push(stamp).unwrap();
        }
        self.input
            .push(InputEvent::button(ts, CabinetInput::LeftFlipper, down))
            .unwrap();
    }

    /// Runs one tick that starts at fake-clock time `drain`.
    fn tick(&mut self, drain: u64) {
        set_now(drain);
        self.sim.run_ticks(1);
    }

    fn finish(self, run_end: u64) -> (CollectedTrace, String) {
        let t = self.collector.collect(run_end);
        let csv = t.to_csv();
        (t, csv)
    }
}

fn rows(csv: &str) -> Vec<verdict::Row> {
    // The verdict's own parser (written independently of the app's).
    verdict::parse_trace(csv).expect("trace parses").rows
}

const STDERR: &str =
    "pin_app: 60000 sim ticks (0 dropped), 0 frames, input dropped 0, 0 haptic events\n";

/// Verdict over the text; returns it with `min_presses` 1.
fn verdict_of(csv: &str) -> verdict::Verdict {
    let p = verdict::Params {
        min_presses: 1,
        ..verdict::Params::default()
    };
    verdict::evaluate_text(csv, STDERR, &p).expect("evaluates")
}

fn first_eligible_failures(v: &verdict::Verdict) -> Vec<&String> {
    v.a.failures
        .iter()
        .filter(|f| f.contains("first eligible tick"))
        .collect()
}

/// REQ-LAT-004: an in-ring event is delivered in its first eligible tick.
#[test]
fn req_lat_004_in_ring_event_applies_in_first_eligible_tick() {
    let mut r = Rig::new(true);
    r.push(end(1) - 500_000, end(1) - 700_000, true);
    r.tick(end(1) - 250_000);
    let (_, csv) = r.finish(end(1) + 5 * TICK_NS);
    let rows = rows(&csv);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].apply_tick, 1);
    assert_eq!(rows[0].first_eligible_tick, 1);
    assert_eq!(rows[0].received_sdl_ns, end(1) - 700_000);
    assert!(!rows[0].buffer_deferred);
    let v = verdict_of(&csv);
    assert!(v.a.passed(), "{:?}", v.a.failures);
}

/// REQ-LAT-004: an event that reaches the ring after tick 2 drained is
/// applied in tick 3 and was not eligible at tick 2 (a late arrival).
#[test]
fn req_lat_004_late_arrival_is_first_eligible_in_next_tick() {
    let mut r = Rig::new(true);
    r.tick(end(1) - 100_000);
    r.tick(end(2) - 100_000); // drain_2 = end(2) - 100 us
    // Stamped before tick 2's end, received after tick 2's drain.
    let (ts, stamp) = (end(2) - 200_000, end(2) - 50_000);
    r.push(ts, stamp, true);
    r.tick(end(3) - 100_000);
    for k in 4..=6 {
        r.tick(end(k) - 100_000);
    }
    let (_, csv) = r.finish(end(6) + 100_000);
    let rows = rows(&csv);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].apply_tick, 3);
    assert_eq!(rows[0].first_eligible_tick, 3);
    assert_eq!(rows[0].received_sdl_ns, stamp);
    assert!(!rows[0].buffer_deferred);
    let v = verdict_of(&csv);
    assert!(first_eligible_failures(&v).is_empty(), "{:?}", v.a.failures);
    assert!(v.a.passed(), "{:?}", v.a.failures);
}

/// REQ-LAT-004: a future event (stamped in tick 5) is not applied earlier;
/// the end-of-tick condition keeps ticks 1 to 4 ineligible.
#[test]
fn req_lat_004_future_event_is_eligible_only_in_its_own_tick() {
    let mut r = Rig::new(true);
    let ts = end(4) + 500_000; // inside tick 5
    r.push(ts, EPOCH + 10_000, true);
    for k in 1..=8 {
        r.tick(end(k) - 100_000);
    }
    let (_, csv) = r.finish(end(8) + 100_000);
    let rows = rows(&csv);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].apply_tick, 5);
    assert_eq!(rows[0].first_eligible_tick, 5);
    assert!(!rows[0].buffer_deferred);
    let v = verdict_of(&csv);
    assert!(v.a.passed(), "{:?}", v.a.failures);
}

/// Pushes `n` alternating press/release events, all stamped inside tick 1
/// and received before its drain.
fn push_backlog(r: &mut Rig, n: u64) -> Vec<u64> {
    let mut stamps = Vec::new();
    for i in 0..n {
        let ts = EPOCH + 100_000 + (i % 800) * 1000 + i / 800; // <= end(1)
        let stamp = EPOCH + 50_000 + i % 40_000;
        assert!(ts <= end(1));
        r.push(ts, stamp, i % 2 == 0);
        stamps.push(stamp);
    }
    stamps
}

/// REQ-LAT-003 / REQ-LAT-004: one tick of overflow (256 + 10 events, all
/// eligible in tick 1): 256 rows in tick 1, 10 deferred rows in tick 2.
#[test]
fn req_lat_004_one_tick_of_buffer_overflow() {
    let mut r = Rig::new(true);
    let stamps = push_backlog(&mut r, 266);
    r.tick(end(1) - 100_000);
    r.tick(end(2) - 100_000);
    r.tick(end(3) - 100_000);
    let (collected, csv) = r.finish(end(3) + 100_000);
    let rows = rows(&csv);
    assert_eq!(rows.len(), 266);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.received_sdl_ns, stamps[i], "row {i} stamp");
        if i < 256 {
            assert_eq!(
                (row.apply_tick, row.first_eligible_tick, row.buffer_deferred),
                (1, 1, false),
                "row {i}"
            );
        } else {
            assert_eq!(
                (row.apply_tick, row.first_eligible_tick, row.buffer_deferred),
                (2, 1, true),
                "row {i}"
            );
        }
    }
    // Round trip through the app's own parser keeps every value.
    assert_eq!(CollectedTrace::parse(&csv).unwrap().rows, collected.rows);
    let v = verdict_of(&csv);
    assert!(first_eligible_failures(&v).is_empty(), "{:?}", v.a.failures);
    let deferred_presses = rows.iter().filter(|r| r.down && r.buffer_deferred).count();
    assert_eq!(deferred_presses, 5);
    assert_eq!(v.summary.buffer_deferred_presses, deferred_presses);
    assert!(v.a.passed(), "{:?}", v.a.failures);
    assert!(v.a.info.contains("buffer-deferred"), "{}", v.a.info);
}

/// REQ-LAT-003 / REQ-LAT-004: a multi-tick backlog (600 events: 256 / 256 /
/// 88 over ticks 1 to 3) and a 1,024-event one (256 per tick over ticks 1 to
/// 4, the last deferred three ticks).
#[test]
fn req_lat_004_multi_tick_backlog() {
    for (n, per_tick) in [(600u64, vec![256usize, 256, 88]), (1024, vec![256; 4])] {
        let mut r = Rig::new(true);
        push_backlog(&mut r, n);
        for k in 1..=(per_tick.len() as u64 + 1) {
            r.tick(end(k) - 100_000);
        }
        let (collected, csv) = r.finish(end(per_tick.len() as u64 + 1) + 100_000);
        let rows = rows(&csv);
        assert_eq!(rows.len() as u64, n);
        let mut at = 0;
        for (k, count) in per_tick.iter().enumerate() {
            let tick = k as u64 + 1;
            for row in &rows[at..at + count] {
                assert_eq!(row.apply_tick, tick, "n {n}");
                assert_eq!(row.first_eligible_tick, 1, "n {n}");
                assert_eq!(row.buffer_deferred, tick > 1, "n {n} tick {tick}");
            }
            at += count;
        }
        if n == 1024 {
            let last = &rows[1023];
            assert_eq!(last.apply_tick - last.first_eligible_tick, 3);
        }
        assert_eq!(CollectedTrace::parse(&csv).unwrap().rows, collected.rows);
        let v = verdict_of(&csv);
        assert!(
            first_eligible_failures(&v).is_empty(),
            "n {n}: {:?}",
            v.a.failures
        );
        let deferred = rows.iter().filter(|r| r.down && r.buffer_deferred).count();
        assert!(deferred > 0);
        assert_eq!(v.summary.buffer_deferred_presses, deferred, "n {n}");
    }
}

/// REQ-LAT-004: an event stamped inside a stall uses the true per-tick
/// drain for its first eligible tick, not the stall window.
#[test]
fn req_lat_004_stall_uses_the_true_per_tick_drain() {
    let mut r = Rig::new(true);
    r.tick(EPOCH + 1_000_000);
    r.tick(EPOCH + 2_000_000);
    // Stamped after tick 3's end, inside the stall that tick 3 starts 10 ms late.
    let ts = end(3) + 500_000;
    r.push(ts, EPOCH + 2_200_000, true);
    r.tick(EPOCH + 12_000_000); // tick 3, the stall's end
    r.tick(EPOCH + 12_000_000); // tick 4, same catch-up batch
    r.tick(EPOCH + 12_000_000);
    r.tick(EPOCH + 12_000_000);
    let (_, csv) = r.finish(end(6) + 100_000);
    let rows = rows(&csv);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].stall, "the event lies in the stall");
    assert_eq!(rows[0].apply_tick, 4);
    assert!(rows[0].first_eligible_tick <= rows[0].apply_tick);
    assert_eq!(rows[0].first_eligible_tick, 4);
    assert!(!rows[0].buffer_deferred);
    let v = verdict_of(&csv);
    assert!(first_eligible_failures(&v).is_empty(), "{:?}", v.a.failures);
}

/// REQ-LAT-003: without a stamp source `received_sdl_ns == sdl_ts_ns`, and
/// the CSV has 20 fields per row (19 before `coil_tick`, #148).
#[test]
fn req_lat_003_no_stamp_source_defaults_received_to_timestamp() {
    let mut r = Rig::new(false);
    for i in 0..20u64 {
        r.push(EPOCH + 10_000 + i * 20_000, 0, i % 2 == 0);
    }
    r.tick(end(1) - 100_000);
    r.tick(end(2) - 100_000);
    let (_, csv) = r.finish(end(2) + 100_000);
    for line in event_lines(&csv) {
        assert_eq!(line.split(',').count(), 20, "{line}");
    }
    let rows = rows(&csv);
    assert_eq!(rows.len(), 20);
    for row in &rows {
        assert_eq!(row.received_sdl_ns, row.sdl_ts_ns);
    }
}

fn event_lines(csv: &str) -> Vec<&str> {
    csv.lines().skip(1).take_while(|l| !l.is_empty()).collect()
}

/// REQ-LAT-003: the CSV header, row width, round trip and trailer.
#[test]
fn req_lat_003_csv_header_rows_round_trip_and_trailer() {
    let mut r = Rig::new(true);
    push_backlog(&mut r, 300);
    r.tick(end(1) - 100_000);
    r.tick(end(2) - 100_000);
    let (collected, csv) = r.finish(end(2) + 7);
    let header = csv.lines().next().unwrap();
    assert!(
        header.ends_with(
            ",frames_to_photon,received_sdl_ns,first_eligible_tick,buffer_deferred,coil_tick"
        ),
        "{header}"
    );
    assert_eq!(header.split(',').count(), 20);
    let lines = event_lines(&csv);
    assert_eq!(lines.len(), 300);
    for line in &lines {
        assert_eq!(line.split(',').count(), 20, "{line}");
    }
    let parsed = CollectedTrace::parse(&csv).unwrap();
    assert_eq!(parsed.rows, collected.rows);
    assert_eq!(parsed.to_csv(), csv);
    assert!(
        csv.lines()
            .any(|l| l == "# overflows: input=0 move=0 frame=0 pending=0")
    );
    assert!(
        csv.lines()
            .any(|l| l == format!("# run_end_ns={}", end(2) + 7))
    );
    // A row with 19 fields (one short) is rejected by the app's parser.
    let bad = csv.replacen(
        &lines[0].to_owned(),
        &lines[0][..lines[0].rfind(',').unwrap()],
        1,
    );
    assert!(CollectedTrace::parse(&bad).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// R11: `CollectedTrace::parse` never panics on arbitrary text or on a
    /// real trace with a byte-range replaced.
    #[test]
    fn req_lat_003_collected_parse_survives_random_input(
        s in ".{0,200}",
        cut in 0usize..400,
        junk in ".{0,12}",
    ) {
        let _ = CollectedTrace::parse(&s);
        let mut r = Rig::new(true);
        r.push(EPOCH + 10_000, EPOCH + 5_000, true);
        r.tick(end(1) - 100_000);
        let (_, csv) = r.finish(end(1));
        let at = csv.char_indices().map(|(i, _)| i).nth(cut).unwrap_or(csv.len());
        let mut m = csv.clone();
        m.insert_str(at, &junk);
        let _ = CollectedTrace::parse(&m);
        let _ = CollectedTrace::parse(&csv[..at]);
    }
}

/// REQ-LAT-003: `EventForwarder` stamps each pushed event with the clock, in
/// order, one stamp per event; a forwarder without stamps returns `None`.
#[test]
fn req_lat_003_forwarder_stamps_each_event_in_order() {
    use pin_app::platform::EventForwarder;
    use sdl3::event::Event;
    use sdl3::keyboard::{Mod, Scancode};

    fn key(down: bool, ts: u64) -> Event {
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

    let (itx, mut irx) = channel::<InputEvent>(64);
    let (wtx, _wrx) = channel(4);
    let mut f = EventForwarder::new(itx, wtx);
    assert!(f.take_receipt_stamps().is_none(), "disabled: no stamp ring");
    f.enable_receipt_stamps(now);
    let mut stamps = f.take_receipt_stamps().expect("enabled: a stamp ring");
    for i in 0..10u64 {
        set_now(1_000 + i * 7);
        f.forward(&key(i % 2 == 0, 500 + i));
    }
    let mut got = Vec::new();
    while let Some(s) = stamps.pop() {
        got.push(s);
    }
    let mut events = 0;
    while irx.pop().is_some() {
        events += 1;
    }
    assert_eq!(events, 10);
    assert_eq!(got, (0..10u64).map(|i| 1_000 + i * 7).collect::<Vec<_>>());
}
