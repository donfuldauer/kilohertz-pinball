//! Unit tests of the web loop (D44; REQ-WEB-017, REQ-WEB-018,
//! REQ-WEB-019, REQ-LAT-004).

use super::*;
use pin_core::input::CabinetInput;
use proptest::prelude::*;

/// A stub step: records each tick's number and delivered events.
#[derive(Default)]
struct Rec {
    ticks: Vec<u64>,
    events: Vec<(u64, InputEvent)>,
}

impl SimStep for Rec {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        self.ticks.push(tick);
        self.events.extend(inputs.iter().map(|e| (tick, *e)));
        out.tick = tick;
    }
}

fn press(at: bool) -> InputEventKind {
    InputEventKind::Button {
        input: CabinetInput::LeftFlipper,
        pressed: at,
    }
}

/// A clock that never advances (the guard never fires).
fn still() -> impl FnMut() -> f64 {
    || 0.0
}

/// REQ-WEB-017: ms → ns conversion and its refusals.
#[test]
fn ms_to_ns_values_and_refusals_req_web_017() {
    assert_eq!(ms_to_ns(0.0), Ok(0));
    assert_eq!(ms_to_ns(-0.0), Ok(0));
    assert_eq!(ms_to_ns(1.0), Ok(1_000_000));
    assert_eq!(ms_to_ns(1234.5), Ok(1_234_500_000));
    assert_eq!(ms_to_ns(0.000_000_4), Ok(0));
    assert_eq!(ms_to_ns(0.000_000_6), Ok(1));
    assert_eq!(ms_to_ns(1e300), Ok(u64::MAX));
    assert_eq!(ms_to_ns(f64::MAX), Ok(u64::MAX));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, -1e-300] {
        assert_eq!(ms_to_ns(bad), Err(FrameError::BadTimestamp), "{bad}");
    }
}

/// REQ-WEB-017 (tick API, S9 C9): the f64 tick count rule.
#[test]
fn validate_tick_count_rule_req_web_017() {
    assert_eq!(validate_tick_count(0.0), Ok(0));
    assert_eq!(validate_tick_count(-0.0), Ok(0));
    assert_eq!(validate_tick_count(1.0), Ok(1));
    assert_eq!(validate_tick_count(10_000.0), Ok(10_000));
    for bad in [
        -1.0,
        -0.5,
        0.5,
        10_001.0,
        4_294_967_295.0,
        4_294_967_296.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
    ] {
        assert_eq!(
            validate_tick_count(bad),
            Err(FrameError::BadTickCount),
            "{bad}"
        );
    }
}

/// Error texts and the too-slow message (REQ-WEB-018).
#[test]
fn error_texts_and_message_req_web_018() {
    assert_eq!(FrameError::BadTimestamp.to_string(), "bad timestamp");
    assert_eq!(FrameError::BadTickCount.to_string(), "bad tick count");
    assert_eq!(FrameError::InputQueueFull.to_string(), "input queue full");
    assert!(rules_too_slow_message().contains("rules too slow"));
    assert_eq!(rules_too_slow_message(), RULES_TOO_SLOW_MESSAGE);
    let l = FrameLoop::new(0.0).unwrap();
    assert!(format!("{l:?}").contains("FrameLoop"));
}

/// D44: the constants of the web loop.
#[test]
fn constants_d44() {
    assert_eq!(MAX_TICKS_PER_FRAME, 50);
    assert_eq!(MAX_TICKS_PER_CALL, 10_000);
    assert_eq!(FRAME_GUARD_MS, 8.0);
    assert_eq!(THROTTLE_LIMIT_MS, 2000.0);
    assert_eq!(INPUT_QUEUE_CAPACITY, 1024);
    assert_eq!(MAX_INPUTS_PER_TICK, 256);
}

/// REQ-WEB-017: `new` refuses an invalid start and sets the epoch.
#[test]
fn new_sets_epoch_req_web_017() {
    assert_eq!(
        FrameLoop::new(f64::NAN).unwrap_err(),
        FrameError::BadTimestamp
    );
    assert_eq!(FrameLoop::new(-1.0).unwrap_err(), FrameError::BadTimestamp);
    let l = FrameLoop::new(1234.5).unwrap();
    assert_eq!(l.epoch_ns(), 1_234_500_000);
    assert_eq!(l.tick(), 0);
    assert!(l.visible());
    assert!(!l.too_slow());
    assert_eq!(l.queued_inputs(), 0);
    assert_eq!(l.snapshot().tick, 0);
}

