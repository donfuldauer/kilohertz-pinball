//! Ball-on-ball contact fidelity: two balls (free or captive) rebound with
//! the ball-on-ball restitution, not with the restitution of a ball on a
//! steel wire; momentum is conserved and energy never grows; a captive ball
//! struck by a free ball slides and then rolls at 5/7 of the struck speed.
//!
//! The ball and material coefficients are engineering starting points (the
//! defaults in `physics_defaults.toml` and `DEFAULT_BALL_PAIRS`); these tests
//! read them from the configuration rather than repeating the numbers, except
//! for the steel-on-steel 0.90 that the ball-on-ball table was introduced for.

#[path = "ball_util.rs"]
mod util;

use glam::{DVec3, Vec3};
use pin_core::Material;
use pin_core::fmath::max_f64;
use pin_core::ids::ProfileId;
use pin_physics::ball::{BallEvents, BallSolver, DEFAULT_BALL_PAIRS, Geometry, NewtonChain};
use pin_physics::world::CubicSpline;
use util::*;

const CERAMIC: ProfileId = ProfileId(2);
const PLASTIC: ProfileId = ProfileId(3);
const RESIN: ProfileId = ProfileId(6);

/// Approach speeds of the sweeps, m/s. Restitution is ramped in from zero
/// below twice `IMPACT_REPORT_SPEED` (0.1 m/s), so every speed here gets the
/// full configured value.
const SPEEDS: [f32; 5] = [0.2, 0.5, 1.0, 2.0, 3.0];

/// Tolerance on a measured rebound ratio (the material-pair rebound checks
/// use the same).
const RATIO_TOL: f32 = 0.005;

fn profile_of(m: Material) -> ProfileId {
    match m {
        Material::Steel => STEEL,
        Material::Ceramic => CERAMIC,
        Material::Plastic => PLASTIC,
        Material::Resin => RESIN,
        _ => unreachable!("not a ball material"),
    }
}

fn mass(p: ProfileId) -> f64 {
    f64::from(profiles()[p.index()].mass_kg)
}

fn ball_pair_restitution(a: Material, b: Material) -> f32 {
    DEFAULT_BALL_PAIRS
        .iter()
        .find(|p| p.matches(a, b))
        .expect("every ball combination has a ball pair")
        .restitution
}

/// Ball `pa` moving along +x at `speed` hits ball `pb` at rest, offset
/// across the line of motion by `sin(angle)` of the radius sum (0: head on).
/// Returns (rebound ratio along the contact normal, momentum before and
/// after, angular momentum before and after, kinetic energy before and
/// after).
fn two_ball_hit(
    pa: ProfileId,
    pb: ProfileId,
    speed: f32,
    angle_deg: f32,
) -> (f32, [DVec3; 2], [DVec3; 2], [f64; 2]) {
    let world = empty_world();
    let geo = Geometry::new(&world);
    let mut s = solver_no_gravity();
    let sum = radius(pa) + radius(pb);
    let off = sum * libm::sinf(angle_deg.to_radians());
    let along = libm::sqrtf(sum * sum - off * off);
    // Impact a little over two ticks in, mid-tick.
    let start = speed * DT * 2.37;
    let a = s
        .add_ball(ball_at(pa, Vec3::ZERO, v(speed, 0.0, 0.0)))
        .unwrap();
    let b = s
        .add_ball(ball_at(pb, v(along + start, off, 0.0), Vec3::ZERO))
        .unwrap();
    let n = v(along, off, 0.0) / sum;
    let approach = (s.ball(a).unwrap().velocity - s.ball(b).unwrap().velocity).dot(n);
    let before = (momentum(&s), angular_momentum(&s), kinetic_energy(&s));
    let mut ev = BallEvents::new();
    for _ in 0..8 {
        ev.clear();
        s.step(&geo, DT, &mut ev);
    }
    let separation = (s.ball(b).unwrap().velocity - s.ball(a).unwrap().velocity).dot(n);
    (
        separation / approach,
        [before.0, momentum(&s)],
        [before.1, angular_momentum(&s)],
        [before.2, kinetic_energy(&s)],
    )
}

