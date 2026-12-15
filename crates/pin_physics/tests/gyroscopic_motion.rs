//! SPEC §2.4. Exercise the suspension using only world-space impulses
//! and published poses. The reference solves Euler's equations in the
//! body frame, independent of the joint coordinates and solver.
use glam::{DVec3, Vec3};
use pin_physics::{
    ball::MovingBodies,
    mech::{SpringSet, TorsionParams},
    quat_ops::mul_vec3,
    world::StaticShape,
};
use proptest::prelude::*;

const MOMENTS: Vec3 = Vec3::new(0.012, 0.017, 0.023);
const SPIN: Vec3 = Vec3::new(23., 33., 52.);

fn rotor(moments: Vec3, axes: usize, spin: Vec3) -> SpringSet {
    rotor_with_stiffness(moments, axes, spin, 1e-5)
}

fn rotor_with_stiffness(moments: Vec3, axes: usize, spin: Vec3, stiffness: f32) -> SpringSet {
    let mut s = SpringSet::default();
    let joint = |axis, inertia_kg_m2| TorsionParams {
        axis,
        inertia_kg_m2,
        stiffness_nm_rad: if axis == Vec3::Z { stiffness } else { 1e-5 },
        damping_nms_rad: 0.,
        travel_rad: 2.8,
    };
    let joints = [
        joint(Vec3::X, moments.x),
        joint(Vec3::Y, moments.y),
        joint(Vec3::Z, moments.z),
    ];
    s.add_suspension(Vec3::ZERO, 1., &[], &joints[..axes])
        .unwrap();
    let shape = StaticShape::TriMesh {
        vertices: vec![Vec3::X * 0.1, Vec3::Y * 0.1, Vec3::Z * 0.1],
        indices: vec![[0, 1, 2]],
    };
    s.add_mesh(0, shape, 1, pin_core::Material::Steel, None, None)
        .unwrap();
    // Lever arms are 10 cm. With the centre pinned only r × J matters.
    let l = moments * spin;
    for (r, j) in [
        (Vec3::Y, Vec3::Z * l.x),
        (Vec3::Z, Vec3::X * l.y),
        (Vec3::X, Vec3::Y * l.z),
    ] {
        s.apply_impulse(0, 0., r * 0.1, j * 10.);
    }
    s
}

fn evolve(s: &mut SpringSet, steps: usize, dt: f32) {
    for _ in 0..steps {
        s.begin_tick(dt);
        s.end_tick(dt);
    }
}

fn body_spin(s: &SpringSet) -> Vec3 {
    mul_vec3(s.pose(0).1.conjugate(), s.angular_velocity(0).unwrap())
}

fn reference(spin: Vec3, duration: f64) -> Vec3 {
    let i = MOMENTS.as_dvec3();
    let derivative = |w: DVec3| (i * w).cross(w) / i;
    let mut w = spin.as_dvec3();
    let dt = duration / 1024.;
    for _ in 0..1024 {
        let k1 = derivative(w);
        let k2 = derivative(w + k1 * (dt * 0.5));
        let k3 = derivative(w + k2 * (dt * 0.5));
        let k4 = derivative(w + k3 * dt);
        w += (k1 + 2. * (k2 + k3) + k4) * (dt / 6.);
    }
    w.as_vec3()
}

#[test]
fn asymmetric_rotation_matches_free_rigid_body_at_three_time_steps() {
    // Over 20 ms the weakest springs supply at most 3*2.8e-5*0.02
    // N·m·s, far below the change in body-frame angular velocity.
    let exact = reference(SPIN, 0.020);
    assert!((exact - SPIN).length() > 5.);
    let errors = [20, 40, 80].map(|n| {
        let mut s = rotor(MOMENTS, 3, SPIN);
        let l = MOMENTS * SPIN;
        let e = 0.5 * l.dot(SPIN);
        evolve(&mut s, n, 0.020 / n as f32);
        let w = body_spin(&s);
        let world_l = mul_vec3(s.pose(0).1, MOMENTS * w);
        assert!(
            (world_l - l).length() < 0.001 * l.length(),
            "{n} steps: {world_l:?} vs {l:?}"
        );
        assert!((world_l - s.angular_momentum(0).unwrap()).length() < 1e-5);
        assert!((s.kinetic_energy(0).unwrap() - 0.5 * (MOMENTS * w).dot(w)).abs() < 0.001);
        assert!((0.5 * (MOMENTS * w).dot(w) - e).abs() < 0.001 * e);
        (w - exact).length()
    });
    // The weak springs can change the spin by up to 1.4e-4 rad/s.
    // For a free rotor the integration error falls below this floor.
    assert!(errors.iter().all(|&e| e < 0.0002), "{errors:?}");
}

