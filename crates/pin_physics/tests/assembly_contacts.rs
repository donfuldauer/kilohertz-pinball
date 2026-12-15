//! SPEC §2.2–2.5. Ball-free collisions between independently mounted
//! assemblies. Every trial runs through the solver's shared time line.
use glam::Vec3;
use pin_core::{Material, MaterialPair, PhysicsDefaults, SwitchId};
use pin_physics::{
    ball::{BallEvents, BallSolver, BallSolverConfig, Geometry, MovingBodies},
    mech::{SpringParams, SpringSet, TorsionParams},
    world::{StaticShape, StaticWorldBuilder},
};
use proptest::prelude::*;

const DT: f32 = 0.001;

fn slide(axis: Vec3, mass_kg: f32) -> SpringParams {
    SpringParams {
        axis,
        mass_kg,
        stiffness_n_m: 0.1,
        damping_ns_m: 0.,
        travel_m: 0.25,
    }
}

fn triangle(vertices: [Vec3; 3]) -> StaticShape {
    StaticShape::TriMesh {
        vertices: vertices.into(),
        indices: vec![[0, 1, 2]],
    }
}

// The sole leading point hits the broad plate strictly inside its
// triangle. No dependence on the choice of a face/face manifold point.
fn tip(at: Vec3) -> StaticShape {
    triangle([
        at,
        at + Vec3::new(-0.004, 0.003, 0.),
        at + Vec3::new(-0.004, -0.003, 0.),
    ])
}
fn plate(x: f32) -> StaticShape {
    triangle([
        Vec3::new(x, -0.08, -0.08),
        Vec3::new(x, 0.08, -0.08),
        Vec3::new(x, 0., 0.08),
    ])
}

fn solver(restitution: f32, friction: f32) -> BallSolver {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    cfg.pairs = vec![MaterialPair {
        materials: [Material::Steel, Material::Steel],
        restitution,
        friction,
    }];
    BallSolver::new(cfg, &[])
}

fn step(s: &mut SpringSet, solver: &mut BallSolver) {
    let world = StaticWorldBuilder::new().build();
    solver.step_with_bodies(&Geometry::new(&world), &mut [s], DT, &mut BallEvents::new());
}

fn add(s: &mut SpringSet, mass: f32, shape: StaticShape, layer: u8, e: Option<f32>) -> usize {
    let id = s.add_mount(slide(Vec3::X, mass)).unwrap();
    s.add_mesh(
        id,
        shape,
        layer,
        Material::Steel,
        e,
        Some(SwitchId(id as u16)),
    )
    .unwrap();
    id
}

fn two(gap: f32, m: [f32; 2], u: [f32; 2], e: f32) -> SpringSet {
    let mut s = SpringSet::default();
    add(&mut s, m[0], tip(Vec3::ZERO), 1, None);
    add(&mut s, m[1], plate(gap), 1, None);
    for i in 0..2 {
        s.apply_impulse(i, 0., Vec3::ZERO, Vec3::X * (m[i] * u[i]));
    }
    step(&mut s, &mut solver(e, 0.));
    s
}

#[test]
fn opposing_fast_surfaces_rebound_at_time_of_impact() {
    // A 60 mm gap closes at 120 m/s in 0.5 ms. In the second half
    // of this tick both surfaces must already be moving apart.
    let trial = || {
        let s = two(0.06, [0.2, 0.2], [70., -50.], 0.75);
        assert_eq!(s.impact_switches(), [3, 0, 0, 0]);
        let (xa, va) = s.state(0).unwrap();
        let (xb, vb) = s.state(1).unwrap();
        assert!(
            (va + 35.).abs() < 0.0001 && (vb - 55.).abs() < 0.0001,
            "{va}, {vb}"
        );
        assert!(
            (xa - 0.0175).abs() < 1e-5 && (xb - 0.0025).abs() < 1e-5,
            "{xa}, {xb}"
        );
        [xa, va, xb, vb].map(f32::to_bits)
    };
    let result = trial();
    for _ in 1..10 {
        assert_eq!(trial(), result);
    }
}

