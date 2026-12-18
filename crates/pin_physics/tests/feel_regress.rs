//! REQ-FEEL-002 (SPEC §7.4a): the physics checks that showed the solver
//! correct, kept in CI as regressions on the shipped defaults:
//!
//! * (a) deck acceleration of a rolling ball within 0.1 % of
//!   5/7·g·(sin θ − c cos θ);
//! * (b) slide-to-roll time within 5 % of 2v/(7 μ g cos θ);
//! * (c) normal restitution within ±0.005 of the material-pair table for
//!   approach speeds of 0.1 m/s or more;
//! * (d) no passive energy gain (ball and de-energised flippers, a released
//!   flipper falling, a ball dropped onto flippers, the end stops);
//! * (e) free-flight energy drift at most 0.1 %;
//! * (f) no tunnelling up to 20 m/s (ball against a wall and a flipper bat).

#[path = "flipper_util.rs"]
mod util;

use glam::{Quat, Vec3};
use pin_core::BallProfile;
use pin_core::fmath::max_f64;
use pin_core::ids::ProfileId;
use pin_core::{Material, PhysicsDefaults};
use pin_physics::ball::{
    Ball, BallEvents, BallHandle, BallSolver, BallSolverConfig, ExternalForce, Geometry,
    MovingBodies,
};
use pin_physics::world::{StaticShape, StaticWorld, StaticWorldBuilder, layers};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use util::*;

const G: f32 = 9.81;
const PITCH_DEG: f32 = 6.5;

fn solver_config() -> BallSolverConfig {
    BallSolverConfig::from_defaults(&PhysicsDefaults::builtin())
}

fn radius(profile: ProfileId) -> f32 {
    profiles()[profile.index()].radius_m()
}

/// A slab whose top face is the plane through the origin with normal
/// `rot · z`; returns the world, its collider and the normal.
fn slab(rot: Quat) -> (StaticWorld, pin_physics::world::ColliderHandle, Vec3) {
    let mut b = StaticWorldBuilder::new();
    let c = b.add_collider(
        StaticShape::Cuboid {
            center: rot * v(0.0, 0.0, -0.05),
            half_extents: v(3.0, 3.0, 0.05),
            rotation: rot,
        },
        layers::ALL,
        true,
    );
    (b.build(), c, rot * Vec3::Z)
}

/// Mechanical energy of one ball in gravity `g`: kinetic (linear and
/// rotational) plus potential `−m g·x`.
fn ball_energy(s: &BallSolver, h: BallHandle, g: Vec3) -> f64 {
    let b = s.ball(h).expect("ball");
    let p = &s.profiles()[b.profile.index()];
    let m = f64::from(p.mass_kg);
    0.5 * m * b.velocity.as_dvec3().length_squared()
        + 0.5 * f64::from(p.moment_of_inertia()) * b.angular_velocity.as_dvec3().length_squared()
        - m * g.as_dvec3().dot(b.position.as_dvec3())
}

// --------------------------------------------- (a) deck acceleration

