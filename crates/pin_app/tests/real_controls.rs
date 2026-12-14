//! #277, REQ-FEEL-001. Independent negative controls on the shipped Sky Deck.
//! The startup trials use only cabinet inputs. The two instrumented trials
//! explicitly place the ball to isolate free flight and bat response.

mod sky_deck_support;

use pin_core::input::{CabinetAxis, CabinetInput, InputEvent};
use pin_core::sim::{SimStep, TICK_NS};
use pin_sim::Simulation;
use sky_deck_support::{load_seeded, on_big_stack};

const SEED: u64 = 1;

fn step(sim: &mut Simulation, input: Option<InputEvent>) {
    let mut frame = *sim.snapshot();
    sim.step_1ms(sim.tick() + 1, input.as_slice(), &mut frame);
}

#[test]
fn stationary_pitched_cabinet_has_no_startup_tilt_or_residual_swing() {
    on_big_stack(|| {
        let mut sim = load_seeded(SEED);
        for tick in 1..=4000 {
            sim.advance(1);
            let bob = sim.mech_set().tilt_bob();
            let mm = bob.offset().length() * 1000.0;
            assert!(
                !bob.closed() && sim.switch_closed("tilt") == Some(false) && mm < 0.001,
                "seed {SEED}, idle tick {tick}: offset {mm} mm, switch {:?}",
                sim.switch_closed("tilt")
            );
        }
    });
}

/// A real launch, with no forced switches, scripted awards or state edits.
/// A deliberate cabinet tilt should void scoring even though the ball travels.
fn play(start: u64, tilt: bool, launch: bool) -> (i64, f32, u32) {
    let mut sim = load_seeded(SEED);
    let mut farthest = 0.0_f32;
    let buttons = [
        (start, CabinetInput::Start, true),
        (200, CabinetInput::Tilt, tilt),
        (500, CabinetInput::Launch, launch),
    ];
    for t in 1..=3300 {
        let event = buttons.iter().find_map(|&(when, key, enabled)| {
            (enabled && (t == when || t == when + 65))
                .then(|| InputEvent::button(t * TICK_NS, key, t == when))
        });
        step(&mut sim, event);
        for h in sim.ball_handles() {
            farthest = farthest.max(sim.ball(h).unwrap().position_m[1]);
        }
    }
    assert!(!sim.script_faulted());
    (
        sim.score(0).unwrap(),
        farthest,
        sim.switch_hits("tilt").unwrap(),
    )
}

#[test]
fn first_tick_start_can_score_but_an_actual_tilt_voids_the_ball() {
    on_big_stack(|| {
        for start in [1, 2, 3, 10] {
            let (score, y, tilts) = play(start, false, true);
            assert!(
                score > 0 && y > 0.8 && tilts == 0,
                "seed {SEED}, start {start} ms, launch 500 ms: {score} points, y {y} m, {tilts} tilts"
            );
        }
        let (score, y, tilts) = play(1, true, true);
        assert_eq!((score, tilts), (0, 1));
        assert!(y > 0.8, "tilted control failed to launch: y {y} m");
        let (score, y, tilts) = play(1, false, false);
        assert_eq!((score, tilts), (0, 0));
        assert!(y < 0.3, "untouched shooter advanced to y {y} m");
    });
}

// Cabinet acceleration acts opposite to the ball in the table frame. Compare
// to untouched flight on the same pitch so gravity cancels on both axes.
fn flight(axis: CabinetAxis, magnitude: f32, ticks: u64) -> [[f32; 3]; 9] {
    let mut sim = load_seeded(SEED);
    let h = sim
        .spawn_ball("standard_steel", [0.245, 0.375, 0.064], [0.0; 3])
        .unwrap();
    std::array::from_fn(|_| {
        let t = sim.tick() + 1;
        let input = if magnitude != 0.0 && (t == 4 || t == 4 + ticks) {
            Some(InputEvent::axis(
                t * TICK_NS,
                axis,
                if t == 4 { magnitude } else { 0.0 },
            ))
        } else {
            None
        };
        step(&mut sim, input);
        let b = sim.ball(h).unwrap();
        assert!(b.position_m[2] > 0.060, "left free flight on tick {t}");
        b.velocity_m_s
    })
}

#[test]
fn analog_nudge_sign_duration_and_release_match_the_free_flight_impulse() {
    on_big_stack(|| {
        let baseline = flight(CabinetAxis::NudgeX, 0.0, 0);
        for (i, axis) in [CabinetAxis::NudgeX, CabinetAxis::NudgeY]
            .into_iter()
            .enumerate()
        {
            for (mag, duration) in [(-0.71, 1), (0.71, 1), (-0.33, 3), (0.33, 3)] {
                let trace = flight(axis, mag, duration);
                for (n, (a, b)) in trace.iter().zip(baseline).enumerate() {
                    let pulses = (n + 1).saturating_sub(3).min(duration as usize);
                    for k in 0..3 {
                        let expected = if k == i {
                            -mag * 0.03 * pulses as f32
                        } else {
                            0.0
                        };
                        let measured = a[k] - b[k];
                        assert!(
                            (measured - expected).abs() < 1.0e-5,
                            "seed {SEED}, {axis:?} {mag} for {duration} ms, t{} axis {k}: Δv {measured} vs {expected} m/s",
                            n + 1
                        );
                    }
                }
            }
        }
    });
}

/// Present a 2.2 m/s rolling steel ball to the left bat. Record the largest
/// up-table component within 50 ms, before any late press can rescue the shot.
fn rebound(x_mm: f32, command: Option<(u64, CabinetInput)>) -> f32 {
    let mut sim = load_seeded(SEED);
    step(
        &mut sim,
        Some(InputEvent::button(TICK_NS, CabinetInput::Start, true)),
    );
    step(
        &mut sim,
        Some(InputEvent::button(2 * TICK_NS, CabinetInput::Start, false)),
    );
    sim.advance(998);
    let h = sim.ball_handles()[0];
    let mut ball = sim.ball(h).unwrap();
    ball.position_m = [x_mm * 0.001, 0.225, 0.0135];
    ball.velocity_m_s = [0.0, -2.2, 0.0];
    ball.angular_velocity_rad_s = [2.2 / 0.0135, 0.0, 0.0];
    assert!(sim.set_ball_state(h, &ball));
    let mut top = f32::NEG_INFINITY;
    for t in 1..=50 {
        let event = command.and_then(|(at, key)| {
            (at == t).then(|| InputEvent::button((1000 + t) * TICK_NS, key, true))
        });
        step(&mut sim, event);
        top = top.max(sim.ball(h).unwrap().velocity_m_s[1]);
    }
    top
}

#[test]
fn passive_rebound_and_wrong_or_late_button_cannot_pass_as_powered_shots() {
    use CabinetInput::{LeftFlipper, RightFlipper};
    on_big_stack(|| {
        for x in [189.0, 197.0, 204.0] {
            let passive = rebound(x, None);
            // Restitution alone does reverse the incoming velocity.
            assert!(
                passive > 0.0 && passive < 2.2,
                "seed {SEED} x={x} mm passive {passive} m/s"
            );
            for bad in [(16, RightFlipper), (48, LeftFlipper)] {
                let v = rebound(x, Some(bad));
                assert!(
                    (v - passive).abs() < 0.001,
                    "seed {SEED} x={x} mm {bad:?} {v} vs {passive} m/s"
                );
            }
            for t in 16..=18 {
                let v = rebound(x, Some((t, LeftFlipper)));
                assert!(v > 2.2, "seed {SEED} x={x} mm flip +{t} ms, only {v} m/s");
            }
        }
    });
}