#[test]
fn sliding_friction_dissipates_energy_without_losing_linear_momentum() {
    let trial = |mu| {
        let mut s = SpringSet::default();
        for mesh in [tip(Vec3::ZERO), plate(0.001)] {
            let axes = [slide(Vec3::X, 0.2), slide(Vec3::Y, 0.2)];
            let i = s.add_suspension(Vec3::ZERO, 0.2, &axes, &[]).unwrap();
            s.add_mesh(i, mesh, 1, Material::Steel, None, None).unwrap();
        }
        // Incoming normal and tangent speeds 2 and 4 m/s. Equal
        // masses and e=0.5 give Jn=0.3 N·s. With μ=0.2 the contact
        // slides throughout, so |Jt|=0.06 N·s.
        s.apply_impulse(0, 0., Vec3::ZERO, Vec3::new(0.4, 0.8, 0.));
        step(&mut s, &mut solver(0.5, mu));
        let v = |i| {
            Vec3::new(
                s.axis_state(i, 0).unwrap().1,
                s.axis_state(i, 1).unwrap().1,
                0.,
            )
        };
        assert!((v(0) + v(1) - Vec3::new(2., 4., 0.)).length() < 1e-5);
        assert!(
            (v(1) - Vec3::new(1.5, 1.5 * mu, 0.)).length() < 1e-4,
            "{:?}",
            v(1)
        );
        0.1 * (v(0).length_squared() + v(1).length_squared())
    };
    let loss = trial(0.) - trial(0.2);
    assert!((loss - 0.222).abs() < 1e-5, "{loss} J");
}

#[test]
fn off_axis_hit_conserves_spin_plus_orbital_angular_momentum() {
    let mut s = SpringSet::default();
    let inertia = 0.0002;
    let arm = 0.012;
    let gap = 0.001;
    let pivots = [Vec3::ZERO, Vec3::new(gap, arm, 0.)];
    let joints = [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| TorsionParams {
        axis,
        inertia_kg_m2: inertia,
        stiffness_nm_rad: 1e-5,
        damping_nms_rad: 0.,
        travel_rad: 1.,
    });
    let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| slide(axis, 0.2));
    for (pivot, mesh) in [(pivots[0], tip(Vec3::Y * arm)), (pivots[1], plate(gap))] {
        let i = s.add_suspension(pivot, 0.2, &axes, &joints).unwrap();
        s.add_mesh(i, mesh, 1, Material::Steel, None, None).unwrap();
    }
    s.apply_impulse(0, 0., Vec3::ZERO, Vec3::X * 0.4);
    step(&mut s, &mut solver(0.6, 0.));
    let impulse = 1.6 * 2. / (2. / 0.2 + arm * arm / inertia);
    let spin = s.angular_momentum(0).unwrap();
    assert!(
        (spin.z - arm * impulse).abs() < 1e-6,
        "{spin:?} vs {}",
        arm * impulse
    );
    let mut p = Vec3::ZERO;
    let mut l = Vec3::ZERO;
    for (i, pivot) in pivots.into_iter().enumerate() {
        let v = |k| s.axis_state(i, k).unwrap().1;
        let momentum = 0.2 * Vec3::new(v(0), v(1), v(2));
        p += momentum;
        l += s.angular_momentum(i).unwrap() + (pivot + s.offset(i)).cross(momentum);
    }
    assert!((p - 0.4 * Vec3::X).length() < 1e-5, "{p:?}");
    assert!(l.length() < 1e-6, "{l:?}");
}

#[test]
fn grazing_rest_and_disjoint_layers_never_fire() {
    // Two plates at rest touch. The next pair slides tangentially at
    // a 0.1 mm clearance. The third overlaps only in plan/layer space.
    for (separation, axis, layer) in [(0., Vec3::X, 1), (0.0001, Vec3::Y, 1), (0.001, Vec3::X, 2)] {
        let mut s = SpringSet::default();
        let a = s.add_mount(slide(axis, 0.2)).unwrap();
        s.add_mesh(a, plate(0.), 1, Material::Steel, None, Some(SwitchId(0)))
            .unwrap();
        add(&mut s, 0.2, plate(separation), layer, None);
        if separation > 0. {
            s.apply_impulse(0, 0., Vec3::ZERO, axis * 0.6);
        }
        let mut solver = solver(0.5, 0.4);
        for _ in 0..20 {
            step(&mut s, &mut solver);
            assert_eq!(s.impact_switches(), [0; 4]);
            assert_eq!(s.state(1), Some((0., 0.)));
        }
        if separation > 0. {
            assert!(s.state(0).unwrap().1 > 2.99);
        }
    }
}

#[test]
fn a_second_collision_in_one_tick_receives_the_first_impulse() {
    let mut s = SpringSet::default();
    for x in [0., 0.002, 0.004] {
        add(&mut s, 0.2, plate(x), 1, Some(1.));
    }
    s.apply_impulse(0, 0., Vec3::ZERO, 1.2 * Vec3::X);
    step(&mut s, &mut solver(0.3, 0.));
    assert_eq!(s.impact_switches(), [7, 0, 0, 0]);
    for i in 0..3 {
        let (x, v) = s.state(i).unwrap();
        assert!((x - 0.002).abs() < 1e-5, "body {i} traveled {x}");
        let expected = if i == 2 { 6. } else { 0. };
        assert!((v - expected).abs() < 1e-4, "body {i} velocity {v}");
    }
}