/// REQ-FEEL-002 (a): a steel ball released on the 6.5° deck rolls with
/// acceleration 5/7·g·(sin θ − c cos θ) within 0.1 %, with the default
/// rolling resistance and with none. The acceleration is the least-squares
/// slope of the velocity along the slope over 0.1–1.5 s (the integrator's
/// velocity is exact for a constant acceleration, its position carries a
/// half-tick offset).
#[test]
fn req_feel_002_a_deck_acceleration_within_0_1_percent() {
    let theta = PITCH_DEG.to_radians();
    let rot = Quat::from_rotation_x(theta);
    for c_roll in [solver_config().rolling_resistance, 0.0] {
        let (world, _, n) = slab(rot);
        let geo = Geometry::new(&world);
        let mut cfg = solver_config();
        cfg.rolling_resistance = c_roll;
        let mut s = BallSolver::new(cfg, &profiles());
        let r = radius(STEEL);
        let start = rot * v(0.0, 2.5, r);
        let h = s.add_ball(Ball::new(STEEL, start)).unwrap();
        let down = rot * v(0.0, -1.0, 0.0);
        let mut ev = BallEvents::new();
        let (mut st, mut sv, mut stt, mut stv, mut k) = (0.0f64, 0.0, 0.0, 0.0, 0.0);
        for tick in 1..=1500u32 {
            s.step(&geo, DT, &mut ev);
            let b = s.ball(h).unwrap();
            assert!(b.position.dot(n) > r - 1.0e-4, "ball left the deck");
            if tick >= 100 {
                let t = f64::from(tick) * f64::from(DT);
                let vel = f64::from(b.velocity.dot(down));
                st += t;
                sv += vel;
                stt += t * t;
                stv += t * vel;
                k += 1.0;
            }
        }
        let a = (k * stv - st * sv) / (k * stt - st * st);
        let th = f64::from(theta);
        let want = 5.0 / 7.0 * f64::from(G) * (libm::sin(th) - f64::from(c_roll) * libm::cos(th));
        let err = (a - want) / want;
        println!(
            "c = {c_roll}: a = {a:.6} m/s² (5/7 g (sin θ − c cos θ) = {want:.6}), error {:+.4} %",
            err * 100.0
        );
        assert!(err.abs() <= 1.0e-3, "c = {c_roll}: error {err}");
    }
}

// --------------------------------------------- (b) slide-to-roll

/// Time (s) until a ball launched at `speed` without spin on a flat floor
/// under normal gravity `g_n` rolls: the contact-point slip falls below
/// 0.1 % of the launch speed (linear interpolation within the tick).
fn slide_to_roll(profile: ProfileId, speed: f32, g_n: f32) -> f64 {
    let (world, _, _) = slab(Quat::IDENTITY);
    let geo = Geometry::new(&world);
    let mut cfg = solver_config();
    cfg.gravity = v(0.0, 0.0, -g_n);
    let mut s = BallSolver::new(cfg, &profiles());
    let r = radius(profile);
    let mut b = Ball::new(profile, v(-2.9, 0.0, r));
    b.velocity = v(speed, 0.0, 0.0);
    let h = s.add_ball(b).unwrap();
    let mut ev = BallEvents::new();
    let slip = |s: &BallSolver| {
        let b = s.ball(h).unwrap();
        f64::from((b.velocity + b.angular_velocity.cross(v(0.0, 0.0, -r))).length())
    };
    let mut prev = slip(&s);
    for tick in 1..=5000u32 {
        s.step(&geo, DT, &mut ev);
        let now = slip(&s);
        let limit = 1.0e-3 * f64::from(speed);
        if now <= limit {
            let frac = (prev - limit) / max_f64(prev - now, 1e-12);
            return (f64::from(tick) - 1.0 + frac.clamp(0.0, 1.0)) * f64::from(DT);
        }
        prev = now;
    }
    panic!("never rolled");
}

/// REQ-FEEL-002 (b): slide-to-roll time within 5 % of 2v/(7 μ g cos θ) for
/// a steel ball on the playfield (steel–wood μ), for launch speeds
/// 0.5–5 m/s and normal loads g·cos θ for θ = 0° and the 6.5° deck (the
/// along-slope component left out so that the slip decays along one line,
/// as the formula assumes).
#[test]
fn req_feel_002_b_slide_to_roll_time_within_5_percent() {
    let d = PhysicsDefaults::builtin();
    let mu = f64::from(
        d.material_pair(Material::Steel, Material::Wood)
            .unwrap()
            .friction,
    );
    for theta_deg in [0.0f32, PITCH_DEG] {
        let cos = libm::cos(f64::from(theta_deg.to_radians()));
        let g_n = G * libm::cosf(theta_deg.to_radians());
        for speed in [0.5f32, 1.0, 2.0, 3.5, 5.0] {
            let t = slide_to_roll(STEEL, speed, g_n);
            let want = 2.0 * f64::from(speed) / (7.0 * mu * f64::from(G) * cos);
            let err = (t - want) / want;
            println!(
                "θ {theta_deg}°, {speed} m/s: slide-to-roll {:.2} ms (2v/(7 μ g cos θ) = {:.2} ms), error {:+.2} %",
                t * 1e3,
                want * 1e3,
                err * 100.0
            );
            assert!(err.abs() <= 0.05, "θ {theta_deg}, {speed} m/s: error {err}");
        }
    }
}

