//! KP-268 (#648) and KP-270 (#651): the `ceramic/acrylic`, `ceramic/steel` and
//! `plastic/acrylic` rows of `physics_defaults.toml` reach the ball solver,
//! and contacts of steel balls do not depend on them.

#[path = "ball_util.rs"]
mod util;

use glam::Vec3;
use pin_core::ids::ProfileId;
use pin_core::profiles::BUILTIN_PROFILE_NAMES;
use pin_core::{Material, PhysicsDefaults};
use pin_physics::ball::{
    BallEvent, BallEvents, BallSolver, BallSolverConfig, Geometry, ImpactTarget,
};
use pin_physics::world::{ColliderHandle, StaticWorld, StaticWorldBuilder, layers};
use util::*;

const LOW_REM: ProfileId = ProfileId(1);

/// The pairs added by #648 and #651.
const NEW_PAIRS: [(Material, Material); 3] = [
    (Material::Plastic, Material::Acrylic),
    (Material::Ceramic, Material::Acrylic),
    (Material::Ceramic, Material::Steel),
];

/// Rebound over approach speed of a `profile` ball falling `height` metres
/// onto a horizontal `surface`, from its velocities at the ends of the ticks
/// before and after the bounce. Gravity adds 0.01 m/s in that tick, which is
/// at most 0.003 of the ratio at the heights used here.
fn drop_ratio(profile: ProfileId, surface: Material, height: f32) -> f32 {
    let mut b = StaticWorldBuilder::new();
    let floor = b.add_collider(
        cuboid(v(0.0, 0.0, -0.05), v(1.0, 1.0, 0.05)),
        layers::ALL,
        true,
    );
    let world = b.build();
    let geo = Geometry::new(&world);
    let mut s = solver();
    s.set_collider_material(floor, surface);
    let start = v(0.0, 0.0, radius(profile) + height);
    let h = s.add_ball(ball_at(profile, start, Vec3::ZERO)).unwrap();
    let mut ev = BallEvents::new();
    for _ in 0..1000 {
        let before = s.ball(h).unwrap().velocity.z;
        s.step(&geo, DT, &mut ev);
        let after = s.ball(h).unwrap().velocity.z;
        if after > 0.0 {
            assert!(before < 0.0, "the ball was falling");
            return after / -before;
        }
    }
    panic!("the ball did not bounce off {surface:?}");
}

/// Requirement 5a: a dropped ball rebounds with the decided restitution of
/// each new row (literals, so a changed row fails here too).
#[test]
fn dropped_balls_rebound_with_the_new_pair_restitution() {
    let rows = [
        ("ceramic_powerball", POWERBALL, Material::Acrylic, 0.50f32),
        ("ceramic_powerball", POWERBALL, Material::Steel, 0.65),
        // #651 requirement 5.
        ("uv_globall", GLOBALL, Material::Acrylic, 0.55),
    ];
    for (name, ball, surface, want) in rows {
        assert_eq!(profiles()[ball.index()].name, name);
        for height in [0.5f32, 1.0, 1.5] {
            let got = drop_ratio(ball, surface, height);
            println!("{name} on {surface:?} from {height} m: {got:.5} (row {want})");
            assert!(
                (got - want).abs() <= 0.005,
                "{name} on {surface:?} from {height} m: {got} vs {want}"
            );
        }
    }
}

/// The built-in defaults without the rows of [`NEW_PAIRS`].
fn defaults_without_new_pairs() -> PhysicsDefaults {
    let mut d = PhysicsDefaults::builtin();
    let all = d.material_pairs.len();
    d.material_pairs
        .retain(|p| !NEW_PAIRS.iter().any(|&(a, b)| p.matches(a, b)));
    assert_eq!(d.material_pairs.len(), all - NEW_PAIRS.len());
    d
}

/// Surface materials of the scene: floor, four walls, lid.
const SURFACES: [Material; 6] = [
    Material::Wood,
    Material::Steel,
    Material::Acrylic,
    Material::Rubber,
    Material::Plastic,
    Material::Acrylic,
];

