//! KP-007 (#87) independent spec tests, REQ-FEEL-002 (SPEC §7.4a): the
//! physics checks that showed the solver correct, kept as regressions on
//! the shipped defaults:
//! (a) deck acceleration of a rolling ball within 0.1 % of
//!     5/7·g·(sin θ − c cos θ);
//! (b) slide-to-roll time within 5 % of 2v/(7 μ g cos θ);
//! (c) normal restitution within ±0.005 of the material-pair table for
//!     approaches of 0.1 m/s or more;
//! (d) no passive energy gain;
//! (e) free-flight energy drift at most 0.1 %;
//! (f) no tunnelling up to 20 m/s.
//!
//! Black-box: written from the #87 brief and the public rustdoc only.
//! Simulated time only; every scene is deterministic.

#[path = "spec_2_3_common.rs"]
mod common;
#[path = "spec_kp007_support/mod.rs"]
mod support;

use common::{DT, L, R, Scene, v};
use glam::{Quat, Vec3};
use pin_core::{FlipperConfig, Material, PhysicsDefaults};
use pin_physics::ball::{
    Ball, BallEvents, BallHandle, BallSolver, BallSolverConfig, ExternalForce, Geometry,
};
use pin_physics::flipper::FlipperTuning;
use pin_physics::world::{StaticShape, StaticWorld, StaticWorldBuilder, layers};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use support::{FID, left_cfg, set_with, shipped, sweep_side, touching_position};

/// Standard gravity used by the rigs (`common::table_gravity`), m/s².
const G: f64 = 9.81;

fn pitch_rad() -> f64 {
    f64::from(common::PITCH_DEG).to_radians()
}

/// Mass of the standard steel ball, kg.
fn ball_mass() -> f64 {
    f64::from(
        pin_core::builtin_profile("standard_steel")
            .expect("standard_steel")
            .mass_kg,
    )
}

/// A world of one box (top face at z = 0 when unrotated); returns the world
/// and the collider handle.
fn slab(half: Vec3) -> (StaticWorld, pin_physics::world::ColliderHandle) {
    let mut b = StaticWorldBuilder::new();
    let h = b.add_collider(
        StaticShape::Cuboid {
            center: v(0.0, 0.0, -half.z),
            half_extents: half,
            rotation: Quat::IDENTITY,
        },
        layers::ALL,
        true,
    );
    (b.build(), h)
}

/// Runs `ticks` steps of a solver without moving bodies, calling `each`
/// after every step with the 1-based tick index.
fn run(
    world: &StaticWorld,
    solver: &mut BallSolver,
    ticks: u32,
    mut each: impl FnMut(u32, &BallSolver) -> bool,
) {
    let mut ev = BallEvents::new();
    for k in 1..=ticks {
        ev.clear();
        let geo = Geometry::new(world);
        solver.step(&geo, DT, &mut ev);
        if !each(k, solver) {
            return;
        }
    }
}

/// Velocity of the ball's contact point with a deck of normal +z at rest.
fn slip(b: &Ball) -> Vec3 {
    b.velocity + b.angular_velocity.cross(v(0.0, 0.0, -R))
}

// --- (a) deck acceleration --------------------------------------------------