// --------------------------------------------- (c) normal restitution

/// Normal rebound speed over approach speed of a `profile` ball shot at a
/// `material` slab at `speed` along its normal, without gravity.
fn restitution(profile: ProfileId, material: Material, speed: f32) -> f32 {
    let (world, c, n) = slab(Quat::IDENTITY);
    let geo = Geometry::new(&world);
    let mut cfg = solver_config();
    cfg.gravity = Vec3::ZERO;
    let mut s = BallSolver::new(cfg, &profiles());
    if material != Material::Wood {
        s.set_collider_material(c, material);
    }
    let r = radius(profile);
    // Two ticks of travel before contact, so the impact falls mid-tick.
    let gap = speed * DT * 2.37;
    let mut b = Ball::new(profile, n * (r + gap));
    b.velocity = -n * speed;
    let h = s.add_ball(b).unwrap();
    let mut ev = BallEvents::new();
    for _ in 0..20 {
        s.step(&geo, DT, &mut ev);
    }
    s.ball(h).unwrap().velocity.dot(n) / speed
}

/// REQ-FEEL-002 (c): the rebound off a static surface matches the
/// material-pair restitution within ±0.005 for approach speeds from
/// 0.1 m/s up, for every pair a ball material meets in the table.
#[test]
fn req_feel_002_c_normal_restitution_matches_the_pair_table() {
    const STEEL_BALL: ProfileId = STEEL;
    const CERAMIC: ProfileId = ProfileId(2);
    const PLASTIC: ProfileId = ProfileId(3);
    const RESIN: ProfileId = ProfileId(6);
    let d = PhysicsDefaults::builtin();
    let cases = [
        (STEEL_BALL, Material::Rubber),
        (CERAMIC, Material::Rubber),
        (PLASTIC, Material::Rubber),
        (STEEL_BALL, Material::Wood),
        (CERAMIC, Material::Wood),
        (PLASTIC, Material::Wood),
        (STEEL_BALL, Material::Steel),
        (STEEL_BALL, Material::Plastic),
        (RESIN, Material::Wood),
        (STEEL_BALL, Material::Acrylic),
        // The remaining ball/surface combinations, so none falls back to
        // the profile's free restitution.
        (CERAMIC, Material::Steel),
        (CERAMIC, Material::Plastic),
        (CERAMIC, Material::Acrylic),
        (PLASTIC, Material::Plastic),
        (PLASTIC, Material::Acrylic),
        (RESIN, Material::Rubber),
        (RESIN, Material::Steel),
        (RESIN, Material::Plastic),
        (RESIN, Material::Acrylic),
    ];
    assert_eq!(cases.len(), d.material_pairs.len(), "every pair is covered");
    for (profile, material) in cases {
        let ball = profiles()[profile.index()].material;
        let e = d.material_pair(ball, material).unwrap().restitution;
        for speed in [0.1f32, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0] {
            let got = restitution(profile, material, speed);
            println!("{ball:?}–{material:?} at {speed} m/s: e = {got:.5} (table {e})");
            assert!(
                (got - e).abs() <= 0.005,
                "{ball:?}–{material:?} at {speed} m/s: {got} vs {e}"
            );
        }
    }
}

// --------------------------------------------- (d) passive energy

