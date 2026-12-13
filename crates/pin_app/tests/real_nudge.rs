//! REQ-FEEL-001. Cabinet controls, a rolling ball and the tilt bob on mounted tables.
//! Only the incoming roll is staged. No switch closures or coil pulses are injected.
mod apex_support;
mod sky_deck_support;
mod spec_kp004_support;
mod support;
use pin_app::orchestrator::{INPUT_BUFFER_CAPACITY, SimLoop};
use pin_app::platform::EventForwarder;
use pin_core::{TripleBuffer, spsc::channel};
use sdl3::keyboard::Scancode;
use spec_kp004_support::key;

use pin_app::platform::InputRouter;
use pin_core::fmath::{max_f32, min_f32};
use pin_core::{CabinetAxis, FrameStateSnapshot, InputEvent, InputEventKind, SimStep, TICK_NS};
use pin_sim::{SimConfig, Simulation};
use sky_deck_support::{healthy, load, on_big_stack, only_ball};
use std::path::Path;

// SDL scancodes in the shipped X-Arcade profile.
const RIGHT: u32 = 79;
const LEFT: u32 = 80;
const START: u32 = 30;
const LEFT_FLIPPER: u32 = 225;

fn router() -> InputRouter {
    InputRouter::with_keyboard_profile(
        pin_input::profiles::builtin_profile("xarcade_keyboard").unwrap(),
    )
}

#[test]
fn mounted_bob_is_at_rest_before_and_after_the_first_step() {
    on_big_stack(|| {
        let mut s = load();
        let period_ms = (s.mech_set().tilt_bob().small_swing_period() * 1000.) as u64;
        for tick in 0..=2 * period_ms + 2 {
            if tick > 0 {
                s.advance(1);
            }
            let offset_mm = 1000. * s.mech_set().tilt_bob_offset().length();
            assert!(
                !s.mech_set().tilt_closed(),
                "idle ring contact at tick {tick}, offset {offset_mm} mm"
            );
            assert!(
                offset_mm < 0.01,
                "bob drifted at tick {tick}, offset {offset_mm} mm"
            );
            assert_eq!(s.switch_closed("tilt"), Some(false));
        }
        assert_eq!(s.switch_hits("tilt"), Some(0));
    });
}

#[test]
fn standalone_router_reports_one_preview_for_taps_and_holds() {
    for (code, sign) in [(RIGHT, 1.), (LEFT, -1.)] {
        for held_ms in [1, 180] {
            for poll_ms in [1, 16] {
                let mut r = router();
                let mut edges = Vec::new();
                for ms in 0..=240 {
                    let mut push = |ev: InputEvent| {
                        if let InputEventKind::Axis {
                            axis: CabinetAxis::NudgeX,
                            value,
                        } = ev.kind
                        {
                            edges.push((ms, value))
                        }
                    };
                    if ms == 0 || ms == held_ms {
                        r.key(ms * TICK_NS, code, ms == 0, &mut push);
                    }
                    if ms % poll_ms == 0 {
                        r.poll(ms * TICK_NS, &mut push);
                    }
                }
                // The reset arrives at the first poll at or after 60 ms.
                assert_eq!(
                    edges,
                    [(0, sign * 0.04), (60_u64.div_ceil(poll_ms) * poll_ms, 0.)]
                );
            }
        }
    }
}

fn step(f: &mut EventForwarder, lp: &mut SimLoop<Simulation>, edge: Option<(u32, bool)>) {
    let ts = (lp.tick() + 1) * TICK_NS - 1;
    if let Some((code, down)) = edge {
        f.forward(&key(
            down,
            Scancode::from_i32(code as i32).unwrap(),
            ts,
            false,
        ));
    }
    f.poll(ts);
    lp.run_ticks(1);
}

#[test]
fn successive_shoves_reinforce_or_cancel_the_physical_swing() {
    on_big_stack(|| {
        for (first, opposite) in [(RIGHT, LEFT), (LEFT, RIGHT)] {
            for second in [None, Some(first), Some(opposite)] {
                let (mut f, mut lp) = paired(load());
                let mut peak = 0f32;
                let mut contact = None;
                for ms in 1..=800 {
                    let edge = match ms {
                        1 | 2 => Some((first, ms == 1)),
                        101 | 102 => second.map(|k| (k, ms == 101)),
                        _ => None,
                    };
                    step(&mut f, &mut lp, edge);
                    let s = lp.sim();
                    peak = max_f32(peak, s.mech_set().tilt_bob_offset().length() * 1000.);
                    if s.mech_set().tilt_closed() {
                        contact.get_or_insert(ms);
                    }
                }
                let hits = lp.sim().switch_hits("tilt").unwrap();
                eprintln!(
                    "keys {first} {second:?}, peak {peak} mm, first ring contact {contact:?} ms, tilt edges {hits}"
                );
                if second == Some(first) {
                    assert!(matches!(contact, Some(161..=300)) && hits > 0);
                } else {
                    assert_eq!((contact, hits), (None, 0));
                    if second.is_none() {
                        assert!((7.0..8.0).contains(&peak));
                    }
                }
                healthy(lp.sim());
            }
        }
    });
}