/// REQ-FEEL-002 (a): a ball rolling without slipping down the 6.5° deck
/// accelerates within 0.1 % of 5/7·g·(sin θ − c cos θ), c the shipped
/// `rolling_resistance`, measured over more than 1 m of travel.
#[test]
fn req_feel_002_a_deck_acceleration_of_rolling_ball() {
    let c = f64::from(shipped().rolling_resistance);
    let th = pitch_rad();
    let want = 5.0 / 7.0 * G * (libm::sin(th) - c * libm::cos(th));
    let (world, _) = slab(v(0.6, 1.6, 0.05));
    let mut solver = common::solver(common::table_gravity(Quat::IDENTITY));
    let y0 = 1.4f32;
    let h = solver
        .add_ball(common::ball(v(0.0, y0, R), Vec3::ZERO))
        .expect("ball");
    // Samples (time s, speed down the slope m/s, travel m).
    let mut samples: Vec<(f64, f64, f64)> = Vec::new();
    let mut max_slip = 0.0f32;
    run(&world, &mut solver, 4000, |k, s| {
        let b = s.ball(h).expect("ball");
        let travel = f64::from(y0 - b.position.y);
        samples.push((f64::from(k) * 1.0e-3, -f64::from(b.velocity.y), travel));
        if k > 20 {
            max_slip = pin_core::fmath::max_f32(max_slip, slip(b).length());
        }
        travel < 1.2
    });
    let start = samples[49];
    let end = *samples
        .iter()
        .find(|s| s.2 - start.2 >= 1.0)
        .expect("more than 1 m of travel");
    let a = (end.1 - start.1) / (end.0 - start.0);
    let rel = (a - want) / want;
    println!(
        "REQ-FEEL-002 (a): a = {a:.6} m/s² over {:.3} m, want {want:.6} (rel {rel:+.2e}), max slip {max_slip:.2e} m/s",
        end.2 - start.2
    );
    assert!(rel.abs() <= 1.0e-3, "deck acceleration {a} vs {want}");
}

// --- (b) slide-to-roll time ---------------------------------------------------

/// REQ-FEEL-002 (b): a ball launched sliding without spin across the 6.5°
/// deck (along x, level, so the downhill pull does not lie along the
/// launch) starts rolling within 5 % of 2v/(7 μ g cos θ), μ the steel–wood
/// pair friction, for 0.5, 1 and 2 m/s.
#[test]
fn req_feel_002_b_slide_to_roll_time() {
    let d = PhysicsDefaults::builtin();
    let mu = f64::from(
        d.material_pair(Material::Steel, Material::Wood)
            .expect("steel–wood pair")
            .friction,
    );
    let th = pitch_rad();
    let (world, _) = slab(v(1.6, 1.6, 0.05));
    let mut out = Vec::new();
    for v0 in [0.5f32, 1.0, 2.0] {
        let want = 2.0 * f64::from(v0) / (7.0 * mu * G * libm::cos(th));
        let mut solver = common::solver(common::table_gravity(Quat::IDENTITY));
        let h = solver
            .add_ball(common::ball(v(-1.2, 0.8, R), v(v0, 0.0, 0.0)))
            .expect("ball");
        let thr = 0.01 * v0;
        let mut prev = v0;
        let mut t_roll = None;
        run(&world, &mut solver, 2000, |k, s| {
            let sl = slip(s.ball(h).expect("ball")).length();
            if sl <= thr {
                // Linear interpolation of the threshold crossing in the tick.
                let frac = if prev > sl {
                    (prev - thr) / (prev - sl)
                } else {
                    1.0
                };
                t_roll = Some((f64::from(k - 1) + f64::from(frac)) * 1.0e-3);
                return false;
            }
            prev = sl;
            true
        });
        let t = t_roll.expect("ball starts rolling");
        let rel = (t - want) / want;
        println!(
            "REQ-FEEL-002 (b): v0 {v0} m/s: slide-to-roll {:.2} ms, want {:.2} ms (rel {rel:+.3})",
            t * 1.0e3,
            want * 1.0e3
        );
        if rel.abs() > 0.05 {
            out.push(format!("v0 {v0}: {t} s vs {want} s"));
        }
    }
    assert!(
        out.is_empty(),
        "slide-to-roll off by more than 5 %: {out:?}"
    );
}

// --- (c) normal restitution -----------------------------------------------------

const APPROACH: [f32; 5] = [0.1, 0.5, 1.0, 2.0, 5.0];