/// A closed box with one collider per entry of [`SURFACES`].
fn mixed_box() -> (StaticWorld, [ColliderHandle; 6]) {
    let (inner, t) = (v(0.12, 0.12, 0.05), 0.05);
    let normals = [
        Vec3::NEG_Z,
        Vec3::NEG_X,
        Vec3::X,
        Vec3::NEG_Y,
        Vec3::Y,
        Vec3::Z,
    ];
    let mut b = StaticWorldBuilder::new();
    let handles = normals.map(|n| {
        let across = Vec3::ONE - n.abs();
        b.add_collider(
            cuboid(
                n * (inner + Vec3::splat(t)),
                across * (inner + Vec3::splat(2.0 * t)) + n.abs() * t,
            ),
            layers::ALL,
            true,
        )
    });
    (b.build(), handles)
}

/// What one run of the box scene did.
struct Run {
    /// Every ball state after every tick, as bits.
    ticks: Vec<Vec<u32>>,
    /// Impacts per entry of [`SURFACES`].
    surface_hits: [u32; 6],
    ball_hits: u32,
}

/// Four balls bounce in [`mixed_box`] for 3 s, kicked again every 250 ms.
fn run_scene(defaults: &PhysicsDefaults, balls: [ProfileId; 4]) -> Run {
    let (world, handles) = mixed_box();
    let geo = Geometry::new(&world);
    let mut s = BallSolver::new(BallSolverConfig::from_defaults(defaults), &profiles());
    for (h, m) in handles.into_iter().zip(SURFACES) {
        s.set_collider_material(h, m);
    }
    let handles_of_balls = [0usize, 1, 2, 3].map(|k| {
        let x = -0.06 + 0.04 * k as f32;
        s.add_ball(ball_at(balls[k], v(x, -0.5 * x, 0.0), Vec3::ZERO))
            .unwrap()
    });
    let mut run = Run {
        ticks: Vec::new(),
        surface_hits: [0; 6],
        ball_hits: 0,
    };
    let mut ev = BallEvents::new();
    for tick in 0..3000u32 {
        if tick % 250 == 0 {
            for (k, &h) in handles_of_balls.iter().enumerate() {
                let a = 1.3 * (tick / 250) as f32 + 1.7 * k as f32;
                let kick = v(2.0 * libm::cosf(a), 2.0 * libm::sinf(a), 1.6);
                s.apply_impulse(h, kick * profiles()[balls[k].index()].mass_kg);
            }
        }
        ev.clear();
        s.step(&geo, DT, &mut ev);
        assert_eq!(ev.dropped(), 0);
        for e in ev.as_slice() {
            match *e {
                BallEvent::Impact {
                    other: ImpactTarget::Collider(c),
                    ..
                } => {
                    let i = handles.iter().position(|&h| h == c).unwrap();
                    run.surface_hits[i] += 1;
                }
                BallEvent::Impact {
                    other: ImpactTarget::Ball(_),
                    ..
                } => run.ball_hits += 1,
                _ => {}
            }
        }
        run.ticks.push(state_bits(&s));
    }
    run
}

/// Requirement 5b: steel balls hitting steel, acrylic, wood, rubber, plastic
/// and each other move bit-identically with and without the new rows.
#[test]
fn steel_only_scene_is_bit_identical_without_the_new_rows() {
    assert_eq!(BUILTIN_PROFILE_NAMES[STEEL.index()], "standard_steel");
    assert_eq!(BUILTIN_PROFILE_NAMES[LOW_REM.index()], "low_rem_steel");
    let balls = [STEEL, LOW_REM, STEEL, LOW_REM];
    let with = run_scene(&PhysicsDefaults::builtin(), balls);
    let without = run_scene(&defaults_without_new_pairs(), balls);
    println!(
        "impacts per surface {:?}, between balls {}",
        with.surface_hits, with.ball_hits
    );
    for (m, hits) in SURFACES.iter().zip(with.surface_hits) {
        assert!(hits > 0, "no contact with {m:?}");
    }
    assert!(with.ball_hits > 0, "no contact between balls");
    assert_eq!(with.ticks.len(), without.ticks.len());
    for (tick, (a, b)) in with.ticks.iter().zip(&without.ticks).enumerate() {
        assert_eq!(a, b, "tick {tick}");
    }
}

/// The comparison above can see the new rows: with one ceramic or plastic ball
/// in the same scene, removing them changes the motion.
#[test]
fn the_same_scene_with_an_affected_ball_depends_on_the_new_rows() {
    for affected in [POWERBALL, GLOBALL] {
        let balls = [STEEL, LOW_REM, affected, STEEL];
        let with = run_scene(&PhysicsDefaults::builtin(), balls);
        let without = run_scene(&defaults_without_new_pairs(), balls);
        assert!(with.ticks != without.ticks, "{affected:?}");
    }
}