proptest! {
    #[test]
    fn free_pair_restitution_momentum_and_energy(
        a in 0.1f32..1., b in 0.1f32..1.,
        left in 0.5f32..25., right in -25.0f32..-0.5,
        fraction in 0.15f32..0.85, e in 0.1f32..1.
    ) {
        let u = left - right;
        let s = two(u * DT * fraction, [a, b], [left, right], e);
        let (x, v) = s.state(0).unwrap();
        let (y, w) = s.state(1).unwrap();
        let energy = a * v * v + b * w * w + 0.1 * (x * x + y * y);
        // The two spring impulses accumulated in 1 ms are each bounded
        // by k*dt*maximum travel/2, or 12.5 μN·s, plus f32 rounding.
        prop_assert_eq!(s.impact_switches(), [3, 0, 0, 0]);
        prop_assert!((a * v + b * w - a * left - b * right).abs() < 4e-5);
        prop_assert!((w - v - e * u).abs() < 0.0003);
        prop_assert!(energy <= (a * left * left + b * right * right) * 1.00001);
    }
}

#[test]
fn spinning_tip_strikes_a_resting_carriage_without_translation() {
    // A rotor tip traverses an arc of 1.5 mm in one tick. The centre
    // never approaches the plate. At impact the moment arm is the
    // y-coordinate of the tip on its circle, sqrt(r² - gap²).
    let r = 0.025;
    let gap = 0.00075;
    let inertia = 0.0002;
    let speed = 60.;
    let mut s = SpringSet::default();
    let i = s
        .add_suspension(
            Vec3::ZERO,
            0.2,
            &[],
            &[TorsionParams {
                axis: Vec3::Z,
                inertia_kg_m2: inertia,
                stiffness_nm_rad: 1e-5,
                damping_nms_rad: 0.,
                travel_rad: 1.,
            }],
        )
        .unwrap();
    s.add_mesh(
        i,
        tip(r * Vec3::Y),
        1,
        Material::Steel,
        Some(0.5),
        Some(SwitchId(0)),
    )
    .unwrap();
    add(&mut s, 0.2, plate(gap), 1, Some(0.8));
    s.apply_impulse(i, 0., r * Vec3::Y, (speed * inertia / r) * Vec3::X);
    step(&mut s, &mut solver(0.9, 0.));
    let arm = libm::sqrtf(r * r - gap * gap);
    // The softer of the two overrides (e=0.5) wins over the pair value.
    let j = 1.5 * arm * speed / (arm * arm / inertia + 1. / 0.2);
    let omega = s.angular_velocity(0).unwrap().z;
    let (x, v) = s.state(1).unwrap();
    assert_eq!(s.impact_switches(), [3, 0, 0, 0]);
    assert!((v - j / 0.2).abs() < 0.001, "plate {v} vs {}", j / 0.2);
    assert!(
        (omega + speed - arm * j / inertia).abs() < 0.02,
        "rotor {omega}"
    );
    let toi = libm::asinf(gap / r) / speed;
    assert!((x - v * (DT - toi)).abs() < 1e-5, "plate displacement {x}");
}

#[test]
fn coplanar_edge_impact_uses_in_plane_normal_but_a_slow_touch_does_not_score() {
    for speed in [0.04, 2.] {
        let mut s = SpringSet::default();
        let x = speed * 0.5 * DT;
        add(&mut s, 0.2, tip(Vec3::ZERO), 1, None);
        // Both triangles lie in the z=0 plane. Its normal cannot
        // oppose motion. Only the other triangle's leading edge can.
        let edge = triangle([
            Vec3::new(x, -0.02, 0.),
            Vec3::new(x + 0.01, 0., 0.),
            Vec3::new(x, 0.02, 0.),
        ]);
        add(&mut s, 0.2, edge, 1, None);
        s.apply_impulse(0, 0., Vec3::ZERO, (speed * 0.2) * Vec3::X);
        step(&mut s, &mut solver(0.5, 0.));
        let (_, v) = s.state(1).unwrap();
        // Even at zero restitution an equal-mass contact must transfer
        // at least half the closing speed to the second body.
        assert!(v >= speed * 0.499 && v <= speed * 0.751, "u={speed}, v={v}");
        assert_eq!(
            s.impact_switches(),
            [if speed < 0.05 { 0 } else { 3 }, 0, 0, 0]
        );
    }
}