/// REQ-FEEL-002 (c): a standard steel ball meeting a static surface head-on
/// (no gravity, no spin) at 0.1, 0.5, 1, 2 and 5 m/s rebounds with the
/// pair-table restitution ±0.005: steel–wood (the playfield drop),
/// steel–steel and steel–plastic.
#[test]
fn req_feel_002_c_normal_restitution_matches_pair_table() {
    let d = PhysicsDefaults::builtin();
    let mut out = Vec::new();
    for m in [Material::Wood, Material::Steel, Material::Plastic] {
        let e = d
            .material_pair(Material::Steel, m)
            .expect("pair in table")
            .restitution;
        for u in APPROACH {
            let (world, handle) = slab(v(0.5, 0.5, 0.05));
            let mut solver = common::solver(Vec3::ZERO);
            solver.set_collider_material(handle, m);
            let h = solver
                .add_ball(common::ball(v(0.0, 0.0, R + 0.002), v(0.0, 0.0, -u)))
                .expect("ball");
            let mut bounced = 0u32;
            run(&world, &mut solver, 2000, |_, s| {
                if s.ball(h).expect("ball").velocity.z > 0.0 {
                    bounced += 1;
                }
                bounced < 5
            });
            let b = solver.ball(h).expect("ball");
            let got = b.velocity.z / u;
            println!("REQ-FEEL-002 (c): steel–{m:?} u {u} m/s: e {got:.5} (table {e})");
            assert!(bounced >= 5, "steel–{m:?} u {u}: no rebound");
            assert!(
                b.velocity.x == 0.0 && b.velocity.y == 0.0,
                "head-on stays head-on"
            );
            if (got - e).abs() > 0.005 {
                out.push(format!("steel–{m:?} u {u}: {got} vs {e}"));
            }
        }
    }
    assert!(out.is_empty(), "restitution off the pair table: {out:?}");
}

/// REQ-FEEL-002 (c): two standard steel balls meeting head-on (no gravity)
/// at a closing speed of 0.1–5 m/s separate with the steel ball-on-ball
/// restitution ±0.005.
#[test]
fn req_feel_002_c_ball_ball_restitution_matches_pair_table() {
    // Two balls use the ball-on-ball table (two hardened balls), not the
    // steel–steel material pair of a ball on a wire or guide.
    let e = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin())
        .ball_pairs
        .iter()
        .find(|p| p.matches(Material::Steel, Material::Steel))
        .expect("steel–steel")
        .restitution;
    assert_eq!(e, 0.90);
    let (world, _) = slab(v(0.01, 0.01, 0.01));
    let mut out = Vec::new();
    for u in APPROACH {
        let mut solver = common::solver(Vec3::ZERO);
        // Far above the tiny slab.
        let a = solver
            .add_ball(common::ball(v(-R - 0.002, 0.0, 1.0), v(u, 0.0, 0.0)))
            .expect("ball a");
        let b = solver
            .add_ball(common::ball(v(R + 0.002, 0.0, 1.0), Vec3::ZERO))
            .expect("ball b");
        let mut after = 0u32;
        run(&world, &mut solver, 2000, |_, s| {
            let (va, vb) = (s.ball(a).unwrap().velocity.x, s.ball(b).unwrap().velocity.x);
            if vb > va {
                after += 1;
            }
            after < 5
        });
        let (va, vb) = (
            solver.ball(a).unwrap().velocity.x,
            solver.ball(b).unwrap().velocity.x,
        );
        let got = (vb - va) / u;
        println!("REQ-FEEL-002 (c): ball–ball u {u} m/s: e {got:.5} (table {e})");
        if (got - e).abs() > 0.005 {
            out.push(format!("u {u}: {got} vs {e}"));
        }
    }
    assert!(out.is_empty(), "ball–ball restitution: {out:?}");
}

// --- (d) no passive energy gain ---------------------------------------------------

/// Total mechanical energy of a one-flipper scene, J: ball kinetic +
/// potential and bat kinetic (`common::energy`), minus the work the bat's
/// drive (coil and return spring) has done since `w0` (the spring's and
/// coil's potential; the bat has no gravity in the model).
fn mech_energy(s: &Scene, gravity: Vec3, inertia: f32, w0: f64) -> f64 {
    common::energy(s, gravity, &[inertia]) - (s.set.drive_work_j(FID) - w0)
}