#[test]
fn analog_axis_keeps_full_cabinet_gain() {
    on_big_stack(|| {
        for value in [-1., -0.5, 0.5, 1.] {
            let mut s = load();
            let mut frame = Box::<FrameStateSnapshot>::default();
            s.step_1ms(
                1,
                &[InputEvent::axis(TICK_NS - 1, CabinetAxis::NudgeX, value)],
                &mut frame,
            );
            let v = s.mech_set().tilt_bob().velocity().x;
            assert!(
                (v + 0.03 * value).abs() < 0.0001,
                "axis {value}, bob {v} m/s"
            );
        }
    });
}

fn roll(path: &Path, x_mm: u16, nudge: Option<(u32, u64)>, flip: bool) -> bool {
    let sim = Simulation::load(
        path,
        SimConfig {
            seed: 1,
            ..SimConfig::default()
        },
    )
    .unwrap();
    let (mut f, mut lp) = paired(sim);
    lp.run_ticks(10);
    step(&mut f, &mut lp, Some((START, true)));
    lp.run_ticks(4);
    step(&mut f, &mut lp, Some((START, false)));
    lp.run_ticks(1499);
    let h = only_ball(lp.sim());
    let mut ball = lp.sim().ball(h).unwrap();
    // Centre drain approach, rolling without slip at 700 mm/s.
    ball.position_m = [f32::from(x_mm) * 0.001, 0.360, 0.0135];
    ball.velocity_m_s = [0., -0.7, 0.];
    ball.angular_velocity_rad_s = [0.7 / 0.0135, 0., 0.];
    assert!(lp.sim_mut().set_ball_state(h, &ball));
    let trough =
        |s: &Simulation| s.switch_hits("trough_1").unwrap() + s.switch_hits("trough_2").unwrap();
    let initial = trough(lp.sim());
    let mut low = 1f32;
    let mut up = 0f32;
    for ms in 1..=800 {
        let edge = match nudge {
            Some((key, t)) if ms == t || ms == t + 1 => Some((key, ms == t)),
            _ if flip && (ms == 230 || ms == 310) => Some((LEFT_FLIPPER, ms == 230)),
            _ => None,
        };
        step(&mut f, &mut lp, edge);
        let s = lp.sim();
        if let Some(b) = s.ball(h) {
            low = min_f32(low, b.position_m[1]);
            up = max_f32(up, b.velocity_m_s[1]);
            if low >= 0.2 || b.position_m[1] < 0.32 {
                continue;
            }
        }
        healthy(s);
        assert_eq!(s.switch_hits("tilt"), Some(0));
        let saved = s.ball(h).is_some();
        eprintln!(
            "{} seed 1 x {x_mm} mm nudge {nudge:?} flip {flip} saved {saved} t={ms}ms low={low}m up={up}m/s",
            path.display()
        );
        if saved {
            assert!(up > 0.5);
            assert_eq!(trough(s), initial);
        } else {
            assert!(trough(s) > initial);
        }
        return saved;
    }
    panic!(
        "{} x {x_mm} mm nudge {nudge:?} flip {flip} unresolved low={low}m up={up}m/s",
        path.display()
    );
}

#[test]
fn nudge_moves_an_unreachable_ball_into_the_live_left_bat() {
    on_big_stack(|| {
        for path in [support::greybox_bundle(), apex_support::apex_bundle()] {
            for x in 256..=258 {
                for ms in 89..=93 {
                    assert!(roll(path, x, Some((RIGHT, ms)), true));
                }
                for bad in [None, Some((LEFT, 91)), Some((RIGHT, 260))] {
                    assert!(!roll(path, x, bad, true));
                }
                assert!(!roll(path, x, Some((RIGHT, 91)), false));
            }
        }
    });
}