/// REQ-WEB-017: due counts 49, 50, 51, 120, 10 000 run 49, 50, 50, 50, 50
/// and drop 0, 0, 1, 70, 9 950; the epoch moves by exactly the drop.
#[test]
fn fifty_tick_cap_req_web_017() {
    for (due, run, drop) in [
        (49u64, 49u32, 0u64),
        (50, 50, 0),
        (51, 50, 1),
        (120, 50, 70),
        (10_000, 50, 9_950),
    ] {
        let mut l = FrameLoop::new(100.0).unwrap();
        let mut s = Rec::default();
        let r = l.frame(&mut s, 100.0 + due as f64, &mut still()).unwrap();
        assert_eq!((r.ticks_run, r.dropped), (run, drop), "due {due}");
        assert!(!r.guard_stopped && r.owed == 0 && !r.paused);
        assert_eq!(l.tick(), u64::from(run));
        assert_eq!(l.dropped_total(), drop);
        assert_eq!(l.epoch_ns(), 100 * TICK_NS + drop * TICK_NS);
        assert_eq!(s.ticks, (1..=u64::from(run)).collect::<Vec<_>>());
        // The next frame 16 ms later has exactly 16 due ticks.
        let r = l
            .frame(&mut s, 100.0 + due as f64 + 16.0, &mut still())
            .unwrap();
        assert_eq!((r.ticks_run, r.dropped), (16, 0), "after due {due}");
        assert_eq!(l.dropped_total(), drop, "accumulated");
    }
    // dropped_total accumulates over frames.
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Rec::default();
    l.frame(&mut s, 60.0, &mut still()).unwrap();
    l.frame(&mut s, 180.0, &mut still()).unwrap();
    assert_eq!(l.dropped_total(), 10 + 70);
    assert_eq!(l.tick(), 100);
}

/// REQ-WEB-017: a timestamp at or before the last tick's end, or running
/// backwards, gives 0 due ticks; a sub-ms frame waits for the whole tick.
#[test]
fn zero_due_and_backwards_time_req_web_017() {
    let mut l = FrameLoop::new(10.0).unwrap();
    let mut s = Rec::default();
    let calls = std::cell::Cell::new(0);
    let mut c = || {
        calls.set(calls.get() + 1);
        0.0
    };
    assert_eq!(l.frame(&mut s, 10.9, &mut c).unwrap().ticks_run, 0);
    assert_eq!(l.frame(&mut s, 5.0, &mut c).unwrap().ticks_run, 0);
    assert_eq!(l.frame(&mut s, 0.0, &mut c).unwrap().ticks_run, 0);
    assert_eq!(calls.get(), 0, "no clock read without due ticks");
    assert_eq!(l.frame(&mut s, 11.0, &mut c).unwrap().ticks_run, 1);
    assert_eq!(l.frame(&mut s, 11.5, &mut c).unwrap().ticks_run, 0);
    assert_eq!(l.frame(&mut s, 3.0, &mut c).unwrap().ticks_run, 0);
    assert_eq!(calls.get(), 2, "t0 and one reading after the tick");
    assert_eq!(l.tick(), 1);
    assert_eq!(
        l.frame(&mut s, f64::NAN, &mut c),
        Err(FrameError::BadTimestamp)
    );
    assert_eq!(l.frame(&mut s, -1.0, &mut c), Err(FrameError::BadTimestamp));
    assert_eq!(l.tick(), 1);
}