/// Two steel balls rebound at the steel ball-on-ball restitution 0.90, not
/// at the 0.60 of a steel ball on a steel wire, head on and oblique, at
/// 0.2–3 m/s; momentum and angular momentum are conserved and kinetic
/// energy does not grow.
#[test]
fn steel_balls_rebound_at_ball_on_ball_restitution() {
    assert_eq!(
        ball_pair_restitution(Material::Steel, Material::Steel),
        0.90
    );
    for speed in SPEEDS {
        for angle in [0.0f32, 30.0, 60.0] {
            let (ratio, p, l, e) = two_ball_hit(STEEL, STEEL, speed, angle);
            println!("steel–steel {speed} m/s at {angle}°: rebound ratio {ratio:.5}");
            assert!(
                (ratio - 0.90).abs() <= RATIO_TOL,
                "{speed} m/s at {angle}°: ratio {ratio}"
            );
            check_conservation(p, l, e, speed, &format!("{speed} m/s at {angle}°"));
        }
    }
}

/// Every combination of ball materials rebounds at its own ball-on-ball
/// restitution, with momentum, angular momentum and energy as above.
#[test]
fn every_ball_material_combination_rebounds_at_its_ball_pair() {
    for pair in DEFAULT_BALL_PAIRS {
        let [ma, mb] = pair.materials;
        let (pa, pb) = (profile_of(ma), profile_of(mb));
        for speed in SPEEDS {
            for angle in [0.0f32, 45.0] {
                let (ratio, p, l, e) = two_ball_hit(pa, pb, speed, angle);
                let what = format!("{ma:?}–{mb:?} {speed} m/s at {angle}°");
                println!(
                    "{what}: rebound ratio {ratio:.5} (table {})",
                    pair.restitution
                );
                assert!(
                    (ratio - pair.restitution).abs() <= RATIO_TOL,
                    "{what}: ratio {ratio}"
                );
                check_conservation(p, l, e, speed, &what);
            }
        }
    }
}

fn check_conservation(p: [DVec3; 2], l: [DVec3; 2], e: [f64; 2], speed: f32, what: &str) {
    let scale = max_f64(p[0].length(), 1e-9);
    assert!(
        (p[1] - p[0]).length() <= 1e-5 * scale,
        "{what}: momentum {:?} -> {:?}",
        p[0],
        p[1]
    );
    // Angular momentum about the centre of mass: lever arms are a few
    // centimetres.
    let lscale = scale * 0.1;
    assert!(
        (l[1] - l[0]).length() <= 1e-5 * lscale,
        "{what}: angular momentum {:?} -> {:?}",
        l[0],
        l[1]
    );
    assert!(
        e[1] <= e[0] * (1.0 + 1e-6),
        "{what} ({speed} m/s): energy {} -> {}",
        e[0],
        e[1]
    );
}

/// A straight 6 m path along +x through the origin (parameter 10), centres
/// at height `z`: long enough that a struck captive finishes its slide
/// before an end stop.
fn straight_path(z: f32) -> CubicSpline {
    let pts: Vec<Vec3> = (0..=20).map(|k| v(-3.0 + 0.3 * k as f32, 0.0, z)).collect();
    CubicSpline::interpolate(&pts).unwrap()
}

/// Captive ball kinetic energy `m (u²/2 + w²/5)` of chain 0, ball 0.
fn captive_energy(s: &BallSolver) -> f64 {
    let c = s.newton_chain(0);
    let (u, w) = (f64::from(c.ball_speed(0)), f64::from(c.ball_spin_speed(0)));
    mass(STEEL) * (0.5 * u * u + 0.2 * w * w)
}

