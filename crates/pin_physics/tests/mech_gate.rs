//! The one-way gate (`pin_physics::mech::gate`): a ball along `u` swings
//! the flap open and passes, a ball against `u` meets a rigid bar; a coil
//! lifts the flap to its open stop in its pull-in time and holds it there,
//! and an unpowered coil gate is the same flap as one without a coil;
//! the first impact matches the paper prediction of the module docs;
//! energy never rises; angular momentum about the hinge is accounted for;
//! the free swing converges to the exact pendulum as `dt` is halved; table
//! values are bounds-checked.

#[path = "mech_util.rs"]
mod util;

use glam::Vec3;
use pin_core::fmath::{max_f32, min_f32};
use pin_core::ids::{CoilId, SwitchId};
use pin_core::schema::table::MechKind;
use pin_core::{PhysicsDefaults, profiles::builtin_profiles};
use pin_physics::ball::{Ball, BallEvent, BallEvents, BallSolver, BallSolverConfig, Geometry};
use pin_physics::mech::gate::{
    GATE_OPEN_STOP, GATE_PULL_IN, GATE_SWITCH_ANGLE, frame_gravity_coeff, frame_inertia,
};
use pin_physics::mech::{MechError, MechSet, MechSpec};
use util::*;

const GATE_SW: u16 = 90;
/// Flap length (mm) of the test gate.
const FLAP_MM: f32 = 30.0;

fn gate_spec(angle_deg: f32) -> MechSpec {
    let mut s = MechSpec::new(MechKind::Gate, Vec3::ZERO).with_switch(SwitchId(GATE_SW));
    s.params.angle_deg = Some(angle_deg);
    s.params.radius = Some(FLAP_MM);
    s
}

/// Ball kinetic plus potential energy (J) in gravity `g`.
fn ball_energy(b: &Ball, g: Vec3) -> f32 {
    let p = &profiles()[b.profile.index()];
    let m = p.mass_kg;
    let i = p.moment_of_inertia();
    0.5 * m * b.velocity.length_squared() + 0.5 * i * b.angular_velocity.length_squared()
        - m * g.dot(b.position)
}

#[test]
fn a_gate_is_simulated_when_it_gives_a_flap_length() {
    let coil = gate_spec(90.0).with_coil(CoilId(3));
    let mut bare = gate_spec(90.0);
    bare.params.radius = None;
    let mut bare_coil = gate_spec(90.0).with_coil(CoilId(4));
    bare_coil.params.radius = None;
    // A pin at the position itself (`height` 0), as a table that places
    // the gate by its pin gives it.
    let mut pinned = gate_spec(90.0).with_coil(CoilId(5));
    pinned.position = v(0.1, 0.2, 0.064);
    pinned.params.height = Some(0.0);
    let set = MechSet::new(
        &[coil, bare, bare_coil, gate_spec(90.0), pinned],
        &PhysicsDefaults::builtin(),
    )
    .unwrap();
    assert_eq!(set.gate_state(0), Some((0.0, 0.0)));
    assert_eq!(set.gate_state(1), None);
    assert_eq!(set.gate_state(2), None);
    assert_eq!(set.gate_state(3), Some((0.0, 0.0)));
    let (pivot, axis) = set.gate_pivot_axis(3).unwrap();
    assert!((pivot - v(0.0, 0.0, 0.036)).length() < 1e-6, "{pivot}");
    assert!((axis - Vec3::X).length() < 1e-6, "{axis}");
    let (pivot, _) = set.gate_pivot_axis(4).unwrap();
    assert!((pivot - v(0.1, 0.2, 0.064)).length() < 1e-6, "{pivot}");
}

