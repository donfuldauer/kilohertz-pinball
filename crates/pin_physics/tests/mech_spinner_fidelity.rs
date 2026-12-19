//! The spinner against mechanics on paper (`pin_physics::mech::spinner`):
//! the spin-down curve follows the closed-form decay of its torque model,
//! the energy and angular momentum the ball gives the flap match the
//! flap's moment of inertia, and the switch count for a ball speed follows
//! from the flap speed that impact gives and that decay.

#[path = "mech_util.rs"]
mod util;

use glam::Vec3;
use pin_core::fmath::max_f32;
use pin_core::ids::SwitchId;
use pin_core::schema::table::MechKind;
use pin_core::{PhysicsDefaults, profiles::builtin_profiles};
use pin_physics::ball::{Ball, BallEvents, BallSolver, BallSolverConfig, Geometry};
use pin_physics::mech::{MechSet, MechSpec};
use util::*;

const SW: u16 = 70;

/// Defaults of `physics_defaults.toml` `[mechs.spinner]`.
const INERTIA: f32 = 8.0e-7;
const FLAP: f32 = 0.028;
const DAMPING: f64 = 0.8;
const FRICTION: f64 = 60.0;

fn spinner_spec() -> MechSpec {
    MechSpec::new(MechKind::Spinner, Vec3::ZERO).with_switch(SwitchId(SW))
}

/// Without gravity `dω/dt = −d·ω − c` has the closed form
/// `ω(t) = (ω₀ + c/d)·e^{−d·t} − c/d` until it stops at
/// `t* = ln(1 + d·ω₀/c)/d`, after `θ* = (ω₀ − (c/d)·ln(1 + d·ω₀/c))/d`.
/// The model applies the friction at the start of each tick: the curve
/// stays within `c·dt` of the closed form, and the rotation up to `t*`
/// within 0.5 % of `θ*`. (Without gravity the model's stiction holds only
/// in the lower half, so a flap stopping upside down creeps on below
/// `c·dt` under damping alone, at most `c·dt/d` = 0.075 rad more; with
/// gravity, as on every table, it falls and settles hanging.)
#[test]
fn spin_down_follows_the_closed_form_decay() {
    let (d, c) = (DAMPING, FRICTION);
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    let profiles: Vec<_> = builtin_profiles().collect();
    for w0 in [20.0f32, 60.0, 120.0, 250.0] {
        let mut solver = BallSolver::new(cfg.clone(), &profiles);
        let mut mechs = MechSet::new(&[spinner_spec()], &PhysicsDefaults::builtin()).unwrap();
        let world = world(&[]);
        let mut events = BallEvents::new();
        mechs.set_spinner_speed(0, w0);
        let w0d = f64::from(w0);
        let t_stop = libm::log(1.0 + d * w0d / c) / d;
        let theta = (w0d - c / d * libm::log(1.0 + d * w0d / c)) / d;
        let mut worst = 0.0f64;
        let mut tick = 0u32;
        let mut at_stop = None;
        let mut stopped = None;
        loop {
            events.clear();
            mechs.step(&mut solver, &Geometry::new(&world), None, 1e-3, &mut events);
            tick += 1;
            let (_, w) = mechs.spinner_state(0).unwrap();
            let t = f64::from(tick) * 1e-3;
            let exact = if t < t_stop {
                (w0d + c / d) * libm::exp(-d * t) - c / d
            } else {
                0.0
            };
            worst = libm::fmax(worst, (f64::from(w) - exact).abs());
            if at_stop.is_none() && t >= t_stop {
                at_stop = Some(mechs.spinner_state(0).unwrap().0);
            }
            if stopped.is_none() && f64::from(w) < c * 1e-3 {
                stopped = Some(t);
            }
            if w == 0.0 || tick > 20_000 {
                break;
            }
        }
        let (angle, _) = mechs.spinner_state(0).unwrap();
        let at_stop = f64::from(at_stop.unwrap());
        let err = (at_stop - theta).abs() / theta;
        println!(
            "ω0 {w0}: below c·dt after {:.3} s (closed form stop {t_stop:.3} s), turned {at_stop:.3} rad by then (closed form {theta:.3}, {:.3} %), {angle:.3} rad in all, largest ω deviation {worst:.4} rad/s",
            stopped.unwrap(),
            100.0 * err
        );
        assert!(worst <= c * 1e-3 * 1.01, "ω deviation {worst}");
        assert!(err < 0.005, "rotation error {err}");
        assert!(f64::from(angle) - at_stop <= c * 1e-3 / d + 1e-3);
    }
}