/// Runs `ticks` ticks and returns the largest tick-to-tick increase of
/// [`mech_energy`] (J).
fn max_energy_gain(s: &mut Scene, gravity: Vec3, inertia: f32, ticks: u32) -> f64 {
    let w0 = s.set.drive_work_j(FID);
    let mut e_prev = mech_energy(s, gravity, inertia, w0);
    let mut worst = f64::NEG_INFINITY;
    for _ in 0..ticks {
        s.advance();
        let e = mech_energy(s, gravity, inertia, w0);
        assert!(e.is_finite(), "energy finite");
        let gain = e - e_prev;
        if gain > worst {
            worst = gain;
        }
        e_prev = e;
    }
    worst
}

fn flipper_scene(cfg: &FlipperConfig, gravity: Vec3) -> Scene {
    let mut s = Scene::new(
        common::table_world(Quat::IDENTITY),
        gravity,
        std::slice::from_ref(cfg),
    );
    s.set = set_with(std::slice::from_ref(cfg), FlipperTuning::default());
    s.advance();
    s
}

/// REQ-FEEL-002 (d): balls dropped and thrown on de-energised flippers (on
/// the 6.5° deck: onto the bat from above, against its upper side into the
/// rest stop, against its lower side knocking it up to the EOS stop) never
/// gain energy between ticks beyond 1e-6 J.
#[test]
fn req_feel_002_d_no_passive_energy_gain_deenergised_flipper() {
    let cfg = left_cfg([0.0, 0.0, 0.0]);
    let inertia = shipped().flipper_inertia;
    let g = common::table_gravity(Quat::IDENTITY);
    let mut out = Vec::new();
    // Dropped from above onto the bat (centre 40 mm above the bat's top).
    for f in [0.3f32, 0.6, 0.9] {
        let mut s = flipper_scene(&cfg, g);
        let pivot = s.set.pivot_m(FID).expect("pivot");
        let e = s.set.bat_direction(FID).expect("direction");
        let mut p = pivot + e * (f * L);
        p.z = FlipperTuning::default().bat_height_m + R + 0.040;
        s.solver
            .add_ball(common::ball(p, Vec3::ZERO))
            .expect("ball");
        let gain = max_energy_gain(&mut s, g, inertia, 1500);
        println!("REQ-FEEL-002 (d): drop at f {f}: max gain {gain:.3e} J");
        if gain > 1.0e-6 {
            out.push(format!("drop f {f}: {gain:e} J"));
        }
    }
    // Thrown at the upper side (into the rest stop) and the lower side
    // (knocks the bat up to its EOS stop).
    for (name, sign) in [("upper", 1.0f32), ("lower", -1.0)] {
        for u in [0.5f32, 1.0, 2.0, 4.0] {
            let mut s = flipper_scene(&cfg, g);
            let side = sweep_side(&s.set, &cfg) * sign;
            let p = touching_position(&s.set, &cfg, 0.6 * L, side, 0.010);
            s.solver.add_ball(common::ball(p, side * -u)).expect("ball");
            let gain = max_energy_gain(&mut s, g, inertia, 1500);
            println!("REQ-FEEL-002 (d): {name} side u {u}: max gain {gain:.3e} J");
            if gain > 1.0e-6 {
                out.push(format!("{name} u {u}: {gain:e} J"));
            }
        }
    }
    assert!(out.is_empty(), "passive energy gain: {out:?}");
}

