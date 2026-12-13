//! REQ-FEEL-001. Cabinet controls, a rolling ball and the tilt bob on mounted tables.
//! Only the incoming roll is staged. No switch closures or coil pulses are injected.
mod apex_support;
mod sky_deck_support;
mod support;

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
fn digital_key_is_one_finite_impulse_for_both_taps_and_holds() {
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

// Apply routed edges and time-based releases on the simulation clock.
struct Cabinet {
    router: InputRouter,
    events: Vec<InputEvent>,
    frame: Box<FrameStateSnapshot>,
}
impl Cabinet {
    fn new() -> Self {
        Self {
            router: router(),
            events: Vec::with_capacity(8),
            frame: Box::default(),
        }
    }
    fn step(&mut self, s: &mut Simulation, keys: &[(u32, bool)]) {
        let tick = s.tick() + 1;
        let ts = tick * TICK_NS - 1;
        self.events.clear();
        for &(key, down) in keys {
            self.router.key(ts, key, down, &mut |e| self.events.push(e));
        }
        self.router.poll(ts, &mut |e| self.events.push(e));
        s.step_1ms(tick, &self.events, &mut self.frame);
    }
}

#[test]
fn successive_shoves_reinforce_or_cancel_the_physical_swing() {
    on_big_stack(|| {
        for (first, opposite) in [(RIGHT, LEFT), (LEFT, RIGHT)] {
            for second in [None, Some(first), Some(opposite)] {
                let mut s = load();
                let mut cabinet = Cabinet::new();
                let mut peak = 0f32;
                let mut contact = None;
                for ms in 1..=800 {
                    let edge = match ms {
                        1 | 2 => Some((first, ms == 1)),
                        101 | 102 => second.map(|k| (k, ms == 101)),
                        _ => None,
                    };
                    cabinet.step(&mut s, edge.as_slice());
                    peak = max_f32(peak, s.mech_set().tilt_bob_offset().length() * 1000.);
                    if s.mech_set().tilt_closed() {
                        contact.get_or_insert(ms);
                    }
                }
                let hits = s.switch_hits("tilt").unwrap();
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
                healthy(&s);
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
    let mut s = Simulation::load(
        path,
        SimConfig {
            seed: 1,
            ..SimConfig::default()
        },
    )
    .unwrap();
    let mut cabinet = Cabinet::new();
    s.advance(10);
    cabinet.step(&mut s, &[(START, true)]);
    s.advance(4);
    cabinet.step(&mut s, &[(START, false)]);
    s.advance(1499);
    let h = only_ball(&s);
    let mut ball = s.ball(h).unwrap();
    // Centre drain approach, rolling without slip at 700 mm/s.
    ball.position_m = [f32::from(x_mm) * 0.001, 0.360, 0.0135];
    ball.velocity_m_s = [0., -0.7, 0.];
    ball.angular_velocity_rad_s = [0.7 / 0.0135, 0., 0.];
    assert!(s.set_ball_state(h, &ball));
    let trough =
        |s: &Simulation| s.switch_hits("trough_1").unwrap() + s.switch_hits("trough_2").unwrap();
    let initial = trough(&s);
    let mut low = 1f32;
    let mut up = 0f32;
    for ms in 1..=800 {
        let edge = match nudge {
            Some((key, t)) if ms == t || ms == t + 1 => Some((key, ms == t)),
            _ if flip && (ms == 230 || ms == 310) => Some((LEFT_FLIPPER, ms == 230)),
            _ => None,
        };
        cabinet.step(&mut s, edge.as_slice());
        if let Some(b) = s.ball(h) {
            low = min_f32(low, b.position_m[1]);
            up = max_f32(up, b.velocity_m_s[1]);
            if low >= 0.2 || b.position_m[1] < 0.32 {
                continue;
            }
        }
        healthy(&s);
        assert_eq!(s.switch_hits("tilt"), Some(0));
        let saved = s.ball(h).is_some();
        eprintln!(
            "{} seed 1 x {x_mm} mm nudge {nudge:?} flip {flip} saved {saved} t={ms}ms low={low}m up={up}m/s",
            path.display()
        );
        if saved {
            assert!(up > 0.5);
            assert_eq!(trough(&s), initial);
        } else {
            assert!(trough(&s) > initial);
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