/// REQ-WEB-017: hidden frames run nothing and drop nothing; hidden time
/// (1 s, 1 h) is not caught up or counted; the first frame 1 ms after
/// resume runs 1 tick; `set_visible` is idempotent and ignores bad times.
#[test]
fn pause_and_resume_req_web_017() {
    for hidden_ms in [1_000.0, 3_600_000.0] {
        let mut l = FrameLoop::new(0.0).unwrap();
        let mut s = Rec::default();
        l.frame(&mut s, 16.0, &mut still()).unwrap();
        l.set_visible(false, 20.0);
        assert!(!l.visible());
        let epoch = l.epoch_ns();
        l.set_visible(false, 500.0);
        assert_eq!(l.epoch_ns(), epoch, "hide while hidden changes nothing");
        let mut calls = 0;
        let r = l
            .frame(&mut s, 20.0 + hidden_ms, &mut || {
                calls += 1;
                0.0
            })
            .unwrap();
        assert!(r.paused);
        assert_eq!((r.ticks_run, r.dropped, calls), (0, 0, 0));
        assert_eq!(l.tick(), 16);
        let back = 20.0 + hidden_ms;
        l.set_visible(true, f64::NAN);
        assert!(!l.visible(), "an invalid time is ignored");
        l.set_visible(true, back);
        assert!(l.visible());
        assert_eq!(l.epoch_ns(), ms_to_ns(back).unwrap() - 16 * TICK_NS);
        let epoch = l.epoch_ns();
        l.set_visible(true, back + 100.0);
        assert_eq!(l.epoch_ns(), epoch, "show while visible changes nothing");
        assert_eq!(
            l.frame(&mut s, back + 0.5, &mut still()).unwrap().ticks_run,
            0
        );
        let r = l.frame(&mut s, back + 1.0, &mut still()).unwrap();
        assert_eq!((r.ticks_run, r.dropped), (1, 0));
        assert_eq!(l.dropped_total(), 0);
        assert_eq!(l.tick(), 17);
    }
}

/// REQ-WEB-017 / REQ-WEB-019: inputs queued while hidden are delivered by
/// the first tick after resume.
#[test]
fn inputs_queued_while_hidden_req_web_019() {
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Rec::default();
    l.frame(&mut s, 5.0, &mut still()).unwrap();
    l.set_visible(false, 5.2);
    l.push_input(400.0, press(true)).unwrap();
    l.push_input(900.0, press(false)).unwrap();
    l.set_visible(true, 1000.0);
    l.frame(&mut s, 1001.0, &mut still()).unwrap();
    assert_eq!(s.events.len(), 2);
    assert!(s.events.iter().all(|&(t, _)| t == 6));
    // Raw stamps below the epoch reach the step clamped to the tick clock.
    let epoch = l.epoch_ns();
    for (_, e) in &s.events {
        assert!(e.timestamp_ns <= 6 * TICK_NS);
    }
    assert_eq!(epoch, 1_000 * TICK_NS - 5 * TICK_NS);
    assert_eq!(l.inputs_delivered(), 2);
}

/// REQ-WEB-019 / REQ-LAT-004: an event stamped `t` with start `s` is
/// delivered in tick `max(1, ceil(t - s))`, re-stamped to `t - s`.
#[test]
fn input_tick_placement_req_lat_004() {
    for (start, t, want) in [
        (0.0, 0.0, 1u64),
        (0.0, 0.5, 1),
        (0.0, 1.0, 1),
        (0.0, 1.000_001, 2),
        (0.0, 7.25, 8),
        (1234.5, 1234.0, 1),
        (1234.5, 1240.5, 6),
        (1234.5, 1240.75, 7),
    ] {
        let mut l = FrameLoop::new(start).unwrap();
        let mut s = Rec::default();
        l.push_input(t, press(true)).unwrap();
        l.frame(&mut s, start + 20.0, &mut still()).unwrap();
        assert_eq!(s.events.len(), 1);
        let (tick, e) = s.events[0];
        assert_eq!(tick, want, "start {start} t {t}");
        let raw = ms_to_ns(t).unwrap();
        assert_eq!(e.timestamp_ns, raw.saturating_sub(ms_to_ns(start).unwrap()));
        assert!(e.timestamp_ns <= tick * TICK_NS);
    }
}

/// REQ-LAT-004: an event that reaches the queue after its tick ran is
/// applied by the next executed tick; after a drop, an event stamped in
/// dropped time is applied by the next executed tick.
#[test]
fn late_and_dropped_time_events_req_lat_004() {
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Rec::default();
    l.frame(&mut s, 10.0, &mut still()).unwrap();
    l.push_input(3.0, press(true)).unwrap();
    l.frame(&mut s, 12.0, &mut still()).unwrap();
    assert_eq!(s.events[0].0, 11);
    // 200 ms gap: 190 due, 140 dropped (epoch += 140 ms).
    l.push_input(100.0, press(false)).unwrap();
    let r = l.frame(&mut s, 212.0, &mut still()).unwrap();
    assert_eq!(r.dropped, 150);
    assert_eq!(
        s.events[1].0, 13,
        "stamped in dropped time: next executed tick"
    );
}