/// REQ-FEEL-002 (d): a flipper raised and held, then released, falls back
/// onto a ball resting on a level deck in its path; from the release on the
/// total energy (with the drive's work counted) never increases between
/// ticks beyond 1e-6 J.
#[test]
fn req_feel_002_d_no_passive_energy_gain_released_flipper_on_resting_ball() {
    let cfg = left_cfg([0.0, 0.0, 0.0]);
    let inertia = shipped().flipper_inertia;
    let g = v(0.0, 0.0, -9.81);
    let mut out = Vec::new();
    for along in [0.8f32, 0.9] {
        let mut s = flipper_scene(&cfg, g);
        let pivot = s.set.pivot_m(FID).expect("pivot");
        let e_rest = s.set.bat_direction(FID).expect("direction");
        // Halfway into the sweep (25° from rest, the sweep's sense).
        let a = 25.0f32.to_radians() * cfg.sweep_angle_deg.signum();
        let (sa, ca) = (libm::sinf(a), libm::cosf(a));
        let dir = v(
            e_rest.x * ca - e_rest.y * sa,
            e_rest.x * sa + e_rest.y * ca,
            0.0,
        );
        s.set.set_energised(FID, true);
        for _ in 0..150 {
            s.advance();
        }
        assert!(!s.set.eos_closed(FID), "bat raised");
        let mut p = pivot + dir * (along * L);
        p.z = R;
        let h = s
            .solver
            .add_ball(common::ball(p, Vec3::ZERO))
            .expect("ball");
        for _ in 0..50 {
            s.advance();
        }
        let rest = s.ball(h).position;
        assert!(
            (rest - p).length() < 1.0e-3,
            "ball rests clear of the raised bat: moved {}",
            (rest - p).length()
        );
        s.set.set_energised(FID, false);
        let w0 = s.set.drive_work_j(FID);
        let mut e_prev = mech_energy(&s, g, inertia, w0);
        let mut worst = f64::NEG_INFINITY;
        let mut hit = false;
        for _ in 0..1500 {
            s.advance();
            hit |= s.hit(h, 0);
            let e = mech_energy(&s, g, inertia, w0);
            if e - e_prev > worst {
                worst = e - e_prev;
            }
            e_prev = e;
        }
        println!(
            "REQ-FEEL-002 (d): release onto ball at {along}·L: hit {hit}, max gain {worst:.3e} J"
        );
        assert!(hit, "the falling bat reaches the ball");
        if worst > 1.0e-6 {
            out.push(format!("{along}·L: {worst:e} J"));
        }
    }
    assert!(out.is_empty(), "passive energy gain: {out:?}");
}

// --- (e) free-flight energy drift --------------------------------------------------

/// A zero force that records the sub-step length `h` the solver passes to
/// force hooks (public `ExternalForce` API; `h = tick_dt / substeps`).
struct SubstepProbe(Arc<AtomicU32>);

impl ExternalForce for SubstepProbe {
    fn force(&mut self, _: BallHandle, _: &Ball, _: &pin_core::BallProfile, dt: f32) -> Vec3 {
        self.0.store(dt.to_bits(), Ordering::Relaxed);
        Vec3::ZERO
    }
}