/// Energy audit of a flipper rig on the pitched playfield: ball mechanical
/// energy plus bat kinetic energy minus everything the drive (coil and
/// return spring) has put in since `from`, never above its value at `from`.
struct Audit {
    g: Vec3,
    start: f64,
    work0: f64,
    worst: f64,
}

impl Audit {
    fn total(rig: &Rig, balls: &[BallHandle], g: Vec3) -> (f64, f64) {
        let mut e = 0.0;
        for &h in balls {
            e += ball_energy(&rig.solver, h, g);
        }
        let mut work = 0.0;
        for i in 0..rig.flippers.len() {
            let id = rig.flippers.id_of(i).unwrap();
            e += rig.flippers.kinetic_energy_j(id);
            work += rig.flippers.drive_work_j(id);
        }
        (e, work)
    }

    fn new(rig: &Rig, balls: &[BallHandle], g: Vec3) -> Self {
        let (start, work0) = Self::total(rig, balls, g);
        Self {
            g,
            start,
            work0,
            worst: f64::NEG_INFINITY,
        }
    }

    /// Checks the current tick; `label` names the scene.
    fn check(&mut self, rig: &Rig, balls: &[BallHandle], label: &str) {
        let (e, work) = Self::total(rig, balls, self.g);
        let gain = e - (work - self.work0) - self.start;
        self.worst = max_f64(self.worst, gain);
        assert!(gain.is_finite(), "{label}: non-finite energy");
        assert!(
            gain <= 1.0e-4 + 1.0e-3 * self.start.abs(),
            "{label}, tick {}: energy gain {gain:.6} J",
            rig.tick
        );
    }
}

/// REQ-FEEL-002 (d): no passive energy gain with the retuned flippers.
/// Scenes on the 6.5° playfield: a ball dropped onto both resting flippers
/// (de-energised), a raised flipper released and falling back with a ball
/// on it, a ball rolling against de-energised flippers, and a bat thrown
/// onto its end and rest stops with no ball. The audited energy (ball
/// mechanical energy, bat kinetic energy, minus the drive's work) never
/// rises above its start.
#[test]
fn req_feel_002_d_no_passive_energy_gain() {
    let g = pitched_gravity(PITCH_DEG);
    let pair = || {
        [
            left_config(0, [-100.0, 0.0, 0.0]),
            right_config(1, [100.0, 0.0, 0.0]),
        ]
    };
    // Ball dropped onto the resting flippers, over several points of each
    // bat (left pivot at x = −100 mm, right at +100 mm, both at rest).
    for (pivot, rest) in [(-0.1f32, -30.0f32), (0.1, 210.0)] {
        for fraction in [0.3f32, 0.6, 0.9] {
            let mut rig = Rig::new(&pair());
            let over = v(pivot, 0.0, 0.0) + bat_dir(rest) * (BAT_LEN * fraction);
            let h = rig.add_ball(over + v(0.0, 0.0, 0.03 + 0.05), Vec3::ZERO);
            let mut audit = Audit::new(&rig, &[h], g);
            let mut hit = false;
            for _ in 0..1500 {
                rig.step();
                hit |= !rig.hits.is_empty();
                audit.check(&rig, &[h], "drop onto resting flippers");
            }
            assert!(hit, "the ball lands on the bat");
            println!(
                "drop onto the bat at {fraction} (pivot {pivot}): worst gain {:.2e} J",
                audit.worst
            );
        }
    }
    // Ball rolling down the table onto the de-energised flippers.
    for x in [-0.06f32, -0.02, 0.0, 0.04] {
        let mut rig = Rig::new(&pair());
        let h = rig.add_ball(v(x, 0.25, BALL_R), v(0.0, -1.5, 0.0));
        let mut audit = Audit::new(&rig, &[h], g);
        for _ in 0..2000 {
            rig.step();
            audit.check(&rig, &[h], "ball against de-energised flippers");
        }
        println!("roll at x = {x}: worst gain {:.2e} J", audit.worst);
    }
    // A raised flipper released with a ball resting on it: it falls back
    // under its return spring (the audit starts once the coil is off).
    for fraction in [0.3f32, 0.6, 0.9] {
        let mut rig = Rig::new(&[left_config(0, [0.0; 3])]);
        rig.flippers.set_energised(LEFT, true);
        for _ in 0..200 {
            rig.flippers.advance(DT);
        }
        let dir = bat_dir(20.0);
        let n = v(-dir.y, dir.x, 0.0);
        let h = rig.add_ball(
            dir * (BAT_LEN * fraction) + n * (0.011 + BALL_R + 0.002) + v(0.0, 0.0, BALL_R),
            Vec3::ZERO,
        );
        rig.run(5);
        rig.flippers.set_energised(LEFT, false);
        // The coil torque collapses with its fall time constant: audit from
        // the tick it is gone.
        while rig.flippers.coil_torque_nm(LEFT) > 0.0 {
            rig.step();
        }
        let mut audit = Audit::new(&rig, &[h], g);
        for _ in 0..1000 {
            rig.step();
            audit.check(&rig, &[h], "released flipper falling with a ball");
        }
        println!(
            "release with the ball at {fraction}: worst gain {:.2e} J",
            audit.worst
        );
    }
    // End stops, no ball: a flip, then the release; with the coil off the
    // bat's energy after each stop is at most what the spring gave it.
    let mut rig = Rig::new(&[left_config(0, [0.0; 3])]);
    rig.flippers.set_energised(LEFT, true);
    rig.run(60);
    rig.flippers.set_energised(LEFT, false);
    while rig.flippers.coil_torque_nm(LEFT) > 0.0 {
        rig.step();
    }
    let mut audit = Audit::new(&rig, &[], g);
    for _ in 0..500 {
        rig.step();
        audit.check(&rig, &[], "bat on its stops");
    }
    println!("stops: worst gain {:.2e} J", audit.worst);
}