/// REQ-WEB-019: head-of-line arrival order, the 256-per-tick cap (the
/// excess stays queued) and the full queue.
#[test]
fn queue_order_cap_and_full_req_web_019() {
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Rec::default();
    // A late stamp first blocks an earlier one behind it (arrival order).
    l.push_input(5.0, press(true)).unwrap();
    l.push_input(1.0, press(false)).unwrap();
    l.frame(&mut s, 4.0, &mut still()).unwrap();
    assert!(s.events.is_empty());
    l.frame(&mut s, 5.0, &mut still()).unwrap();
    assert_eq!(s.events.len(), 2);
    assert_eq!(s.events[0].1.kind, press(true));
    assert_eq!(s.events[1].1.kind, press(false));
    // 300 events in one tick: 256 then 44.
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Rec::default();
    for _ in 0..300 {
        l.push_input(0.5, press(true)).unwrap();
    }
    l.frame(&mut s, 2.0, &mut still()).unwrap();
    let per_tick = |t: u64| s.events.iter().filter(|e| e.0 == t).count();
    assert_eq!((per_tick(1), per_tick(2)), (256, 44));
    // Full queue.
    let mut l = FrameLoop::new(0.0).unwrap();
    for i in 0..INPUT_QUEUE_CAPACITY {
        l.push_input(i as f64, press(true)).unwrap();
    }
    assert_eq!(
        l.push_input(1.0, press(true)),
        Err(FrameError::InputQueueFull)
    );
    assert_eq!(l.inputs_refused(), 1);
    assert_eq!(l.queued_inputs(), INPUT_QUEUE_CAPACITY);
    assert_eq!(
        l.push_input(f64::NAN, press(true)),
        Err(FrameError::BadTimestamp)
    );
    assert_eq!(
        l.push_input(-2.0, press(true)),
        Err(FrameError::BadTimestamp)
    );
    assert_eq!(
        l.push_input(f64::INFINITY, press(true)),
        Err(FrameError::BadTimestamp)
    );
    assert_eq!(l.inputs_refused(), 1);
    // The ring wraps.
    let mut s = Rec::default();
    l.run_ticks(&mut s, 600.0).unwrap();
    for i in 0..500 {
        l.push_input(600.0 + i as f64 / 1000.0, press(false))
            .unwrap();
    }
    l.run_ticks(&mut s, 2_000.0).unwrap();
    assert_eq!(l.queued_inputs(), 0);
    assert_eq!(l.inputs_delivered(), 1524);
}

/// The tick API: a refused call runs nothing and changes nothing.
#[test]
fn run_ticks_refusals_req_web_017() {
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Rec::default();
    for bad in [
        -1.0,
        -0.5,
        0.5,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        10_001.0,
        4_294_967_295.0,
    ] {
        assert_eq!(
            l.run_ticks(&mut s, bad),
            Err(FrameError::BadTickCount),
            "{bad}"
        );
    }
    assert!(s.ticks.is_empty());
    assert_eq!(l.tick(), 0);
    assert_eq!(l.run_ticks(&mut s, -0.0), Ok(0));
    assert_eq!(l.run_ticks(&mut s, 10_000.0), Ok(10_000));
    assert_eq!(l.tick(), 10_000);
    assert_eq!(s.ticks.len(), 10_000);
    assert_eq!(l.epoch_ns(), 0);
}

/// A clock advancing `step` ms per reading.
fn ticking(step: f64) -> impl FnMut() -> f64 {
    let mut t = 0.0;
    move || {
        let now = t;
        t += step;
        now
    }
}