/// A free steel ball hits a captive steel ball at rest (no gravity, so no
/// floor friction) along a contact normal at `angle` from the captive's
/// path: the relative speed along the normal reverses at the steel
/// ball-on-ball restitution, and the energy of both balls does not grow.
#[test]
fn free_ball_on_captive_ball_rebounds_at_ball_on_ball_restitution() {
    let world = empty_world();
    let geo = Geometry::new(&world);
    for speed in SPEEDS {
        for angle in [0.0f32, 25.0, 50.0] {
            let mut s = solver_no_gravity();
            s.add_newton_chain(NewtonChain::new(straight_path(0.0), STEEL, &[10.0]).unwrap());
            let q = s.newton_chain(0).ball_position(0);
            let n = v(
                libm::cosf(angle.to_radians()),
                libm::sinf(angle.to_radians()),
                0.0,
            );
            let gap = speed * DT * 2.37;
            let h = s
                .add_ball(ball_at(
                    STEEL,
                    q + n * (2.0 * radius(STEEL) + gap),
                    -n * speed,
                ))
                .unwrap();
            let e0 = kinetic_energy(&s) + captive_energy(&s);
            let mut ev = BallEvents::new();
            for _ in 0..6 {
                ev.clear();
                s.step(&geo, DT, &mut ev);
                let e = kinetic_energy(&s) + captive_energy(&s);
                assert!(
                    e <= e0 * (1.0 + 1e-6),
                    "{speed} m/s at {angle}°: {e0} -> {e}"
                );
            }
            let c = s.newton_chain(0);
            let captive_v = c.path().tangent(c.ball_t(0)).normalize_or_zero() * c.ball_speed(0);
            let sep = (s.ball(h).unwrap().velocity - captive_v).dot(n);
            let ratio = sep / speed;
            println!("free on captive {speed} m/s at {angle}°: rebound ratio {ratio:.5}");
            assert!(
                (ratio - 0.90).abs() <= RATIO_TOL,
                "{speed} m/s at {angle}°: ratio {ratio}"
            );
            assert_eq!(c.ball_spin_speed(0), 0.0, "the impact adds no spin");
        }
    }
}

/// On the playfield (gravity, a floor for the free ball, the captive's path
/// level): over a sweep of impact speeds and angles, the mechanical energy
/// of the free ball plus the captive ball never grows, through the impact
/// and the captive's slide; and a captive struck head on settles to rolling
/// at 5/7 of its struck speed.
#[test]
fn free_plus_captive_energy_never_grows_and_struck_captive_rolls_at_five_sevenths() {
    let world = floor_world();
    let geo = Geometry::new(&world);
    let r = radius(STEEL);
    let g = 9.81f64;
    for speed in SPEEDS {
        for angle in [0.0f32, 20.0, 40.0, 60.0] {
            let mut s = solver();
            s.add_newton_chain(NewtonChain::new(straight_path(r), STEEL, &[10.0]).unwrap());
            let q = s.newton_chain(0).ball_position(0);
            // The free ball rolls toward the captive from the -x side.
            let n = v(
                -libm::cosf(angle.to_radians()),
                libm::sinf(angle.to_radians()),
                0.0,
            );
            let gap = speed * DT * 2.37;
            let vel = -n * speed;
            let mut b = ball_at(STEEL, q + n * (2.0 * r + gap), vel);
            b.angular_velocity = Vec3::Z.cross(vel) / r;
            let h = s.add_ball(b).unwrap();
            let total = |s: &BallSolver| {
                let z = f64::from(s.ball(h).unwrap().position.z);
                kinetic_energy(s) + captive_energy(s) + mass(STEEL) * g * z
            };
            let e0 = total(&s);
            let mut prev = e0;
            let mut struck: Option<f32> = None;
            let mut rolled: Option<f32> = None;
            let mut ev = BallEvents::new();
            for tick in 0..800 {
                ev.clear();
                s.step(&geo, DT, &mut ev);
                let e = total(&s);
                let what = format!("{speed} m/s at {angle}° tick {tick}");
                assert!(
                    e <= prev + 1e-7 * max_f64(e0, 1e-3),
                    "{what}: {prev} -> {e}"
                );
                prev = e;
                let c = s.newton_chain(0);
                if struck.is_none() && c.ball_speed(0) != 0.0 {
                    struck = Some(c.ball_speed(0));
                }
                if struck.is_some() && rolled.is_none() && c.ball_speed(0) == c.ball_spin_speed(0) {
                    rolled = Some(c.ball_speed(0));
                }
            }
            let u0 = struck.expect("the captive was struck");
            let u1 = rolled.expect("the captive rolled again");
            println!(
                "{speed} m/s at {angle}°: captive struck to {u0:.4} m/s, rolls at {u1:.4} m/s ({:.4} of struck), energy {e0:.6} -> {prev:.6} J",
                u1 / u0
            );
            if angle == 0.0 {
                // Head on, nothing else touches the captive while it slides.
                assert!(
                    (u1 / u0 - 5.0 / 7.0).abs() <= 2e-3,
                    "{speed} m/s: rolls at {} of the struck speed",
                    u1 / u0
                );
            }
        }
    }
}