// --------------------------------------------- (e) free-flight drift

/// A zero-force hook that records the length of the last sub-step.
struct SubstepProbe(Arc<AtomicU32>);

impl ExternalForce for SubstepProbe {
    fn force(&mut self, _: BallHandle, _: &Ball, _: &BallProfile, dt: f32) -> Vec3 {
        self.0.store(dt.to_bits(), Ordering::Relaxed);
        Vec3::ZERO
    }
}

/// REQ-FEEL-002 (e), with gravity: a steel ball in free flight on the
/// pitched table frame (no contact) keeps its mechanical energy within
/// 0.1 % of its launch kinetic energy over 0.5 s. The integrator is
/// symplectic Euler (velocity first, then position with the new velocity)
/// over sub-steps of length `h` (the solver splits a tick by speed), whose
/// positions sit half a sub-step behind its velocities; the energy pairs
/// each velocity with the position of the same instant, `x − v·h/2` (`h`
/// read by a zero-force hook; DECISIONS "#87 KP-007 — REQ-FEEL-002
/// measurement definitions"). The tick-sampled `½mv² − m g·x` (printed)
/// differs from it by the sampling offset `m g·v h/2`, which grows with
/// the fall speed and is not a drift of the solution.
#[test]
fn req_feel_002_e_free_flight_energy_drift_with_gravity_at_most_0_1_percent() {
    let world = StaticWorldBuilder::new().build();
    let geo = Geometry::new(&world);
    let g = pitched_gravity(PITCH_DEG);
    for (vel, spin) in [
        (v(0.0, 0.0, 3.0), Vec3::ZERO),
        (v(2.0, 5.0, 1.0), v(0.0, 0.0, 50.0)),
        (v(-4.0, 1.0, 2.5), v(100.0, -30.0, 0.0)),
        (v(8.0, -6.0, 0.5), v(-40.0, 200.0, 10.0)),
    ] {
        let mut cfg = solver_config();
        cfg.gravity = g;
        let mut s = BallSolver::new(cfg, &profiles());
        let mut b = Ball::new(STEEL, Vec3::ZERO);
        b.velocity = vel;
        b.angular_velocity = spin;
        let substep = Arc::new(AtomicU32::new(DT.to_bits()));
        s.add_external_force(Box::new(SubstepProbe(substep.clone())));
        let h = s.add_ball(b).unwrap();
        let mut ev = BallEvents::new();
        let p = &profiles()[STEEL.index()];
        let m = f64::from(p.mass_kg);
        let energy = |s: &BallSolver, staggered: bool| {
            let b = s.ball(h).unwrap();
            let step = f32::from_bits(substep.load(Ordering::Relaxed));
            let x = if staggered {
                b.position.as_dvec3() - b.velocity.as_dvec3() * (0.5 * f64::from(step))
            } else {
                b.position.as_dvec3()
            };
            0.5 * m * b.velocity.as_dvec3().length_squared()
                + 0.5
                    * f64::from(p.moment_of_inertia())
                    * b.angular_velocity.as_dvec3().length_squared()
                - m * g.as_dvec3().dot(x)
        };
        let ke0 = 0.5 * m * vel.as_dvec3().length_squared();
        let e0 = energy(&s, true);
        let n0 = energy(&s, false);
        let (mut worst, mut naive) = (0.0f64, 0.0f64);
        for _ in 0..500 {
            s.step(&geo, DT, &mut ev);
            worst = max_f64(worst, ((energy(&s, true) - e0) / ke0).abs());
            naive = max_f64(naive, ((energy(&s, false) - n0) / ke0).abs());
        }
        println!(
            "v {vel:?}, ω {spin:?}: energy drift {:.5} % of the launch kinetic energy (tick-sampled ½mv² − m g·x: {:.3} %)",
            worst * 100.0,
            naive * 100.0
        );
        assert!(worst <= 1.0e-3, "drift {worst}");
    }
}

