//! Why the solver has no air drag: for the plastic ball (24 g, 27 mm), the
//! lightest built-in ball and the one drag affects most, quadratic drag
//! `a = −k·|v|·v`, `k = ρ·C_d·A/(2m)` = 6.73e-3 /m (`ρ` 1.2 kg/m³, `C_d`
//! 0.47), moves a flight's end point by less than the solver's own
//! integration error over the same flight, except on short fast flights
//! where both are a fraction of a millimetre.
//!
//! The flights are the extremes and the median of a survey of the shipped
//! tables (Apex Circuit, Sky Deck, Feature Lab, the grey box; the scripted
//! rhythm of the soak tests, three seeds, 120 s each: 2,981 free flights,
//! 459 of them by the plastic ball). Drag exceeded the integration error
//! in 3 of the 459 (5.3 to 6.1 m/s for 42 to 51 ms, by at most 0.16 mm);
//! the longest flight (2.15 m/s, 374 ms) moves 0.71 mm under drag against
//! a 1.81 mm integration error. On the steel ball (80 g) drag is 3.3 times
//! smaller. On the floor, drag on the rolling plastic ball is a resistance
//! `k·v²/g` = 6.9e-4·`v²` (in units of the rolling-resistance
//! coefficient): 0.0007 at 1 m/s and 0.0027 at 2 m/s, inside the range
//! the filmed rolling could not resolve (0 to 0.01; the default is
//! 0.002). This test re-measures the solver side of that comparison on
//! those flights launched 26° up (drag, then integration error, mm): 0.27
//! and 0.12 at 6.15 m/s for 47 ms; 0.24 and 0.13 at 5.27 m/s for 51 ms;
//! 1.71 and 1.84 at 2.15 m/s for 374 ms; 0.09 and 0.87 at 1.05 m/s for
//! 177 ms. Drag grows as `t²` and the error as `t`, so a flight longer than
//! about 0.4 s (none on the shipped tables) would tip the comparison.

use glam::Vec3;
use pin_core::PhysicsDefaults;
use pin_core::ids::ProfileId;
use pin_core::profiles::builtin_profiles;
use pin_physics::ball::{Ball, BallEvents, BallSolver, BallSolverConfig, Geometry};
use pin_physics::world::StaticWorldBuilder;

const K_PLASTIC: f64 = 0.5 * 1.2 * 0.47 * core::f64::consts::PI * 0.0135 * 0.0135 / 0.024;

fn norm(a: [f64; 3]) -> f64 {
    libm::sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2])
}

/// f64 RK4 (10 µs) end point of a flight from `p`, `v` for `t` s.
fn fly(p: [f64; 3], v: [f64; 3], g: [f64; 3], k: f64, t: f64) -> [f64; 3] {
    let n = libm::round(t / 1e-5) as usize;
    let h = t / n as f64;
    let acc = |v: [f64; 3]| {
        let s = norm(v);
        [
            g[0] - k * s * v[0],
            g[1] - k * s * v[1],
            g[2] - k * s * v[2],
        ]
    };
    let add =
        |a: [f64; 3], b: [f64; 3], c: f64| [a[0] + b[0] * c, a[1] + b[1] * c, a[2] + b[2] * c];
    let (mut p, mut v) = (p, v);
    for _ in 0..n {
        let a1 = acc(v);
        let v2 = add(v, a1, 0.5 * h);
        let a2 = acc(v2);
        let v3 = add(v, a2, 0.5 * h);
        let a3 = acc(v3);
        let v4 = add(v, a3, h);
        let a4 = acc(v4);
        for i in 0..3 {
            p[i] += h / 6.0 * (v[i] + 2.0 * v2[i] + 2.0 * v3[i] + v4[i]);
        }
        for i in 0..3 {
            v[i] += h / 6.0 * (a1[i] + 2.0 * a2[i] + 2.0 * a3[i] + a4[i]);
        }
    }
    p
}

#[test]
fn drag_is_below_the_integration_error_on_the_tables_flights() {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    let pitch = 6.5f32.to_radians();
    cfg.gravity = Vec3::new(0.0, -9.81 * libm::sinf(pitch), -9.81 * libm::cosf(pitch));
    let g = [0.0, f64::from(cfg.gravity.y), f64::from(cfg.gravity.z)];
    let profiles: Vec<_> = builtin_profiles().collect();
    let plastic = profiles
        .iter()
        .position(|p| p.name == "uv_globall")
        .expect("plastic ball");
    // (speed m/s, flight ms) from the survey, launched 26° up.
    for (speed, ms) in [
        (6.15f32, 47u32),
        (5.27, 51),
        (2.15, 374),
        (1.05, 177),
        (2.0, 11),
        (3.0, 53),
    ] {
        let mut solver = BallSolver::new(cfg.clone(), &profiles);
        let world = StaticWorldBuilder::new().build();
        let mut b = Ball::new(ProfileId(plastic as u16), Vec3::new(0.0, 0.0, 0.5));
        b.velocity = Vec3::new(0.0, speed * 0.9, speed * 0.436);
        let h = solver.add_ball(b).unwrap();
        let mut events = BallEvents::new();
        for _ in 0..ms {
            events.clear();
            solver.step(&Geometry::new(&world), 1e-3, &mut events);
        }
        let end = solver.ball(h).unwrap().position;
        let t = f64::from(ms) * 1e-3;
        let p0 = [0.0, 0.0, 0.5];
        let v0 = [0.0, f64::from(speed * 0.9), f64::from(speed * 0.436)];
        let exact = fly(p0, v0, g, 0.0, t);
        let dragged = fly(p0, v0, g, K_PLASTIC, t);
        let d = |a: [f64; 3], b: [f64; 3]| norm([a[0] - b[0], a[1] - b[1], a[2] - b[2]]) * 1e3;
        let int_err = d(
            [f64::from(end.x), f64::from(end.y), f64::from(end.z)],
            exact,
        );
        let drag = d(dragged, exact);
        println!(
            "{speed} m/s for {ms} ms: drag moves the end {drag:.3} mm, the solver's integration error {int_err:.3} mm"
        );
        // Long flights (where drag accumulates as t²): below the error.
        if ms >= 60 {
            assert!(drag < int_err, "{drag} vs {int_err}");
        }
        // Every surveyed flight: drag under a third of a millimetre or
        // under the error.
        assert!(drag < 0.3 || drag < int_err, "{drag} vs {int_err}");
    }
}