/// REQ-WEB-018: the guard stops after the tick that reaches 8.0 ms, not
/// before; one tick always runs; owed ticks stay due and are capped again.
#[test]
fn frame_guard_algorithm_req_web_018() {
    // 2 ms per tick: readings 2, 4, 6, 8 → stops after the 4th tick.
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut s = Rec::default();
    let r = l.frame(&mut s, 30.0, &mut ticking(2.0)).unwrap();
    assert_eq!((r.ticks_run, r.owed, r.guard_stopped), (4, 26, true));
    assert_eq!(l.owed_total(), 26);
    // Just under 8 ms: 7.999 after the 4th tick, 9.99 after the 5th.
    let mut l = FrameLoop::new(0.0).unwrap();
    let r = l.frame(&mut s, 30.0, &mut ticking(1.999_75)).unwrap();
    assert_eq!(r.ticks_run, 5);
    // 100 ms per tick: one tick of progress.
    let mut l = FrameLoop::new(0.0).unwrap();
    let r = l.frame(&mut s, 30.0, &mut ticking(100.0)).unwrap();
    assert_eq!(
        (r.ticks_run, r.owed, r.guard_stopped, r.dropped),
        (1, 29, true, 0)
    );
    // The last due tick crossing 8 ms is not a guard stop.
    let mut l = FrameLoop::new(0.0).unwrap();
    let r = l.frame(&mut s, 1.0, &mut ticking(100.0)).unwrap();
    assert_eq!((r.ticks_run, r.owed, r.guard_stopped), (1, 0, false));
    // Owed ticks are recomputed and capped next frame: 29 owed + 40 new
    // = 69 due → 50 run, 19 dropped.
    let mut l = FrameLoop::new(0.0).unwrap();
    l.frame(&mut s, 30.0, &mut ticking(100.0)).unwrap();
    let r = l.frame(&mut s, 70.0, &mut still()).unwrap();
    assert_eq!((r.ticks_run, r.dropped, r.owed), (50, 19, 0));
    assert_eq!(l.tick(), 51);
    // A NaN clock stops the frame after one tick.
    let mut l = FrameLoop::new(0.0).unwrap();
    let r = l.frame(&mut s, 30.0, &mut || f64::NAN).unwrap();
    assert_eq!((r.ticks_run, r.guard_stopped), (1, true));
}

