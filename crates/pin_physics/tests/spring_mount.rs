//! Finite mass, continuous relative motion and passive
//! linear and rotational compliance for a compound mesh.
use glam::Vec3;
use pin_core::{Material, PhysicsDefaults, ProfileId, SwitchId, profiles::builtin_profile};
use pin_physics::{
    ball::{Ball, BallEvents, BallSolver, BallSolverConfig, BodyCast, Geometry, MovingBodies},
    mech::{MechSet, SpringParams, SpringSet, TorsionParams},
    world::{StaticShape, StaticWorldBuilder},
};
use proptest::prelude::*;

const DT: f32 = 0.001;
fn params() -> SpringParams {
    SpringParams {
        axis: Vec3::X,
        mass_kg: 0.2,
        stiffness_n_m: 500.0,
        damping_ns_m: 2.0,
        travel_m: 0.05,
    }
}
fn plane(y: f32) -> StaticShape {
    StaticShape::TriMesh {
        vertices: vec![
            Vec3::new(0., y - 0.04, -0.04),
            Vec3::new(0., y + 0.04, -0.04),
            Vec3::new(0., y, 0.04),
        ],
        indices: vec![[0, 1, 2]],
    }
}
fn mounted(p: SpringParams) -> SpringSet {
    let mut s = SpringSet::default();
    let id = s.add_mount(p).unwrap();
    for (i, y) in [0.0, 0.1].into_iter().enumerate() {
        s.add_mesh(
            id,
            plane(y),
            1,
            Material::Rubber,
            Some(0.75),
            Some(SwitchId(63 + i as u16)),
        )
        .unwrap();
    }
    s
}
fn step(s: &mut SpringSet) {
    s.begin_tick(DT);
    s.end_tick(DT);
}

#[test]
fn equilibrium_and_damped_response_match_equation_of_motion() {
    let mut s = mounted(params());
    s.nudge(Vec3::Y);
    for _ in 0..100 {
        step(&mut s);
    }
    assert_eq!(s.state(0), Some((0., 0.)));
    s.nudge(-Vec3::X);
    // Free decay from x=0, v=1. λ=c/2m, ω²=k/m-λ².
    let omega = libm::sqrt(2500.0 - 25.0);
    let mut crossings = Vec::new();
    let mut prev = 0.;
    for i in 1..=1000 {
        step(&mut s);
        let t = i as f64 * 0.001;
        let x = s.state(0).unwrap().0;
        let exact = libm::exp(-5.0 * t) * libm::sin(omega * t) / omega;
        assert!(
            (f64::from(x) - exact).abs() < 0.00005,
            "t={t} x={x} expected={exact}"
        );
        if prev > 0. && x <= 0. {
            crossings.push(t);
        }
        prev = x;
    }
    let period = 2.0 * std::f64::consts::PI / omega;
    assert!(crossings.len() >= 7);
    for pair in crossings.windows(2) {
        assert!((pair[1] - pair[0] - period).abs() < 0.0011);
    }
}

#[test]
fn shared_impulses_stops_and_relative_motion_casts() {
    let mut s = mounted(SpringParams {
        travel_m: 0.002,
        ..params()
    });
    s.begin_tick(DT);
    s.apply_impulse(0, 0., Vec3::ZERO, Vec3::X * 0.8);
    assert_eq!(s.velocity_at(1, 0., Vec3::ZERO), Vec3::X * 4.);
    // Stationary ball on the second primitive. 1 mm gap closes in 250 µs.
    let cast = |x, v| match s.cast_sphere(1, 0., Vec3::new(x, 0.1, 0.), 0.01, Vec3::X * v, DT) {
        Some(BodyCast::Hit { time, .. }) => time,
        other => panic!("{other:?}"),
    };
    assert!((cast(0.011, 0.) - 0.00025).abs() < 1e-6);
    // The slide hits its stop at 500 µs. Only the ball moves after that.
    assert!((cast(0.015, -4.) - 0.00075).abs() < 1e-6);
    assert_eq!(s.velocity_at(0, DT, Vec3::ZERO), Vec3::ZERO);
    assert_eq!(s.inverse_mass_at(0, DT, Vec3::ZERO, Vec3::X), 0.);
    assert_eq!(s.inverse_mass_at(0, DT, Vec3::ZERO, -Vec3::X), 5.);
    s.apply_impulse(0, DT, Vec3::ZERO, Vec3::X);
    assert_eq!(s.velocity_at(1, DT, Vec3::ZERO), Vec3::ZERO);
    s.apply_impulse(1, DT, Vec3::ZERO, -Vec3::X * 0.2);
    assert_eq!(s.velocity_at(0, DT, Vec3::ZERO), -Vec3::X);
}