#[test]
fn table_values_are_bounds_checked() {
    let d = PhysicsDefaults::builtin();
    type Case = (fn(&mut MechSpec), &'static str);
    let cases: [Case; 10] = [
        (|s| s.params.radius = Some(0.0), "radius"),
        (|s| s.params.radius = Some(f32::NAN), "radius"),
        (|s| s.params.radius = Some(600.0), "radius"),
        (|s| s.params.length = Some(-1.0), "length"),
        (|s| s.params.height = Some(f32::INFINITY), "height"),
        (|s| s.params.height = Some(-1.0), "height"),
        (|s| s.params.thickness = Some(0.0), "thickness"),
        (|s| s.params.inertia_kg_m2 = Some(1.0e-12), "inertia_kg_m2"),
        (|s| s.params.damping_per_s = Some(-0.1), "damping_per_s"),
        (
            |s| s.params.friction_rad_s2 = Some(f32::NAN),
            "friction_rad_s2",
        ),
    ];
    for (f, name) in cases {
        let mut s = gate_spec(90.0);
        f(&mut s);
        let e = MechSet::new(&[gate_spec(90.0), s], &d).err().unwrap();
        assert_eq!(e, MechError::BadParameter { mech: 1, name });
    }
    let mut heavy = gate_spec(90.0);
    heavy.params.inertia_kg_m2 = Some(2.0);
    assert!(MechSet::new(&[heavy], &d).is_err());
}

/// One way: along `u` the ball passes (switch closes, flap swings and
/// returns to rest); against `u` it bounces back from a flap that never
/// moves, with the steel-on-steel restitution as from a fixed bar.
#[test]
fn ball_passes_one_way_and_is_blocked_the_other() {
    for pitch in [0.0f32, 6.5] {
        // Up a 6.5° table a ball needs about 0.3 m/s at the flap to climb
        // the 30 mm under it; slower ones roll back (and are then blocked).
        let slowest = if pitch > 0.0 { 0.6 } else { 0.3 };
        for speed in [slowest, 1.0, 2.5] {
            // Along u (+y, up the table).
            let mut t = Table::new(&[gate_spec(90.0)], world(&[]), pitch);
            let h = t.ball(0.0, -0.025, v(0.0, speed, 0.0));
            let mut closed = false;
            let mut peak = 0.0f32;
            // Passed: the ball is clear of the flap on the far side (on a
            // pitched table a slow ball then rolls back and is blocked).
            let clear = 0.030 + radius(STEEL);
            let mut passed = false;
            for _ in 0..1500 {
                t.tick();
                closed |= t.closed(GATE_SW);
                peak = max_f32(peak, t.mechs.gate_state(0).unwrap().0);
                passed |= t.get(h).position.y > clear;
            }
            let b = t.get(h);
            println!(
                "pitch {pitch} speed {speed}: along u, passed {passed}, ball y {:.4} vy {:.3}, flap peak {:.3} rad",
                b.position.y, b.velocity.y, peak
            );
            assert!(passed, "ball did not pass");
            assert!(closed, "switch never closed");
            assert!(peak > GATE_SWITCH_ANGLE && peak <= GATE_OPEN_STOP);
            t.solver.remove_ball(h);
            for _ in 0..3000 {
                t.tick();
            }
            let (angle, omega) = t.mechs.gate_state(0).unwrap();
            assert_eq!(omega, 0.0, "flap still moving");
            assert!(angle < 0.02, "flap not back: {angle}");

            // Against u (the ball rolls down the table, −y).
            let mut t = Table::new(&[gate_spec(90.0)], world(&[]), pitch);
            let h = t.ball(0.0, 0.06, v(0.0, -speed, 0.0));
            let mut rebound = None;
            for _ in 0..400 {
                let before = t.get(h).velocity.y;
                t.tick();
                let (angle, omega) = t.mechs.gate_state(0).unwrap();
                assert_eq!((angle, omega), (0.0, 0.0), "blocked flap moved");
                let after = t.get(h).velocity.y;
                if rebound.is_none() && before < 0.0 && after > 0.0 {
                    rebound = Some(after / -before);
                }
                assert!(!t.closed(GATE_SW));
            }
            let r = rebound.expect("ball bounced");
            println!("pitch {pitch} speed {speed}: against u, rebound ratio {r:.4}");
            assert!(t.get(h).position.y > 0.0, "ball went through");
            if speed >= 1.0 {
                assert!((r - 0.60).abs() < 0.03, "rebound ratio {r}");
            }
        }
    }
}

/// Paper prediction (module docs): a ball at `v` on the flap's face at its
/// own centre height, 22.5 mm below the pin, keeps `(M − e·m_e)/(M + m_e)`
/// of its normal speed and swings the flap at `(1 + e)·M/(M + m_e)·v/ρ`.
#[test]
fn first_impact_matches_the_paper_prediction() {
    let m = 0.080f32;
    let rho = 0.036 - 0.0135;
    let inertia = frame_inertia(0.030, 0.040, 0.0016);
    let m_e = inertia / (rho * rho);
    let e = 0.60f32;
    let ratio = (m - e * m_e) / (m + m_e);
    let omega_per_v = (1.0 + e) * m / (m + m_e) / rho;
    println!("prediction: m_e {m_e:.6} kg, ball ratio {ratio:.4}, flap {omega_per_v:.2}·v rad/s");
    for speed in [0.5f32, 1.0, 2.0] {
        let mut t = Table::new(&[gate_spec(90.0)], world(&[]), 0.0);
        // Rolling: no floor friction before the impact.
        let h = t.ball(0.0, -0.03, v(0.0, speed, 0.0));
        let r = radius(STEEL);
        if let Some(b) = t.solver.ball_mut(h) {
            b.angular_velocity = v(-speed / r, 0.0, 0.0);
        }
        let mut hit = None;
        for _ in 0..100 {
            let before = t.get(h).velocity.y;
            t.tick();
            let (_, omega) = t.mechs.gate_state(0).unwrap();
            if omega > 0.0 {
                hit = Some((t.get(h).velocity.y / before, omega / before));
                break;
            }
        }
        let (r, w) = hit.expect("impact");
        println!(
            "speed {speed}: ball ratio {r:.4} (paper {ratio:.4}), flap {w:.2}·v (paper {omega_per_v:.2}·v)"
        );
        assert!((r - ratio).abs() < 0.01, "ball ratio {r} vs {ratio}");
        assert!(
            (w - omega_per_v).abs() < 0.05 * omega_per_v,
            "flap {w} vs {omega_per_v}"
        );
    }
}

/// Ball plus flap mechanical energy never rises. In free flight (no
/// floor, no gravity, the flap's hinge friction and damping on) and on a
/// flat table the check is strict per tick (f32 rounding only), for single
/// and repeated contacts. On a pitched table a slow ball that leans on the
/// flap while rolling on the floor is in two sustained contacts, and the
/// solver projects a few micrometres of penetration out at a sub-step
/// boundary (a 2.8 µm lift measured), which gravity's potential sees as a
/// one-tick rise that the next tick returns. There the per-tick rise is
/// bounded by gravity's work over a 10 µm projection (`M·|g|·10 µm` =
/// 7.8e-6 J), and the energy over the run falls.
#[test]
fn energy_never_rises() {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    let profiles: Vec<_> = builtin_profiles().collect();
    for speed in [0.2f32, 0.8, 2.0, 4.0] {
        let mut solver = BallSolver::new(cfg.clone(), &profiles);
        let mut mechs = MechSet::new(&[gate_spec(90.0)], &PhysicsDefaults::builtin()).unwrap();
        let world = pin_physics::world::StaticWorldBuilder::new().build();
        let mut b = Ball::new(STEEL, v(0.0, -0.03, 0.036 - 0.02));
        b.velocity = v(0.0, speed, 0.0);
        let h = solver.add_ball(b).unwrap();
        let mut events = BallEvents::new();
        let total = |s: &BallSolver, m: &MechSet| {
            ball_energy(s.ball(h).unwrap(), Vec3::ZERO) + m.gate_energy(0).unwrap()
        };
        // The first step sets the flap's gravity from the solver.
        mechs.step(&mut solver, &Geometry::new(&world), None, DT, &mut events);
        let start = total(&solver, &mechs);
        let mut e = start;
        let mut worst = f32::NEG_INFINITY;
        for _ in 0..400 {
            events.clear();
            mechs.step(&mut solver, &Geometry::new(&world), None, DT, &mut events);
            let now = total(&solver, &mechs);
            worst = max_f32(worst, now - e);
            e = now;
        }
        println!(
            "free flight {speed} m/s: energy {start:.6} -> {e:.6} J, largest rise {worst:.3e} J"
        );
        assert!(e < start);
        // f32 rounding of energies up to 0.64 J.
        assert!(
            worst <= 1e-7 * max_f32(start, 1.0),
            "energy rose by {worst} J"
        );
    }
    for pitch in [0.0f32, 6.5] {
        for (y0, vy) in [(-0.06f32, 0.4f32), (-0.06, 1.5), (-0.06, 3.0), (0.06, -1.5)] {
            let mut t = Table::new(&[gate_spec(90.0)], world(&[]), pitch);
            let g = t.solver.config().gravity;
            let h = t.ball(0.0, y0, v(0.0, vy, 0.0));
            // The first tick sets the flap's gravity from the solver.
            t.tick();
            let total = |t: &Table| ball_energy(&t.get(h), g) + t.mechs.gate_energy(0).unwrap();
            let mut energies = vec![total(&t)];
            for _ in 0..800 {
                t.tick();
                energies.push(total(&t));
            }
            let worst = energies
                .windows(2)
                .map(|w| w[1] - w[0])
                .fold(f32::NEG_INFINITY, max_f32);
            let (start, end) = (energies[0], energies[energies.len() - 1]);
            println!(
                "pitch {pitch} start ({y0}, {vy}): energy {start:.6} -> {end:.6} J, largest rise per tick {worst:.3e} J"
            );
            assert!(end < start);
            // f32 rounding of energies up to 0.4 J; on the pitched table
            // the projection bound.
            let bound = if pitch > 0.0 {
                0.080 * 9.81 * 1e-5
            } else {
                1e-7
            };
            assert!(worst <= bound, "energy rose by {worst} J in a tick");
        }
    }
}

/// In zero gravity, with no hinge friction or damping, a ball flying into
/// the flap transfers angular momentum about the hinge axis: the ball's
/// loss (orbital plus spin) equals the flap's gain, and the flap's gain
/// equals `I·Δω`.
#[test]
fn angular_momentum_about_the_hinge_is_conserved_in_the_impact() {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    let profiles: Vec<_> = builtin_profiles().collect();
    for speed in [0.5f32, 1.5, 3.0] {
        let mut solver = BallSolver::new(cfg.clone(), &profiles);
        let mut spec = gate_spec(90.0);
        spec.params.friction_rad_s2 = Some(0.0);
        spec.params.damping_per_s = Some(0.0);
        let inertia = frame_inertia(0.030, 0.040, 0.0016);
        let mut mechs = MechSet::new(&[spec], &PhysicsDefaults::builtin()).unwrap();
        let (pivot, axis) = mechs.gate_pivot_axis(0).unwrap();
        // No floor: free flight, 25 mm below the pin.
        let world = pin_physics::world::StaticWorldBuilder::new().build();
        let mut b = Ball::new(STEEL, v(0.0, -0.03, 0.036 - 0.025));
        b.velocity = v(0.0, speed, 0.0);
        let hb = solver.add_ball(b).unwrap();
        let ib = profiles[0].moment_of_inertia();
        let mb = profiles[0].mass_kg;
        let ball_l = |b: &Ball| {
            (b.position - pivot).cross(b.velocity * mb).dot(axis)
                + ib * b.angular_velocity.dot(axis)
        };
        let l0 = ball_l(solver.ball(hb).unwrap());
        let mut events = BallEvents::new();
        let mut done = false;
        for _ in 0..60 {
            events.clear();
            mechs.step(&mut solver, &Geometry::new(&world), None, DT, &mut events);
            let (angle, omega) = mechs.gate_state(0).unwrap();
            if omega > 0.0 {
                // Measure while the flap is free (before its open stop).
                assert!(angle < GATE_OPEN_STOP);
                let lb = ball_l(solver.ball(hb).unwrap());
                let lf = inertia * omega;
                let err = (lb + lf - l0).abs() / l0.abs();
                println!(
                    "speed {speed}: L ball {l0:.4e} -> {lb:.4e}, flap {lf:.4e}, relative error {err:.2e}"
                );
                assert!(err < 1e-4, "angular momentum error {err}");
                done = true;
                break;
            }
        }
        assert!(done, "no impact");
    }
}

/// f64 RK4 (1 µs) of the documented free swing,
/// `dω/dt = −κ·g·sin φ` (flat table, no friction or damping).
fn pendulum_reference(phi0: f64, w0: f64, kappa: f64, g: f64, t_end: f64) -> f64 {
    let f = |phi: f64, w: f64| (w, -kappa * g * libm::sin(phi));
    let h = 1.0e-6;
    let (mut phi, mut w) = (phi0, w0);
    for _ in 0..(t_end / h).round() as u64 {
        let (a1, b1) = f(phi, w);
        let (a2, b2) = f(phi + 0.5 * h * a1, w + 0.5 * h * b1);
        let (a3, b3) = f(phi + 0.5 * h * a2, w + 0.5 * h * b2);
        let (a4, b4) = f(phi + h * a3, w + h * b3);
        phi += h / 6.0 * (a1 + 2.0 * a2 + 2.0 * a3 + a4);
        w += h / 6.0 * (b1 + 2.0 * b2 + 2.0 * b3 + b4);
    }
    phi
}

/// The free swing converges to the exact pendulum as `dt` is halved: the
/// error at 0.5 ms and 0.25 ms shrinks (first order: about halves).
#[test]
fn free_swing_converges_with_finer_integration() {
    let kappa = frame_gravity_coeff(0.030, 0.040);
    let (phi0, w0, t_end) = (0.3f32, 8.0f32, 0.09f32);
    let reference = pendulum_reference(
        f64::from(phi0),
        f64::from(w0),
        f64::from(kappa),
        9.81,
        f64::from(t_end),
    );
    let mut errors = Vec::new();
    for dt in [1.0e-3f32, 0.5e-3, 0.25e-3] {
        let mut spec = gate_spec(90.0);
        spec.params.friction_rad_s2 = Some(0.0);
        spec.params.damping_per_s = Some(0.0);
        let mut mechs = MechSet::new(&[spec], &PhysicsDefaults::builtin()).unwrap();
        let mut s = solver(0.0);
        let world = world(&[]);
        let mut events = BallEvents::new();
        mechs.set_gate_state(0, phi0, w0);
        let n = (t_end / dt).round() as u32;
        for _ in 0..n {
            events.clear();
            mechs.step(&mut s, &Geometry::new(&world), None, dt, &mut events);
            let (angle, _) = mechs.gate_state(0).unwrap();
            assert!(angle > 0.0 && angle < GATE_OPEN_STOP, "touched a stop");
        }
        let (angle, _) = mechs.gate_state(0).unwrap();
        let err = (f64::from(angle) - reference).abs();
        println!("dt {dt}: angle {angle:.6} vs reference {reference:.6}, error {err:.3e}");
        errors.push(err);
    }
    assert!(errors[0] < 0.02, "1 ms error {}", errors[0]);
    assert!(errors[1] < 0.6 * errors[0], "{errors:?}");
    assert!(errors[2] < 0.6 * errors[1], "{errors:?}");
}

/// On a pitched table a flap facing up the table leans on its stop (it
/// rests at exactly 0); one facing down the table hangs plumb, open by the
/// pitch angle (within the stiction band).
#[test]
fn pitched_table_rest_positions() {
    let pitch = 6.5f32;
    let mut up = Table::new(&[gate_spec(90.0)], world(&[]), pitch);
    let mut down = Table::new(&[gate_spec(270.0)], world(&[]), pitch);
    down.mechs.set_gate_state(0, 0.4, 0.0);
    for _ in 0..4000 {
        up.tick();
        down.tick();
    }
    assert_eq!(up.mechs.gate_state(0), Some((0.0, 0.0)));
    let (angle, omega) = down.mechs.gate_state(0).unwrap();
    let kg = frame_gravity_coeff(0.030, 0.040) * 9.81;
    let band = libm::asinf(6.0 / kg);
    println!(
        "down-table flap rests at {:.3}° (pitch {pitch}°, band ±{:.3}°)",
        angle.to_degrees(),
        band.to_degrees()
    );
    assert_eq!(omega, 0.0);
    assert!((angle - pitch.to_radians()).abs() <= band + 1e-3, "{angle}");
}

const GATE_COIL: CoilId = CoilId(7);

fn coil_gate_spec(angle_deg: f32) -> MechSpec {
    gate_spec(angle_deg).with_coil(GATE_COIL)
}

/// Unpowered, a coil gate is the same flap as a gate without a coil: a
/// ball meets both identically (bit for bit), from either side.
#[test]
fn an_unpowered_coil_gate_is_the_one_way_flap() {
    for pitch in [0.0f32, 6.5] {
        for (y, vy) in [
            (-0.025f32, 1.0f32),
            (0.06, -1.0),
            (-0.025, 0.6),
            (0.06, -2.5),
        ] {
            let trace = |spec: MechSpec| {
                let mut t = Table::new(&[spec], world(&[]), pitch);
                let h = t.ball(0.0, y, v(0.0, vy, 0.0));
                let mut out = Vec::new();
                for _ in 0..1200 {
                    t.tick();
                    let b = t.get(h);
                    let (a, w) = t.mechs.gate_state(0).unwrap();
                    out.push((
                        b.position.to_array().map(f32::to_bits),
                        b.velocity.to_array().map(f32::to_bits),
                        a.to_bits(),
                        w.to_bits(),
                        t.closed(GATE_SW),
                    ));
                }
                out
            };
            let passive = trace(gate_spec(90.0));
            let coil = trace(coil_gate_spec(90.0));
            assert!(
                passive == coil,
                "pitch {pitch}, start y {y}, vy {vy}: the unpowered coil gate differs"
            );
        }
    }
}

/// An energised coil lifts the hanging flap to its open stop in its pull-in
/// time (20 ms, a little more against gravity) and holds it there without
/// a bounce; released, the flap falls back to rest.
#[test]
fn the_coil_lifts_the_flap_in_its_pull_in_time_and_holds_it() {
    for pitch in [0.0f32, 6.5] {
        let mut t = Table::new(&[coil_gate_spec(90.0)], world(&[]), pitch);
        for _ in 0..50 {
            t.tick();
        }
        let rest = t.mechs.gate_state(0).unwrap().0;
        t.mechs.hold_coil(GATE_COIL, true);
        let mut open_at = None;
        for k in 1..=200u32 {
            t.tick();
            let (a, w) = t.mechs.gate_state(0).unwrap();
            if open_at.is_none() && a >= GATE_OPEN_STOP {
                open_at = Some(k);
            }
            if let Some(k0) = open_at {
                assert_eq!(a, GATE_OPEN_STOP, "tick {k}: flap left the open stop");
                assert!(k == k0 || w == 0.0, "tick {k}: held flap moving at {w}");
            }
            assert_eq!(t.closed(GATE_SW), a >= GATE_SWITCH_ANGLE);
        }
        let ticks = open_at.expect("the coil opened the flap");
        let pull_in = ticks as f32 * DT;
        println!("pitch {pitch}: rest {rest:.4} rad, pull-in {pull_in:.3} s");
        assert!(
            (GATE_PULL_IN * 0.9..=GATE_PULL_IN * 1.2).contains(&pull_in),
            "pull-in {pull_in} s"
        );
        t.mechs.hold_coil(GATE_COIL, false);
        let mut back = None;
        for k in 1..=3000u32 {
            t.tick();
            let (a, _) = t.mechs.gate_state(0).unwrap();
            if back.is_none() && a < GATE_SWITCH_ANGLE {
                back = Some(k);
            }
        }
        let (a, w) = t.mechs.gate_state(0).unwrap();
        println!(
            "pitch {pitch}: switch opens {:?} ms after release; at rest {a:.4} rad",
            back
        );
        let back = back.expect("the flap fell back");
        assert!(back < 400, "fall back took {back} ms");
        assert_eq!(w, 0.0, "flap still moving");
        assert!((a - rest).abs() < 0.02, "flap at {a}, rest {rest}");
    }
}

/// With the coil held, a ball against `u` passes under the lifted flap;
/// once the coil is released and the flap has fallen back, it is blocked
/// again. A pulse opens the flap for its duration.
#[test]
fn a_powered_coil_gate_lets_a_ball_through_against_its_free_direction() {
    for pitch in [0.0f32, 6.5] {
        for speed in [0.5f32, 1.0, 2.5] {
            let run = |hold: bool| {
                let mut t = Table::new(&[coil_gate_spec(90.0)], world(&[]), pitch);
                t.mechs.hold_coil(GATE_COIL, hold);
                for _ in 0..50 {
                    t.tick();
                }
                let h = t.ball(0.0, 0.06, v(0.0, -speed, 0.0));
                let mut lowest = f32::MAX;
                for _ in 0..600 {
                    t.tick();
                    lowest = min_f32(lowest, t.get(h).position.y);
                }
                lowest
            };
            let held = run(true);
            let unpowered = run(false);
            println!(
                "pitch {pitch} speed {speed}: lowest y held {held:.4}, unpowered {unpowered:.4}"
            );
            assert!(held < -0.03, "held open but the ball did not pass: {held}");
            assert!(
                unpowered > 0.0,
                "unpowered but the ball passed: {unpowered}"
            );
        }
    }
    let mut t = Table::new(&[coil_gate_spec(90.0)], world(&[]), 6.5);
    for _ in 0..50 {
        t.tick();
    }
    t.mechs.fire_coil(GATE_COIL, 60);
    let mut open_ticks = 0;
    for _ in 0..1000 {
        t.tick();
        if t.mechs.gate_state(0).unwrap().0 >= GATE_OPEN_STOP {
            open_ticks += 1;
        }
    }
    println!("60 ms pulse: flap on the open stop for {open_ticks} ms");
    assert!((35..=45).contains(&open_ticks), "open {open_ticks} ms");
}

/// A flap whose free side faces down a pitched table hangs a little open,
/// towards balls that come up the table against `u`. Such a ball first
/// knocks the light flap onto its stop (keeping `(M − e·m_e)/(M + m_e)` of
/// its speed) and then rebounds from the flap pinned there as from a fixed
/// steel bar: about 0.58 of its speed, never stopping dead on the flap.
#[test]
fn a_ball_rebounds_from_a_flap_hanging_open_towards_it() {
    for speed in [0.5f32, 1.0, 2.0, 3.0] {
        let mut t = Table::new(&[gate_spec(270.0)], world(&[]), 6.5);
        for _ in 0..300 {
            t.tick();
        }
        let rest = t.mechs.gate_state(0).unwrap().0;
        assert!(rest > 0.05, "the flap hangs open down the table: {rest}");
        let h = t.ball(0.0, -0.06, v(0.0, speed, 0.0));
        let mut approach = None;
        let mut rebound = None;
        for _ in 0..400 {
            let before = t.get(h).velocity.y;
            t.tick();
            let now = t.get(h).velocity.y;
            let hit = t
                .events
                .as_slice()
                .iter()
                .any(|e| matches!(e, BallEvent::Impact { .. }));
            if hit && approach.is_none() {
                approach = Some(before);
            }
            if rebound.is_none() && before > 0.0 && now < 0.0 {
                rebound = Some(-now);
            }
        }
        let a = approach.expect("the ball met the flap");
        let r = rebound.expect("the ball bounced") / a;
        println!("speed {speed}: approach {a:.3} m/s, rebound ratio {r:.4}");
        assert!((0.55..=0.61).contains(&r), "rebound ratio {r}");
        assert!(t.get(h).position.y < 0.0, "the ball went through");
    }
}