/// REQ-FEEL-002 (e), with the Magnus hook: a spinning UV Glo-Ball in free
/// flight without gravity keeps its kinetic energy within 0.1 % over 1 s
/// (the Magnus force turns the velocity and does no work).
#[test]
fn req_feel_002_e_free_flight_energy_drift_with_magnus_at_most_0_1_percent() {
    const GLOBALL: ProfileId = ProfileId(3);
    let world = StaticWorldBuilder::new().build();
    let geo = Geometry::new(&world);
    for (vel, spin) in [
        (v(3.0, 0.0, 0.0), v(0.0, 0.0, 300.0)),
        (v(-2.0, 4.0, 1.0), v(150.0, 80.0, -200.0)),
        (v(8.0, -6.0, 0.5), v(-40.0, 400.0, 10.0)),
    ] {
        let mut cfg = solver_config();
        cfg.gravity = Vec3::ZERO;
        let mut s = BallSolver::new(cfg, &profiles());
        let _ = pin_physics::ball_ext::register_all(&mut s);
        let mut b = Ball::new(GLOBALL, Vec3::ZERO);
        b.velocity = vel;
        b.angular_velocity = spin;
        let h = s.add_ball(b).unwrap();
        let mut ev = BallEvents::new();
        let k0 = vel.as_dvec3().length_squared();
        let mut worst = 0.0f64;
        for _ in 0..1000 {
            s.step(&geo, DT, &mut ev);
            let k = s.ball(h).unwrap().velocity.as_dvec3().length_squared();
            worst = max_f64(worst, ((k - k0) / k0).abs());
        }
        let turned = s.ball(h).unwrap().velocity.angle_between(vel);
        println!(
            "Glo-Ball v {vel:?}, ω {spin:?}: kinetic energy drift {:.5} %, velocity turned {:.1}°",
            worst * 100.0,
            turned.to_degrees()
        );
        assert!(worst <= 1.0e-3, "drift {worst}");
    }
}

// --------------------------------------------- (f) no tunnelling