/// A stationary sphere 0.5 mm beyond the travel stop is never reached, from
/// whatever time in the tick the cast starts.
#[test]
fn cast_never_hits_beyond_the_travel_stop() {
    let travel_m = 0.002;
    let radius = 0.0135;
    let center = Vec3::X * (travel_m + radius + 5.0e-4);
    for i in 0..200 {
        let speed = 4.0 + i as f32 * 0.0173;
        let mut s = mounted(SpringParams {
            stiffness_n_m: 0.1,
            damping_ns_m: 0.0,
            travel_m,
            ..params()
        });
        s.nudge(Vec3::X * -speed);
        s.begin_tick(DT);
        for k in 1..50 {
            let time = k as f32 * 9.7e-6;
            let hit = s.cast_sphere(0, time, center, radius, Vec3::ZERO, DT - time);
            assert!(hit.is_none(), "speed {speed}, from {time}: {hit:?}");
        }
    }
}

#[test]
fn fast_ball_conserves_axial_momentum_and_rebounds_deterministically() {
    let trial = || {
        let p = SpringParams {
            stiffness_n_m: 0.1,
            damping_ns_m: 0.,
            ..params()
        };
        let mut s = mounted(p);
        let world = StaticWorldBuilder::new().build();
        let defaults = PhysicsDefaults::builtin();
        let mut cfg = BallSolverConfig::from_defaults(&defaults);
        cfg.gravity = Vec3::ZERO;
        let profile = builtin_profile("standard_steel").unwrap();
        let m = profile.mass_kg;
        let mut solver = BallSolver::new(cfg, &[profile]);
        let mut ball = Ball::new(ProfileId(0), Vec3::new(-0.04, 0.1, 0.));
        ball.velocity = 60. * Vec3::X;
        let h = solver.add_ball(ball).unwrap();
        let mut mechs = MechSet::new(&[], &defaults).unwrap();
        let mut events = BallEvents::new();
        let before = allocs();
        mechs.step_with_springs(
            &mut solver,
            &Geometry::new(&world),
            None,
            DT,
            &mut events,
            &mut s,
        );
        assert_eq!(allocs(), before);
        let v = solver.ball(h).unwrap().velocity.x;
        let (x, u) = s.state(0).unwrap();
        assert_eq!(s.impact_switches(), [0, 1, 0, 0]);
        assert!(v < 0. && u > 0. && x > 0.);
        assert!((m * v + p.mass_kg * u - 60. * m).abs() < 0.0001);
        assert!((u - v - 0.75 * 60.).abs() < 0.001);
        assert!(m * v * v + p.mass_kg * u * u < m * 60. * 60.);
        step(&mut s);
        assert_eq!(s.impact_switches(), [0; 4]);
        (x.to_bits(), v.to_bits(), u.to_bits())
    };
    assert_eq!(trial(), trial());
}