/// REQ-WEB-018: `too_slow` is false at 1999.9 ms and true at 2000 ms of
/// consecutive throttled frames, latched; reset by one non-throttled
/// frame (also a frame with 0 due) and by hide/resume.
#[test]
fn throttle_two_seconds_req_web_018() {
    // Frames 100 ms apart drop ticks (the cap throttles); the run starts at
    // the first throttled frame, T0 = 100.
    let mut s = Rec::default();
    let mut l = FrameLoop::new(0.0).unwrap();
    let mut t = 100.0;
    while t <= 2000.0 {
        let r = l.frame(&mut s, t, &mut still()).unwrap();
        assert!(r.dropped > 0 && !r.too_slow, "at {t}");
        t += 100.0;
    }
    let r = l.frame(&mut s, 2099.9, &mut still()).unwrap();
    assert!(r.dropped > 0 && !r.too_slow, "1999.9 ms of throttling");
    let r = l.frame(&mut s, 2200.0, &mut still()).unwrap();
    assert!(r.dropped > 0 && r.too_slow && l.too_slow(), "≥ 2000 ms");
    // Latched while throttled.
    let r = l.frame(&mut s, 2300.0, &mut still()).unwrap();
    assert!(r.too_slow);
    // One non-throttled frame resets it.
    let r = l.frame(&mut s, 2316.0, &mut still()).unwrap();
    assert!(!r.too_slow && !l.too_slow() && r.dropped == 0 && !r.guard_stopped);
    // Exactly 2000 ms.
    let mut l = FrameLoop::new(0.0).unwrap();
    l.frame(&mut s, 100.0, &mut still()).unwrap();
    assert!(l.frame(&mut s, 2100.0, &mut still()).unwrap().too_slow);
    // A 0-due frame ends the run.
    l.frame(&mut s, 2100.5, &mut still()).unwrap();
    assert!(!l.too_slow());
    // Guard-stopped frames throttle too; hide/resume resets.
    let mut l = FrameLoop::new(0.0).unwrap();
    for k in 0..=21 {
        let t = 16.0 * (k as f64 + 1.0) * 6.0;
        l.frame(&mut s, t, &mut ticking(10.0)).unwrap();
    }
    assert!(l.too_slow(), "guard stops for ≥ 2 s");
    l.set_visible(false, 3000.0);
    assert!(!l.too_slow());
    l.set_visible(true, 3000.0);
    let r = l.frame(&mut s, 3016.0, &mut ticking(10.0)).unwrap();
    assert!(r.guard_stopped && !r.too_slow, "a new run starts");
    // A hidden frame ends the run as well.
    l.frame(&mut s, 5100.0, &mut ticking(10.0)).unwrap();
    assert!(l.too_slow());
    l.set_visible(false, 5100.0);
    let r = l.frame(&mut s, 5200.0, &mut ticking(10.0)).unwrap();
    assert!(r.paused && !r.too_slow && !l.too_slow());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// REQ-WEB-017: the validators never panic or wrap on any f64.
    #[test]
    fn validators_total_on_any_f64_req_web_017(bits in any::<u64>()) {
        let x = f64::from_bits(bits);
        match validate_tick_count(x) {
            Ok(n) => {
                prop_assert!(n <= MAX_TICKS_PER_CALL);
                prop_assert_eq!(f64::from(n), x);
            }
            Err(e) => prop_assert_eq!(e, FrameError::BadTickCount),
        }
        match ms_to_ns(x) {
            Ok(ns) => {
                prop_assert!(x >= 0.0 && x.is_finite());
                let want = (x * 1e6).round();
                if want < 1.8e19 {
                    prop_assert_eq!(ns as f64, want);
                }
            }
            Err(e) => {
                prop_assert_eq!(e, FrameError::BadTimestamp);
                prop_assert!(x.is_nan() || x < 0.0 || !x.is_finite());
            }
        }
        let mut l = FrameLoop::new(0.0).unwrap();
        let mut s = Rec::default();
        let _ = l.frame(&mut s, x, &mut still());
        let _ = l.push_input(x, press(true));
        l.set_visible(false, x);
        l.set_visible(true, x);
    }

    /// REQ-WEB-017, -019, REQ-LAT-004: over random schedules of frames,
    /// pushes and visibility changes: `ticks_run ≤ 50`, `tick` is the sum of
    /// `ticks_run`, no event is delivered before its stamp or lost, events
    /// keep arrival order, and a delivered stamp never exceeds its tick's
    /// end on the tick clock.
    #[test]
    fn loop_invariants_req_web_017(
        start in 0.0f64..10_000.0,
        ops in prop::collection::vec((0u8..6, 0.0f64..300.0, 0.0f64..20.0), 1..120),
    ) {
        let mut l = FrameLoop::new(start).unwrap();
        let mut s = Rec::default();
        let mut now = start;
        let mut pushed: Vec<(u64, u64)> = Vec::new(); // (seq as stamp id, raw ns)
        let mut sum = 0u64;
        let mut seq = 0u32;
        for (op, dt, cost) in ops {
            match op {
                0..=2 => {
                    now += dt;
                    let r = l.frame(&mut s, now, &mut ticking(cost)).unwrap();
                    prop_assert!(r.ticks_run <= MAX_TICKS_PER_FRAME);
                    sum += u64::from(r.ticks_run);
                }
                3 | 4 => {
                    // Stamped somewhere around now (possibly in the past).
                    let t = (now - dt / 4.0).max(0.0);
                    let kind = InputEventKind::Axis {
                        axis: pin_core::input::CabinetAxis::Plunger,
                        value: f32::from_bits(seq),
                    };
                    seq += 1;
                    l.push_input(t, kind).unwrap();
                    pushed.push((u64::from(seq - 1), ms_to_ns(t).unwrap()));
                }
                _ => {
                    now += dt;
                    let v = !l.visible();
                    l.set_visible(v, now);
                }
            }
            prop_assert_eq!(l.tick(), sum);
        }
        // Flush: visible, then run ticks until the queue drains.
        l.set_visible(true, now);
        let mut guard = 0;
        while l.queued_inputs() > 0 && guard < 10_000 {
            now += 16.0;
            sum += u64::from(l.frame(&mut s, now, &mut still()).unwrap().ticks_run);
            guard += 1;
        }
        prop_assert_eq!(l.tick(), sum);
        prop_assert_eq!(s.events.len(), pushed.len(), "none lost");
        prop_assert_eq!(l.inputs_delivered(), pushed.len() as u64);
        let mut last_tick = 0;
        for (i, (tick, e)) in s.events.iter().enumerate() {
            let id = match e.kind {
                InputEventKind::Axis { value, .. } => u64::from(value.to_bits()),
                InputEventKind::Button { .. } => u64::MAX,
            };
            prop_assert_eq!(id, i as u64, "arrival order");
            prop_assert!(*tick >= last_tick);
            last_tick = *tick;
            prop_assert!(e.timestamp_ns <= tick * TICK_NS, "not after its tick's end");
        }
    }
}