fn paired<S: SimStep>(sim: S) -> (EventForwarder, SimLoop<S>) {
    let (tx, rx) = channel(1024);
    let mut f = EventForwarder::new(tx, channel(4).0);
    f.set_router(router());
    let (writer, _reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut lp = SimLoop::new(sim, rx, writer);
    lp.set_timed_nudges(f.clock_nudges());
    (f, lp)
}

#[test]
fn single_press_survives_stalled_event_pump_without_tilting() {
    on_big_stack(|| {
        for interval in [1, 16, 100, 501] {
            let (mut f, mut lp) = paired(load());
            f.forward(&key(true, Scancode::Right, 1, false));
            let mut peak = 0f32;
            for ms in 1..=500 {
                lp.run_ticks(1);
                if ms % interval == 0 {
                    f.poll(ms * TICK_NS);
                }
                peak = max_f32(peak, lp.sim().mech_set().tilt_bob_offset().length() * 1000.);
            }
            assert_eq!(lp.sim().switch_hits("tilt"), Some(0), "poll {interval} ms");
            assert!(
                (peak - 7.519).abs() < 0.01,
                "poll {interval} ms peak {peak} mm"
            );
        }
    });
}

#[global_allocator]
static GLOBAL: pin_sim::alloc_guard::CountingAlloc = pin_sim::alloc_guard::CountingAlloc;
struct Meter {
    ingest: pin_input::InputIngest,
    x: f32,
    y: f32,
    count: usize,
}
impl Meter {
    fn new() -> Self {
        Self {
            ingest: pin_input::InputIngest::new(Default::default()),
            x: 0.,
            y: 0.,
            count: 0,
        }
    }
}
impl SimStep for Meter {
    fn step_1ms(&mut self, tick: u64, events: &[InputEvent], out: &mut FrameStateSnapshot) {
        self.count = events.len();
        for &e in events {
            self.ingest.push(e).unwrap();
        }
        let frame = self.ingest.advance(tick);
        self.x = frame.axis(CabinetAxis::NudgeX);
        self.y = frame.axis(CabinetAxis::NudgeY);
        out.tick = tick;
    }
}

#[test]
fn overlapping_strokes_expire_independently_even_if_the_next_tap_arrives_late() {
    let (mut f, mut lp) = paired(Meter::new());
    f.forward(&key(true, Scancode::Right, 1, false));
    f.forward(&key(true, Scancode::Up, 2, false));
    lp.run_ticks(10);
    f.forward(&key(true, Scancode::Left, 10 * TICK_NS + 1, false));
    lp.run_ticks(50);
    assert_eq!((lp.sim().x, lp.sim().y), (0., 0.04));
    lp.run_ticks(1);
    assert_eq!((lp.sim().x, lp.sim().y), (-0.04, 0.));
    lp.run_ticks(9);
    // Arrived after its raw stamp, at the same execution tick as an expiry.
    f.forward(&key(false, Scancode::Right, 30 * TICK_NS, false));
    f.forward(&key(true, Scancode::Right, 31 * TICK_NS, false));
    f.poll(200 * TICK_NS);
    lp.run_ticks(60);
    assert_eq!(lp.sim().x, 0.04);
    lp.run_ticks(1);
    assert_eq!(lp.sim().x, 0.);
}

#[test]
fn expires_under_fifo_pressure_and_defers_without_loss() {
    let (mut f, mut lp) = paired(Meter::new());
    use pin_app::orchestrator::trace::{FlipperBindings, latency_trace_with_capacity};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NOW: AtomicU64 = AtomicU64::new(1);
    fn now() -> u64 {
        NOW.fetch_add(1, Ordering::Relaxed)
    }
    let (collector, mut trace, _) =
        latency_trace_with_capacity(FlipperBindings::new(), now, 512, 4);
    f.enable_receipt_stamps(now);
    trace.set_receipt_stamps(f.take_receipt_stamps().unwrap());
    trace.set_publish_stamps(f.take_publish_stamps().unwrap());
    lp.set_latency_trace(trace);
    f.forward(&key(true, Scancode::Right, 1, false));
    lp.run_ticks(60);
    NOW.store(60 * TICK_NS + 1, Ordering::Relaxed);
    for n in 0..INPUT_BUFFER_CAPACITY {
        f.forward(&key(n % 2 == 0, Scancode::LShift, 60 * TICK_NS + 1, false));
    }
    lp.run_ticks(1);
    assert_eq!((lp.sim().x, lp.sim().count), (0., INPUT_BUFFER_CAPACITY));
    assert_eq!(lp.input_overflow_ticks(), 1);
    lp.run_ticks(1);
    assert_eq!(lp.sim().count, 1);
    assert_eq!(lp.inputs_delivered(), INPUT_BUFFER_CAPACITY as u64 + 1);
    assert_eq!(f.stats().input_dropped, 0);
    let data = collector.collect(now());
    assert_eq!(data.rows.len(), INPUT_BUFFER_CAPACITY);
    for (i, row) in data.rows.iter().enumerate() {
        assert_eq!(row.input.received_sdl_ns, 60 * TICK_NS + 1 + 2 * i as u64);
        assert_eq!(row.input.first_eligible_tick, 61);
        assert_eq!(row.input.buffer_deferred, i == INPUT_BUFFER_CAPACITY - 1);
    }
}

#[test]
fn thumbstick_and_profile_reset_supersede_digital_expiry() {
    let (mut f, mut lp) = paired(Meter::new());
    f.gamepad_added(7, None);
    f.forward(&key(true, Scancode::Right, 1, false));
    lp.run_ticks(10);
    f.forward(&sdl3::event::Event::GamepadAxisMotion {
        timestamp: 11 * TICK_NS,
        which: sdl3::joystick::JoystickId::new(7),
        axis: sdl3::gamepad::Axis::RightX,
        value: 16384,
    });
    // A late keyboard edge shares this batch, before the newer analog
    // reading in the ingest's stable timestamp order.
    f.forward(&key(true, Scancode::Left, 10 * TICK_NS + 1, false));
    lp.run_ticks(1);
    let analog = lp.sim().x;
    assert!((analog - 0.5).abs() < 0.01);
    f.poll(101 * TICK_NS);
    lp.run_ticks(100);
    assert_eq!(lp.sim().x, analog);
    f.forward(&key(true, Scancode::Up, 112 * TICK_NS, false));
    lp.run_ticks(1);
    assert_eq!(lp.sim().y, 0.04);
    f.replace_router(113 * TICK_NS, router());
    lp.run_ticks(1);
    assert_eq!((lp.sim().x, lp.sim().y), (0., 0.));
}

#[test]
fn menu_reset_clears_both_axes_and_strokes_allocate_nothing() {
    use pin_sim::alloc_guard::{count_allocs, is_installed};
    let (mut f, mut lp) = paired(Meter::new());
    let dir = spec_kp004_support::scratch("clocked");
    f.set_menu(pin_app::ui::MenuController::load(dir.join("config.toml")).0);
    assert!(is_installed());
    let ((), allocs) = count_allocs(|| {
        f.forward(&key(true, Scancode::Right, 1, false));
        f.forward(&key(true, Scancode::Up, 1, false));
        lp.run_ticks(61);
    });
    assert_eq!(allocs, 0);
    for sc in [Scancode::Right, Scancode::Up] {
        f.forward(&key(false, sc, 62 * TICK_NS, false));
        f.forward(&key(true, sc, 63 * TICK_NS, false));
    }
    lp.run_ticks(2);
    assert_eq!((lp.sim().x, lp.sim().y), (0.04, 0.04));
    f.forward(&key(true, Scancode::Escape, 64 * TICK_NS, false));
    lp.run_ticks(1);
    assert_eq!((lp.sim().x, lp.sim().y), (0., 0.));
    f.forward(&key(true, Scancode::Left, 65 * TICK_NS, false));
    lp.run_ticks(70);
    assert_eq!((lp.sim().x, lp.sim().y), (0., 0.));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn late_press_at_dual_expiry_gets_every_tick_even_at_the_buffer_boundary() {
    // A late opposite press must follow both expiring axes. Two scheduled
    // releases consume two slots, so move that press across the last free
    // slot and check every executed tick, including the deferred case.
    let epoch = 7_000 * TICK_NS;
    for ahead in INPUT_BUFFER_CAPACITY - 3..=INPUT_BUFFER_CAPACITY {
        let (mut f, mut lp) = paired(Meter::new());
        lp.set_epoch_ns(epoch);
        f.forward(&key(true, Scancode::Right, epoch + 1, false));
        f.forward(&key(true, Scancode::Up, epoch + 2, false));
        for _ in 1..=60 {
            lp.run_ticks(1);
            assert_eq!((lp.sim().x, lp.sim().y), (0.04, 0.04));
        }
        for i in 0..ahead {
            f.forward(&key(
                i % 2 == 0,
                Scancode::LShift,
                epoch + 60 * TICK_NS + 1,
                false,
            ));
        }
        f.forward(&key(true, Scancode::Left, epoch + 10 * TICK_NS, false));
        let deferred = ahead >= INPUT_BUFFER_CAPACITY - 2;
        let start = 61 + u64::from(deferred);
        for tick in 61..=start + 60 {
            lp.run_ticks(1);
            let expected = if (start..start + 60).contains(&tick) {
                -0.04
            } else {
                0.0
            };
            assert_eq!(
                (lp.sim().x, lp.sim().y),
                (expected, 0.),
                "tick {tick}, ahead {ahead}"
            );
        }
        assert_eq!(lp.input_overflow_ticks(), u64::from(deferred));
        assert_eq!(lp.inputs_delivered(), ahead as u64 + 3);
        assert_eq!(f.stats().input_dropped, 0);
    }
}