/// Two opposing assemblies on oblique guides and coupled hinges, so an
/// extreme cabinet velocity also reaches the pair casts and impulses.
#[test]
fn extreme_nudges_stay_finite_and_within_the_stops() {
    let hinge = |axis| TorsionParams {
        axis,
        inertia_kg_m2: 0.0002,
        stiffness_nm_rad: 0.6,
        damping_nms_rad: 0.012,
        travel_rad: 0.2,
    };
    for hinges in 0..=3 {
        let mut s = SpringSet::default();
        for (x, axis) in [(0., Vec3::ONE), (0.01, Vec3::new(-1., 1., 0.5))] {
            let guide = SpringParams { axis, ..params() };
            let id = s
                .add_suspension(
                    x * Vec3::X,
                    guide.mass_kg,
                    &[guide],
                    &[Vec3::X, Vec3::Y, Vec3::Z].map(hinge)[..hinges],
                )
                .unwrap();
            let StaticShape::TriMesh {
                mut vertices,
                indices,
            } = plane(0.)
            else {
                unreachable!()
            };
            vertices.iter_mut().for_each(|v| v.x = x);
            let mesh = StaticShape::TriMesh { vertices, indices };
            s.add_mesh(id, mesh, 1, Material::Rubber, None, None)
                .unwrap();
        }
        let world = StaticWorldBuilder::new().build();
        let mut solver = BallSolver::new(
            BallSolverConfig::from_defaults(&PhysicsDefaults::builtin()),
            &[],
        );
        let mut events = BallEvents::new();
        let m = f32::MAX;
        let kicks = [
            Vec3::splat(m),
            m * Vec3::X,
            -m * Vec3::X,
            Vec3::new(-m, m, m),
            1e20 * Vec3::Y,
            1e6 * Vec3::X,
        ];
        for tick in 0..60 {
            for k in 0..=tick % 3 {
                s.nudge(kicks[(tick + k) % kicks.len()]);
            }
            solver.step_with_bodies(&Geometry::new(&world), &mut [&mut s], DT, &mut events);
            for i in 0..s.len() {
                for a in 0..=hinges {
                    let (x, v) = s.axis_state(i, a).unwrap();
                    let limit = if a == 0 { 0.05 } else { 0.2 };
                    assert!(v.is_finite() && x.abs() <= limit, "{hinges}: {x}, {v}");
                }
                let (t, q) = s.pose(i);
                assert!(t.is_finite() && q.is_finite());
            }
        }
    }
}

proptest! {
    #[test]
    fn passive_energy_and_bounded_travel(speed in -5.0f32..5.0, k in 1.0f32..50000.0, damping in 0.0f32..100.0) {
        let p=SpringParams {stiffness_n_m:k,damping_ns_m:damping,..params()};
        let mut s=mounted(p);
        s.nudge(speed*Vec3::X);
        let mut energy=p.mass_kg*speed*speed;
        for _ in 0..128 {
            step(&mut s);
            let (x,v)=s.state(0).unwrap();
            let next=p.mass_kg*v*v + k*x*x;
            prop_assert!(x.abs() <= p.travel_m);
            prop_assert!(next<=energy+2e-6);
            energy=next;
        }
    }
}