/// A 4 mm wall across x = 0.
fn thin_wall() -> StaticWorld {
    let mut b = StaticWorldBuilder::new();
    b.add_collider(
        StaticShape::Cuboid {
            center: Vec3::ZERO,
            half_extents: v(0.002, 1.0, 1.0),
            rotation: Quat::IDENTITY,
        },
        layers::ALL,
        true,
    );
    b.build()
}

/// REQ-FEEL-002 (f): no tunnelling up to 20 m/s. A ball shot at a 4 mm
/// wall at 1–20 m/s (several incidence angles and start phases) never
/// reaches the other side; a ball shot at the resting, the held and the
/// swinging flipper bat at 1–20 m/s never passes through the bat.
#[test]
fn req_feel_002_f_no_tunnelling_up_to_20_m_s() {
    let world = thin_wall();
    let geo = Geometry::new(&world);
    let r = radius(STEEL);
    for speed in (1..=20).map(|s| s as f32) {
        for angle_deg in [0.0f32, 30.0, 60.0] {
            for phase in [0.0f32, 0.31, 0.77] {
                let mut cfg = solver_config();
                cfg.gravity = Vec3::ZERO;
                let mut s = BallSolver::new(cfg, &profiles());
                let a = angle_deg.to_radians();
                let dir = v(libm::cosf(a), libm::sinf(a), 0.0);
                let start = v(-0.002 - r - (3.0 + phase) * speed * DT * dir.x, 0.0, 0.0);
                let mut b = Ball::new(STEEL, start);
                b.velocity = dir * speed;
                let h = s.add_ball(b).unwrap();
                let mut ev = BallEvents::new();
                for t in 0..40 {
                    s.step(&geo, DT, &mut ev);
                    let x = s.ball(h).unwrap().position.x;
                    assert!(
                        x < 0.0,
                        "{speed} m/s at {angle_deg}°, phase {phase}, tick {t}: through the wall (x = {x})"
                    );
                }
            }
        }
    }
    // Flipper bat, flat, no gravity: from the side its stop backs (held:
    // from below; resting: from above), and against the swinging bat.
    for speed in (1..=20).map(|s| s as f32) {
        for fraction in [0.2f32, 0.5, 0.85] {
            for case in 0..3 {
                let mut rig = Rig::with_world(
                    &[left_config(0, [0.0; 3])],
                    StaticWorldBuilder::new().build(),
                    Vec3::ZERO,
                );
                if case == 1 {
                    rig.flippers.set_energised(LEFT, true);
                    for _ in 0..200 {
                        rig.flippers.advance(DT);
                    }
                }
                let dir = rig.flippers.bat_direction(LEFT).unwrap();
                let n = Vec3::Z.cross(dir);
                let side = if case == 1 { -1.0 } else { 1.0 };
                let start = dir * (BAT_LEN * fraction) + n * (side * (0.03 + 3.3 * speed * DT));
                let h = rig.add_ball(start + v(0.0, 0.0, BALL_R), n * (-side * speed));
                if case == 2 {
                    rig.flippers.set_energised(LEFT, true);
                }
                for t in 0..60 {
                    rig.step();
                    let b = rig.ball(h);
                    let cp = rig.flippers.closest_point(0, 0.0, b.position).unwrap();
                    assert!(
                        cp.distance > BALL_R - 1.5e-3,
                        "{speed} m/s at {fraction}, case {case}, tick {t}: {} mm inside the bat",
                        (BALL_R - cp.distance) * 1e3
                    );
                    let d = rig.flippers.bat_direction(LEFT).unwrap();
                    let p = b.position - rig.flippers.pivot_m(LEFT).unwrap();
                    let along = p.dot(d);
                    if along > 0.25 * BAT_LEN && along < 0.75 * BAT_LEN {
                        let across = p.dot(Vec3::Z.cross(d));
                        assert!(
                            across * side > 0.0,
                            "{speed} m/s at {fraction}, case {case}, tick {t}: through the bat"
                        );
                    }
                }
            }
        }
    }
}