/// REQ-FEEL-002 (e): free flight for at least 2 s in a world with no
/// geometry within 40 m (the only collider is a 2 cm box at (50, 50, 50) m),
/// gravity on (6.5° table gravity, 9.81 m/s²). Three launches: a toss
/// straight up against gravity at 10 m/s (still above its launch point
/// after 2 s, so the launch point is the lowest point of the flight), the
/// same toss with 1 m/s sideways and 50 rad/s of spin, and an oblique
/// launch at (1, 2, 5) m/s falling for 2.5 s.
///
/// Energy per tick (DECISIONS "#87 KP-007 tester — free-flight drift
/// measure"): translational + rotational kinetic energy plus potential
/// energy, with each velocity paired with the position of the same instant
/// (`x − v·h/2`, h the sub-step length read by a zero-force hook, as the
/// fixed-step integrator's velocity belongs to the middle of the sub-step's
/// displacement) and the potential's zero at the lowest point of the flight
/// (so the reference energy is the largest kinetic energy of the run and
/// the percentage does not depend on an arbitrary zero). Drift = largest
/// |E(t) − E(0)| / E(0): at most 0.1 %. The tick-end sampled value and the
/// drift relative to the launch kinetic energy are printed too.
#[test]
fn req_feel_002_e_free_flight_energy_drift() {
    let world = common::empty_world();
    let g = common::table_gravity(Quat::IDENTITY);
    let gn = f64::from(g.length());
    let up = -g.normalize();
    let side = up.cross(Vec3::X).normalize();
    let m = ball_mass();
    let inertia = 0.4 * m * f64::from(R) * f64::from(R);
    let mut out = Vec::new();
    for (v0, w0, ticks) in [
        (up * 10.0, Vec3::ZERO, 2000u32),
        (up * 10.0 + side, v(0.0, 0.0, 50.0), 2000),
        (v(1.0, 2.0, 5.0), Vec3::ZERO, 2500),
    ] {
        let mut solver = common::solver(g);
        let h_bits = Arc::new(AtomicU32::new(0));
        solver.add_external_force(Box::new(SubstepProbe(h_bits.clone())));
        let p0 = v(0.0, 0.0, 1.0);
        let mut b0 = common::ball(p0, v0);
        b0.angular_velocity = w0;
        let h = solver.add_ball(b0).expect("ball");
        let kinetic = |b: &Ball| {
            0.5 * m * f64::from(b.velocity.length_squared())
                + 0.5 * inertia * f64::from(b.angular_velocity.length_squared())
        };
        let height = |x: Vec3| f64::from(up.dot(x - p0));
        // (kinetic, height of the same instant, height at the tick's end).
        let mut samples = vec![(kinetic(&b0), 0.0f64, 0.0f64)];
        run(&world, &mut solver, ticks, |_, s| {
            let b = s.ball(h).expect("ball stays");
            let sub = f32::from_bits(h_bits.load(Ordering::Relaxed));
            let same = b.position - b.velocity * (0.5 * sub);
            samples.push((kinetic(b), height(same), height(b.position)));
            true
        });
        assert_eq!(samples.len() as u32, ticks + 1, "ball stays airborne");
        let low = samples
            .iter()
            .fold(f64::INFINITY, |a, s| if s.1 < a { s.1 } else { a });
        let energy = |s: &(f64, f64, f64), hgt: f64| s.0 + m * gn * (hgt - low);
        let e0 = energy(&samples[0], 0.0);
        let k0 = samples[0].0;
        let (mut drift, mut drift_end, mut drift_launch) = (0.0f64, 0.0f64, 0.0f64);
        for smp in &samples {
            let d = (energy(smp, smp.1) - e0).abs();
            let d_end = (energy(smp, smp.2) - e0).abs();
            drift = if d / e0 > drift { d / e0 } else { drift };
            drift_end = if d_end / e0 > drift_end {
                d_end / e0
            } else {
                drift_end
            };
            drift_launch = if d / k0 > drift_launch {
                d / k0
            } else {
                drift_launch
            };
        }
        println!(
            "REQ-FEEL-002 (e): v0 {v0}, ω0 {w0}, {ticks} ms, lowest {low:.3} m: drift {drift:.3e} \
             (tick-end sampling {drift_end:.3e}; relative to launch kinetic energy {drift_launch:.3e})"
        );
        if drift > 1.0e-3 {
            out.push(format!("v0 {v0}: {drift:e}"));
        }
    }
    assert!(out.is_empty(), "free-flight drift above 0.1 %: {out:?}");
}

// --- (f) no tunnelling --------------------------------------------------------------

const SPEEDS: [f32; 6] = [1.0, 2.0, 5.0, 10.0, 15.0, 20.0];