#[test]
fn invalid_mount_bindings_and_triangles_fail_before_tick() {
    let mut s = SpringSet::default();
    for p in [
        SpringParams {
            axis: Vec3::ZERO,
            ..params()
        },
        SpringParams {
            mass_kg: f32::NAN,
            ..params()
        },
        SpringParams {
            travel_m: -1.,
            ..params()
        },
        SpringParams {
            stiffness_n_m: 100000.,
            ..params()
        },
        SpringParams {
            damping_ns_m: 101.,
            ..params()
        },
    ] {
        assert!(s.add_mount(p).is_err());
    }
    let id = s.add_mount(params()).unwrap();
    for mesh in [
        StaticShape::TriMesh {
            vertices: vec![],
            indices: vec![[0, 1, 2]],
        },
        StaticShape::TriMesh {
            vertices: vec![Vec3::ZERO; 3],
            indices: vec![[0, 1, 2]],
        },
    ] {
        assert!(
            s.add_mesh(id, mesh, 1, Material::Steel, None, None)
                .is_err()
        );
    }
    assert!(
        s.add_mesh(id, plane(0.), 1, Material::Steel, Some(1.1), None)
            .is_err()
    );
}

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
struct Counting;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn bump() {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: forwards to the system allocator, only adding a thread-local counter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> u64 {
    ALLOCS.with(Cell::get)
}

fn torsion() -> TorsionParams {
    TorsionParams {
        axis: Vec3::Z,
        inertia_kg_m2: 0.002,
        stiffness_nm_rad: 5.,
        damping_nms_rad: 0.02,
        travel_rad: 0.5,
    }
}

fn suspended(pivot: Vec3, linear: &[SpringParams], angular: &[TorsionParams]) -> SpringSet {
    let mut s = SpringSet::default();
    let id = s.add_suspension(pivot, 0.2, linear, angular).unwrap();
    for y in [0., 0.1] {
        s.add_mesh(
            id,
            plane(y),
            1,
            Material::Rubber,
            Some(0.75),
            Some(SwitchId(12)),
        )
        .unwrap();
    }
    s
}

#[test]
fn angular_period_and_decay_match_analytical_torsion_pendulum() {
    let mut s = suspended(Vec3::ZERO, &[], &[torsion()]);
    // An impulse through the joint has no moment. At a 100 mm arm it
    // supplies angular impulse 0.002 N·m·s, or one radian per second.
    s.apply_impulse(0, 0., Vec3::ZERO, Vec3::X);
    assert_eq!(s.axis_state(0, 0), Some((0., 0.)));
    s.apply_impulse(1, 0., Vec3::Y * 0.1, -0.02 * Vec3::X);
    let omega = libm::sqrt(2500. - 25.);
    let mut prev = 0.;
    let mut crossings = Vec::new();
    for i in 1..=1000 {
        step(&mut s);
        let t = i as f64 * 0.001;
        let (angle, _) = s.axis_state(0, 0).unwrap();
        let predicted = libm::exp(-5. * t) * libm::sin(omega * t) / omega;
        assert!((f64::from(angle) - predicted).abs() < 0.00005);
        if prev > 0. && angle <= 0. {
            crossings.push(t);
        }
        prev = angle;
    }
    assert!(crossings.len() >= 7);
    let period = 2. * std::f64::consts::PI / omega;
    for pair in crossings.windows(2) {
        assert!((pair[1] - pair[0] - period).abs() < 0.0011);
    }
}

#[test]
fn moving_rotating_mesh_meets_stationary_ball_and_respects_stops() {
    let mut s = suspended(
        Vec3::ZERO,
        &[],
        &[TorsionParams {
            travel_rad: 0.025,
            ..torsion()
        }],
    );
    s.begin_tick(DT);
    s.apply_impulse(1, 0., Vec3::Y * 0.1, Vec3::X);
    // Angular speed -50 rad/s. The face initially sits at x=0. Solve
    // dot(n(t),centre)=radius for its first touch before the stop.
    let center = Vec3::new(0.011, 0.1, 0.);
    let hit = s.cast_sphere(1, 0., center, 0.01, Vec3::ZERO, DT);
    let Some(BodyCast::Hit {
        time,
        point,
        normal,
    }) = hit
    else {
        panic!("{hit:?}")
    };
    let angle = -50. * time;
    // MovingBodies reports a hit as soon as the positive gap is within
    // BODY_SKIN. Require no penetration and check the point independently.
    let distance = libm::cosf(angle) * center.x + libm::sinf(angle) * center.y;
    assert!((0.0..=pin_physics::ball::BODY_SKIN).contains(&(distance - 0.01)));
    assert!((center - point - normal * distance).length() < 1e-7);
    assert_eq!(s.velocity_at(1, DT, point), Vec3::ZERO);
    assert_eq!(s.inverse_mass_at(1, DT, point, Vec3::X), 0.);
    assert!(s.inverse_mass_at(1, DT, point, -Vec3::X) > 0.);
    s.end_tick(DT);
    assert_eq!(s.axis_state(0, 0), Some((-0.025, 0.)));
    step(&mut s);
    assert!(s.axis_state(0, 0).unwrap().1 > 0.);
}

#[test]
fn off_centre_fast_impact_splits_into_translation_and_rotation_without_allocating() {
    let trial = || {
        let p = SpringParams {
            stiffness_n_m: 0.1,
            damping_ns_m: 0.,
            ..params()
        };
        let r = TorsionParams {
            stiffness_nm_rad: 0.001,
            damping_nms_rad: 0.,
            ..torsion()
        };
        let mut s = suspended(Vec3::ZERO, &[p], &[r]);
        let world = StaticWorldBuilder::new().build();
        let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
        cfg.gravity = Vec3::ZERO;
        let profile = builtin_profile("standard_steel").unwrap();
        let mass = profile.mass_kg;
        let mut solver = BallSolver::new(cfg, &[profile]);
        let mut ball = Ball::new(ProfileId(0), Vec3::new(-0.04, 0.1, 0.));
        ball.velocity = 60. * Vec3::X;
        let h = solver.add_ball(ball).unwrap();
        let mut events = BallEvents::new();
        let before = allocs();
        solver.step_with_bodies(&Geometry::new(&world), &mut [&mut s], DT, &mut events);
        assert_eq!(allocs(), before);
        let v = solver.ball(h).unwrap().velocity.x;
        let (x, u) = s.axis_state(0, 0).unwrap();
        let (angle, w) = s.axis_state(0, 1).unwrap();
        // J = (1+e)u / (1/m + 1/M + arm²/I), no friction head-on.
        let j = 1.75 * 60. / (1. / mass + 1. / p.mass_kg + 0.01 / r.inertia_kg_m2);
        assert!((v - (60. - j / mass)).abs() < 0.002, "{v}, {j}");
        assert!((u * p.mass_kg - j).abs() < 0.0001);
        assert!((w * r.inertia_kg_m2 + 0.1 * j).abs() < 0.0001);
        assert!(x > 0. && angle < 0.);
        assert_eq!(s.impact_switches(), [1 << 12, 0, 0, 0]);
        (v.to_bits(), x.to_bits(), angle.to_bits(), w.to_bits())
    };
    assert_eq!(trial(), trial());
}

#[test]
fn six_axis_velocity_and_impulse_follow_the_same_pose_derivative() {
    let pivot = Vec3::new(0., 0.02, 0.);
    let directions = [Vec3::X, Vec3::Y, Vec3::Z];
    let mut s = suspended(
        pivot,
        &directions.map(|axis| SpringParams { axis, ..params() }),
        &directions.map(|axis| TorsionParams { axis, ..torsion() }),
    );
    s.begin_tick(DT);
    let p = Vec3::new(0., 0.1, 0.);
    s.apply_impulse(1, 0., p, Vec3::new(0.3, 0.1, 0.25));
    s.apply_impulse(
        1,
        0.,
        Vec3::new(0.02, 0.08, 0.01),
        Vec3::new(-0.1, 0.08, 0.02),
    );
    s.end_tick(DT);
    for i in 0..6 {
        assert_ne!(s.axis_state(0, i).unwrap().0, 0.);
    }
    assert_eq!(s.axis_state(0, 6), None);
    let (t, r) = s.pose(0);
    let rotate = |p: Vec3| {
        let b = Vec3::new(r.x, r.y, r.z);
        p + 2. * b.cross(b.cross(p) + r.w * p)
    };
    assert!((rotate(pivot) + t - pivot - s.offset(0)).length() < 1e-6);
    let point = rotate(p) + t;
    s.begin_tick(DT);
    let v = s.velocity_at(1, 0., point);
    let dt = 0.00001;
    let projected = s.closest_point(1, dt, point + dt * v).unwrap();
    assert!(projected.distance < 1e-6);
    let d = Vec3::new(0.2, 0.3, 0.4).normalize();
    let mobility = s.inverse_mass_at(1, 0., point, d);
    s.apply_impulse(1, 0., point, d);
    let observed = (s.velocity_at(0, 0., point) - v).dot(d);
    assert!((observed - mobility).abs() < 0.0001);
    s.end_tick(DT);
    let mut prior = f32::INFINITY;
    for _ in 0..1000 {
        step(&mut s);
        let mut energy = 0.;
        for i in 0..6 {
            let (x, v) = s.axis_state(0, i).unwrap();
            let (mass, k, limit) = if i < 3 {
                (0.2, 500., 0.05)
            } else {
                (0.002, 5., 0.5)
            };
            assert!(x.abs() <= limit);
            energy += mass * v * v + k * x * x;
        }
        assert!(energy <= prior + 0.00001);
        prior = energy;
    }
}

#[test]
fn rejects_unstable_nonorthogonal_or_unbounded_suspensions() {
    let mut s = SpringSet::default();
    assert!(s.add_suspension(Vec3::ZERO, 0.2, &[], &[]).is_err());
    assert!(
        s.add_suspension(Vec3::ZERO, 0.2, &[params(); 2], &[])
            .is_err()
    );
    assert!(
        s.add_suspension(Vec3::ZERO, 0.2, &[], &[torsion(); 2])
            .is_err()
    );
    for axis in [
        TorsionParams {
            axis: Vec3::ZERO,
            ..torsion()
        },
        TorsionParams {
            travel_rad: f32::NAN,
            ..torsion()
        },
        TorsionParams {
            inertia_kg_m2: 1e-6,
            ..torsion()
        },
        TorsionParams {
            damping_nms_rad: 2.,
            ..torsion()
        },
    ] {
        assert!(s.add_suspension(Vec3::ZERO, 0.2, &[], &[axis]).is_err());
    }
    assert!(s.is_empty());
}
