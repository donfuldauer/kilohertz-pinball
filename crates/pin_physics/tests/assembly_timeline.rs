//! A ball, two initially stationary sliding plates and a second ball.
//! Both the first assembly cast and the second ball's initial cast miss.
//! A successful transfer in one step requires re-predicting both.
use glam::Vec3;
use pin_core::{Material, PhysicsDefaults, ProfileId, SwitchId, profiles::builtin_profile};
use pin_physics::{
    ball::{Ball, BallEvents, BallSolver, BallSolverConfig, Geometry},
    mech::{SpringParams, SpringSet},
    world::{StaticShape, StaticWorldBuilder},
};

#[test]
fn ball_to_plates_to_ball_in_one_tick() {
    let profile = builtin_profile("standard_steel").unwrap();
    let r = profile.diameter_m * 0.5;
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    let mut plates = SpringSet::default();
    for x in [0., 0.002] {
        let i = plates
            .add_mount(SpringParams {
                axis: Vec3::X,
                mass_kg: profile.mass_kg,
                stiffness_n_m: 0.1,
                damping_ns_m: 0.,
                travel_m: 0.02,
            })
            .unwrap();
        let shape = StaticShape::TriMesh {
            vertices: vec![
                Vec3::new(x, -0.03, -0.03),
                Vec3::new(x, 0.03, -0.03),
                Vec3::new(x, 0., 0.03),
            ],
            indices: vec![[0, 1, 2]],
        };
        plates
            .add_mesh(
                i,
                shape,
                1,
                Material::Steel,
                Some(1.),
                Some(SwitchId(i as u16)),
            )
            .unwrap();
    }
    let mut solver = BallSolver::new(cfg, &[profile]);
    let mut incoming = Ball::new(ProfileId(0), Vec3::X * (-r - 0.002));
    incoming.velocity = Vec3::X * 10.;
    let a = solver.add_ball(incoming).unwrap();
    let b = solver
        .add_ball(Ball::new(ProfileId(0), Vec3::X * (r + 0.004)))
        .unwrap();
    let world = StaticWorldBuilder::new().build();
    solver.step_with_bodies(
        &Geometry::new(&world),
        &mut [&mut plates],
        0.001,
        &mut BallEvents::new(),
    );
    // Identical masses and restitution one. At 0.2, 0.4 and 0.6 ms,
    // each object hands its entire velocity to its neighbour.
    assert_eq!(solver.assembly_events_last_step(), (1, false));
    assert_eq!(plates.impact_switches()[0], 3);
    assert!(solver.ball(a).unwrap().velocity.length() < 1e-4);
    let outgoing = solver.ball(b).unwrap();
    assert!((outgoing.velocity.x - 10.).abs() < 1e-4);
    assert!((outgoing.position.x - r - 0.008).abs() < 3e-5);
    for i in 0..2 {
        let (x, v) = plates.state(i).unwrap();
        assert!(
            (x - 0.002).abs() < 3e-5 && v.abs() < 1e-4,
            "plate {i}: {x}, {v}"
        );
    }
}

#[test]
fn dense_ball_free_chain_reports_event_limit_and_resets_each_tick() {
    use pin_physics::ball::MovingBodies;
    // Two ranks of twelve perfectly elastic equal masses exchange speeds.
    // Unconstrained, the 12 × 12 swaps would exceed the solver's 128 events.
    let mut plates = SpringSet::default();
    for n in 0..24 {
        let i = plates
            .add_mount(SpringParams {
                axis: Vec3::X,
                mass_kg: 0.1,
                stiffness_n_m: 0.1,
                damping_ns_m: 0.,
                travel_m: 0.05,
            })
            .unwrap();
        let x = (n as f32 - 11.5) * 0.001;
        let shape = StaticShape::TriMesh {
            vertices: vec![
                Vec3::new(x, -0.03, -0.03),
                Vec3::new(x, 0.03, -0.03),
                Vec3::new(x, 0., 0.03),
            ],
            indices: vec![[0, 1, 2]],
        };
        plates
            .add_mesh(i, shape, 1, Material::Steel, Some(1.), None)
            .unwrap();
        plates.apply_impulse(i, 0., Vec3::X * x, Vec3::X * if n < 12 { 2. } else { -2. });
    }
    let mut solver = BallSolver::new(
        BallSolverConfig::from_defaults(&PhysicsDefaults::builtin()),
        &[],
    );
    let world = StaticWorldBuilder::new().build();
    let geometry = Geometry::new(&world);
    solver.step_with_bodies(&geometry, &mut [&mut plates], 0.001, &mut BallEvents::new());
    assert_eq!(solver.assembly_events_last_step(), (128, true));
    solver.step_with_bodies(&geometry, &mut [], 0.001, &mut BallEvents::new());
    assert_eq!(solver.assembly_events_last_step(), (0, false));
}