/// REQ-FEEL-002 (f): a ball fired at a 1 mm thick static wall at 1–20 m/s
/// (no gravity) never reaches the far side.
#[test]
fn req_feel_002_f_no_tunnelling_through_thin_wall() {
    let mut b = StaticWorldBuilder::new();
    b.add_collider(
        StaticShape::Cuboid {
            center: Vec3::ZERO,
            half_extents: v(0.0005, 0.2, 0.2),
            rotation: Quat::IDENTITY,
        },
        layers::ALL,
        true,
    );
    let world = b.build();
    for u in SPEEDS {
        let mut solver = common::solver(Vec3::ZERO);
        let h = solver
            .add_ball(common::ball(v(-0.1, 0.01, 0.0), v(u, 0.0, 0.0)))
            .expect("ball");
        let ticks = (0.4 / u * 1000.0) as u32 + 50;
        let mut max_x = f32::NEG_INFINITY;
        run(&world, &mut solver, ticks, |_, s| {
            let x = s.ball(h).expect("ball").position.x;
            max_x = pin_core::fmath::max_f32(max_x, x);
            true
        });
        let end = solver.ball(h).expect("ball");
        println!(
            "REQ-FEEL-002 (f): wall u {u}: max x {max_x:.4} m, end x {:.4}, vx {:.3}",
            end.position.x, end.velocity.x
        );
        assert!(max_x < 0.0, "u {u}: centre reached x = {max_x}");
        assert!(
            end.position.x < 0.0 && end.velocity.x < 0.0,
            "u {u}: rebounds"
        );
    }
}

/// (along, perpendicular) of `p` relative to flipper 0's current bat axis,
/// perpendicular positive on the sweep side.
fn bat_local(s: &Scene, cfg: &FlipperConfig, p: Vec3) -> (f32, f32) {
    let pivot = s.set.pivot_m(FID).expect("pivot");
    let side = sweep_side(&s.set, cfg);
    let e = s.set.bat_direction(FID).expect("direction");
    let d = p - pivot;
    (d.dot(e), d.dot(side))
}

/// REQ-FEEL-002 (f): a ball fired at a flipper bat (energised and held at
/// EOS, and de-energised at rest), at either face, at 1–20 m/s (no
/// gravity, level deck) never crosses the bat: between two ticks with the
/// ball centre over the bat's length its side never flips; where the hit
/// presses the bat into a stop (upper face at rest, lower face at EOS) the
/// ball ends on its own side, moving away.
#[test]
fn req_feel_002_f_no_tunnelling_through_flipper_bat() {
    let cfg = left_cfg([0.0, 0.0, 0.0]);
    let mut out = Vec::new();
    for energised in [false, true] {
        for (face, sign) in [("upper", 1.0f32), ("lower", -1.0)] {
            for u in SPEEDS {
                let mut s = flipper_scene(&cfg, Vec3::ZERO);
                if energised {
                    s.set.set_energised(FID, true);
                    for _ in 0..150 {
                        s.advance();
                    }
                    assert!(!s.set.eos_closed(FID), "held at EOS");
                }
                let side = sweep_side(&s.set, &cfg) * sign;
                let p = touching_position(&s.set, &cfg, 0.5 * L, side, 0.060);
                let h = s.solver.add_ball(common::ball(p, side * -u)).expect("ball");
                let (_, perp0) = bat_local(&s, &cfg, p);
                let s0 = perp0.signum();
                let mut prev = bat_local(&s, &cfg, p);
                let ticks = (0.3 / u * 1000.0) as u32 + 100;
                let mut crossed = None;
                for k in 1..=ticks {
                    s.advance();
                    let now = bat_local(&s, &cfg, s.ball(h).position);
                    let over = |a: f32| (0.0..=L).contains(&a);
                    if crossed.is_none() && over(prev.0) && over(now.0) && now.1.signum() != s0 {
                        crossed = Some(k);
                    }
                    prev = now;
                }
                let end = s.ball(h);
                let (_, perp_end) = bat_local(&s, &cfg, end.position);
                let stop_backed = (face == "upper") != energised;
                println!(
                    "REQ-FEEL-002 (f): bat energised {energised} {face} face u {u}: crossed {crossed:?}, end perp {:.4} m",
                    perp_end
                );
                if let Some(k) = crossed {
                    out.push(format!(
                        "energised {energised} {face} u {u}: crossed at tick {k}"
                    ));
                }
                if stop_backed && (perp_end.signum() != s0 || end.velocity.dot(side) <= 0.0) {
                    out.push(format!(
                        "energised {energised} {face} u {u}: ends at perp {perp_end}, v·side {}",
                        end.velocity.dot(side)
                    ));
                }
            }
        }
    }
    assert!(out.is_empty(), "tunnelling: {out:?}");
}