/// Paper: the ball (`M` 80 g) meets the hanging flap at its free edge,
/// `ρ` = 28 mm from the pivot (the ball centre is 28.5 mm below the pivot,
/// below the 28 mm flap), so the flap's effective mass there is `I/ρ²`
/// (1.02 g). A one-shot steel-on-steel impact (`e` 0.60) leaves the ball
/// `(M − e·m_e)/(M + m_e)` = 0.980 of its speed and spins the flap at
/// `(1 + e)·M/(M + m_e)·v/ρ` = 56.4·`v` rad/s. Measured in zero gravity
/// (free flight, no floor): the ratio and `ω`, the angular momentum about
/// the axis (ball loss = `I·ω`) and the energy (ball loss = flap gain +
/// the contact's loss `½·μ_r·(1 − e²)·v²`, `μ_r = M·m_e/(M + m_e)`).
#[test]
fn ball_gives_the_flap_what_its_inertia_predicts() {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    let profiles: Vec<_> = builtin_profiles().collect();
    let m = profiles[0].mass_kg;
    let r = profiles[0].radius_m();
    let rho = FLAP;
    let m_e = INERTIA / (rho * rho);
    let e = 0.60f32;
    let ratio = (m - e * m_e) / (m + m_e);
    let w_per_v = (1.0 + e) * m / (m + m_e) / rho;
    let mu = m * m_e / (m + m_e);
    println!("paper: m_e {m_e:.3e} kg, ball ratio {ratio:.4}, flap {w_per_v:.2}·v rad/s");
    for speed in [0.5f32, 1.0, 2.0, 4.0] {
        let mut solver = BallSolver::new(cfg.clone(), &profiles);
        let mut mechs = MechSet::new(&[spinner_spec()], &PhysicsDefaults::builtin()).unwrap();
        let world = pin_physics::world::StaticWorldBuilder::new().build();
        let (pivot, axis) = mechs.spinner_pivot_axis(0).unwrap();
        let mut b = Ball::new(STEEL, v(0.0, -0.03, r));
        b.velocity = v(0.0, speed, 0.0);
        let h = solver.add_ball(b).unwrap();
        let ib = profiles[0].moment_of_inertia();
        let l_ball = |b: &Ball| {
            (b.position - pivot).cross(b.velocity * m).dot(axis) + ib * b.angular_velocity.dot(axis)
        };
        let ke = |b: &Ball| {
            0.5 * m * b.velocity.length_squared() + 0.5 * ib * b.angular_velocity.length_squared()
        };
        let (l0, e0) = (l_ball(&b), ke(&b));
        let mut events = BallEvents::new();
        let mut done = false;
        for _ in 0..80 {
            events.clear();
            mechs.step(&mut solver, &Geometry::new(&world), None, 1e-3, &mut events);
            let (_, w) = mechs.spinner_state(0).unwrap();
            if w > 0.0 {
                let b = *solver.ball(h).unwrap();
                // The flap's friction and damping act over the rest of the
                // impact tick: add them back (exact over the remainder).
                let r_ratio = b.velocity.y / speed;
                let flap_l = INERTIA * w;
                let l_err = (l_ball(&b) + flap_l - l0).abs() / l0;
                let flap_e = 0.5 * INERTIA * w * w;
                let lost = e0 - ke(&b);
                let contact = 0.5 * mu * (1.0 - e * e) * speed * speed;
                println!(
                    "{speed} m/s: ball ratio {r_ratio:.4} (paper {ratio:.4}), flap {:.2}·v (paper {w_per_v:.2}·v), L error {l_err:.2e}, ball lost {lost:.4e} J = flap {flap_e:.4e} + contact {:.4e} (paper {contact:.4e})",
                    w / speed,
                    lost - flap_e
                );
                assert!((r_ratio - ratio).abs() < 0.005, "ratio {r_ratio}");
                assert!((w / speed - w_per_v).abs() < 0.03 * w_per_v, "ω {w}");
                // Friction (60 rad/s²) and damping act on the flap for
                // part of the tick: at most 0.08 rad/s of ω, so the
                // angular momentum balance holds to that.
                assert!(l_err < (INERTIA * 0.1) / l0 + 1e-5, "L error {l_err}");
                assert!(lost >= flap_e, "the flap gained more than the ball lost");
                assert!(
                    ((lost - flap_e) - contact).abs() < 0.1 * contact + 1e-7,
                    "contact loss {} vs {contact}",
                    lost - flap_e
                );
                done = true;
                break;
            }
        }
        assert!(done, "no impact at {speed}");
    }
}

/// Switch pulses for a rolling ball through the spinner at each speed on
/// the 6.5° table, against the spin-down reference started from the flap
/// speed the impact gives (`56.4·v` reduced by the ball's later pushes,
/// which only add). Prints the table; the count grows with speed and is
/// at least the reference from the first impact alone, minus 2.
#[test]
fn switch_count_follows_ball_speed() {
    let rho = FLAP;
    let profiles: Vec<_> = builtin_profiles().collect();
    let m = profiles[0].mass_kg;
    let m_e = INERTIA / (rho * rho);
    let w_per_v = 1.6 * m / (m + m_e) / rho;
    let mut last = 0u64;
    for speed in [0.5f32, 1.0, 1.5, 2.0, 3.0, 4.0] {
        let mut t = Table::new(&[spinner_spec()], world(&[]), 6.5);
        let h = t.ball(0.0, -0.06, v(0.0, speed, 0.0));
        let r = radius(STEEL);
        if let Some(b) = t.solver.ball_mut(h) {
            b.angular_velocity = v(-speed / r, 0.0, 0.0);
        }
        let mut arrival = None;
        let mut first_w = None;
        for _ in 0..8000 {
            let before = t.get(h).velocity.y;
            t.tick();
            let (_, w) = t.mechs.spinner_state(0).unwrap();
            if first_w.is_none() && w > 0.0 {
                arrival = Some(before);
                first_w = Some(w);
            }
        }
        let pulses = t.mechs.spinner_pulses(0);
        let (v_in, w1) = (arrival.unwrap(), first_w.unwrap());
        let (ref_pulses, _) = spinner_reference(
            f64::from(w_per_v * v_in),
            DAMPING,
            FRICTION,
            f64::from(FLAP),
            9.81,
            8.0,
        );
        println!(
            "ball {speed} m/s (at the flap {v_in:.3}): first ω {w1:.1} rad/s (paper {:.1}), pulses {pulses} (spin-down from the paper ω: {ref_pulses})",
            w_per_v * v_in
        );
        assert!(pulses + 2 >= ref_pulses, "{pulses} vs {ref_pulses}");
        assert!(pulses >= last, "count fell with speed");
        last = max_f32(last as f32, pulses as f32) as u64;
    }
}