#[test]
fn principal_axis_oscillation_converges_under_step_refinement() {
    // Excite a single principal axis on a three-axis mount. Euler's
    // cross term vanishes and the solution is a torsional oscillator.
    // A stiff spring keeps truncation error observable above f32 noise.
    let spring = 490.0 * 490.0 * MOMENTS.z;
    let frequency = libm::sqrt(f64::from(spring) / f64::from(MOMENTS.z));
    let expected = 52. * libm::cos(frequency * 0.004);
    let errors = [8, 16, 32].map(|steps| {
        let mut s = rotor_with_stiffness(MOMENTS, 3, Vec3::Z * 52., spring);
        evolve(&mut s, steps, 0.004 / steps as f32);
        (f64::from(s.angular_velocity(0).unwrap().z) - expected).abs()
    });
    assert!(
        errors[0] < 0.004 && errors[1] < 0.2 * errors[0] && errors[2] < 0.2 * errors[1],
        "{errors:?}"
    );
}

#[test]
fn two_axis_plate_stores_energy_in_the_constrained_direction() {
    // The third joint is absent, but the rotating plate still has a
    // body-frame z component of omega. Its normal inertia is Ix+Iy.
    let moments = Vec3::new(0.012, 0.017, 0.029);
    let spin = Vec3::new(20., 30., 0.);
    let mut s = rotor(moments, 2, spin);
    evolve(&mut s, 50, 0.001);
    let w = body_spin(&s);
    assert!(w.z.abs() > 1.);
    let expected = 0.5 * (moments * w).dot(w);
    let initial = 0.5 * (moments * spin).dot(spin);
    assert!(
        (expected - initial).abs() < initial * 0.001,
        "{expected} vs {initial}"
    );
    assert!((s.kinetic_energy(0).unwrap() - expected).abs() < 0.0001);
    assert!((mul_vec3(s.pose(0).1, moments * w) - s.angular_momentum(0).unwrap()).length() < 1e-5);
}

#[test]
fn ten_runs_reproduce_the_entire_motion_bit_for_bit() {
    let trace = || {
        let mut s = rotor(MOMENTS, 3, SPIN);
        let mut bits = Vec::new();
        for _ in 0..20 {
            evolve(&mut s, 1, 0.001);
            bits.extend(s.pose(0).1.to_array().map(f32::to_bits));
            bits.extend(s.angular_velocity(0).unwrap().to_array().map(f32::to_bits));
            bits.extend(s.angular_momentum(0).unwrap().to_array().map(f32::to_bits));
            bits.push(s.kinetic_energy(0).unwrap().to_bits());
        }
        bits
    };
    let expected = trace();
    for _ in 1..10 {
        assert_eq!(trace(), expected);
    }
}

proptest! {
    #[test]
    fn free_spin_preserves_world_momentum(
        a in 0.012f32..0.019, b in 0.012f32..0.019, c in 0.012f32..0.019,
        x in -20.0f32..20.0, y in -20.0f32..20.0, z in -20.0f32..20.0
    ) {
        let i = Vec3::new(a, b, c);
        let w = Vec3::new(x, y, z);
        let mut s = rotor(i, 3, w);
        evolve(&mut s, 20, 0.001);
        let final_w = body_spin(&s);
        let before = i * w;
        let after = mul_vec3(s.pose(0).1, i * final_w);
        prop_assert!((after - before).length() < 1e-6 + 0.0005 * before.length());
        prop_assert!(
            ((i * final_w).dot(final_w) - before.dot(w)).abs() < 1e-5 + 0.0005 * before.dot(w)
        );
    }
}
