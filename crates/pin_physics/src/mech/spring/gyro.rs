//! Constrained Euler equations in the installed principal frame. Rotation
//! order is R₂ R₁ R₀. J maps authored rates to body-frame angular velocity.
//! M = Jᵀ I J. Euler's transport law gives
//! M q̈ = τ − Jᵀ(ω × Iω + I J̇ q̇). Removing a coordinate constrains its
//! rate, not the matching component of ω. All solves are at most 3 × 3.

use super::{Frame, Mount};
use glam::{DMat3, DVec3, Vec3};
use pin_core::fmath::{max_f64, min_f64};

#[derive(Clone, Copy, Default)]
pub(super) struct State {
    pub q: DVec3,
    pub v: DVec3,
}

impl State {
    fn advance(self, d: Self, h: f64) -> Self {
        Self {
            q: self.q + d.q * h,
            v: self.v + d.v * h,
        }
    }
}

impl Mount {
    fn moments(&self) -> DVec3 {
        DVec3::new(
            self.angular[0].inertia.into(),
            self.angular[1].inertia.into(),
            self.transverse.into(),
        )
    }

    // In local coordinates the principal directions are X, Y, X×Y. The
    // authored third axis can point either way along the latter.
    fn jacobian(&self, q: DVec3) -> DMat3 {
        let (sa, ca) = libm::sincos(q.x);
        let (sb, cb) = libm::sincos(q.y);
        let third = if self.angular.len() == 3 {
            DVec3::new(-sb, sa * cb, ca * cb) * self.handedness
        } else {
            DVec3::ZERO
        };
        DMat3::from_cols(DVec3::X, DVec3::new(0., ca, -sa), third)
    }

    fn mass(&self, j: DMat3) -> DMat3 {
        let i = self.moments();
        j.transpose() * DMat3::from_cols(i * j.x_axis, i * j.y_axis, i * j.z_axis)
    }

    // Solve only on free coordinates. At gimbal lock the first and third
    // axes coincide; the redundant column cannot supply another impulse.
    fn free_solve(&self, mass: DMat3, rhs: DVec3, mut locked: u8) -> DVec3 {
        if self.angular.len() == 2
            || mass.determinant() <= 1e-12 * self.moments().element_product() && locked & 1 == 0
        {
            locked |= 4;
        }
        let mut m = mass;
        let mut b = rhs;
        for i in 0..3 {
            if locked & (1 << i) != 0 {
                for k in 0..3 {
                    m.col_mut(i)[k] = 0.;
                    m.col_mut(k)[i] = 0.;
                }
                m.col_mut(i)[i] = 1.;
                b[i] = 0.;
            }
        }
        let v = m.inverse() * b;
        if v.is_finite() { v } else { DVec3::ZERO }
    }

    fn constrained_solve(&self, state: State, mass: DMat3, rhs: DVec3) -> DVec3 {
        let mut locked = 0;
        loop {
            let out = self.free_solve(mass, rhs, locked);
            let mut next = locked;
            for (i, a) in self.angular.iter().enumerate() {
                let q = state.q[i];
                if q.abs() >= f64::from(a.limit) && q * state.v[i] >= 0. && q * out[i] > 0. {
                    next |= 1 << i;
                }
            }
            if next == locked {
                return out;
            }
            locked = next;
        }
    }

    fn derivative(&self, state: State) -> State {
        let j = self.jacobian(state.q);
        let w = j * state.v;
        // Each column changes with the preceding joints only.
        let first = j.x_axis * state.v.x;
        let second = j.y_axis * state.v.y;
        let third = j.z_axis * state.v.z;
        let bias = second.cross(first) + third.cross(first + second);
        let inertia = self.moments();
        let mut rhs = -(j.transpose() * (w.cross(inertia * w) + inertia * bias));
        for (i, a) in self.angular.iter().enumerate() {
            rhs[i] -= f64::from(a.stiffness) * state.q[i] + f64::from(a.damping) * state.v[i];
        }
        State {
            q: state.v,
            v: self.constrained_solve(state, self.mass(j), rhs),
        }
    }

    fn kinetic2(&self, s: State) -> f64 {
        let w = self.jacobian(s.q) * s.v;
        w.dot(w * self.moments())
    }

    fn potential2(&self, s: State) -> f64 {
        self.angular
            .iter()
            .enumerate()
            .map(|(i, a)| f64::from(a.stiffness) * s.q[i] * s.q[i])
            .sum()
    }

    fn energy2(&self, s: State) -> f64 {
        self.kinetic2(s) + self.potential2(s)
    }

    // Inelastic stops project velocity in the kinetic-energy metric. Directly
    // zeroing the outgoing component would lose the reaction on other axes.
    fn stop(&self, s: &mut State) {
        let mut locked = 0;
        for (i, a) in self.angular.iter().enumerate() {
            let limit = f64::from(a.limit);
            s.q[i] = s.q[i].clamp(-limit, limit);
            if s.q[i].abs() >= limit && s.q[i] * s.v[i] > 0. {
                locked |= 1 << i;
            }
        }
        if locked == 0 {
            return;
        }
        let mass = self.mass(self.jacobian(s.q));
        let momentum = mass * s.v;
        loop {
            s.v = self.free_solve(mass, momentum, locked);
            let mut next = locked;
            for (i, a) in self.angular.iter().enumerate() {
                if s.q[i].abs() >= f64::from(a.limit) && s.q[i] * s.v[i] > 0. {
                    next |= 1 << i;
                }
            }
            if next == locked {
                return;
            }
            locked = next;
        }
    }

    fn integrate(&self, s: State, h: f64) -> State {
        let k1 = self.derivative(s);
        let k2 = self.derivative(s.advance(k1, h * 0.5));
        let k3 = self.derivative(s.advance(k2, h * 0.5));
        let k4 = self.derivative(s.advance(k3, h));
        let mut next = s.advance(k1.advance(k4, 1.).advance(k2, 2.).advance(k3, 2.), h / 6.);
        if !next.q.is_finite() || !next.v.is_finite() {
            return State {
                v: DVec3::ZERO,
                ..s
            };
        }
        self.stop(&mut next);
        // A passive, extremely ill-conditioned guide must neither create
        // energy nor invalidate the speed bound used for swept contacts.
        let available = self.energy2(s) - self.potential2(next);
        let kinetic = self.kinetic2(next);
        if available < 0. || !kinetic.is_finite() {
            return State {
                v: DVec3::ZERO,
                ..s
            };
        }
        if kinetic > available {
            next.v *= libm::sqrt(available / kinetic);
        }
        next
    }

    fn spin_bound(&self, s: State) -> f64 {
        let i = self.moments();
        libm::sqrt(self.energy2(s) / min_f64(i.x, min_f64(i.y, i.z)))
    }

    pub(super) fn angular_bound(&self) -> f32 {
        if self.angular.len() < 2 {
            return self.angular.first().map_or(0., |a| a.v.abs());
        }
        (self.spin_bound(self.angular_state(0.)) * 1.00001) as f32
    }

    pub(super) fn angular_state(&self, time: f32) -> State {
        let mut s = State::default();
        if self.angular.len() < 2 {
            if let Some(a) = self.angular.first() {
                let (q, v) = a.at(time);
                s.q.x = q.into();
                s.v.x = v.into();
            }
            return s;
        }
        for (i, a) in self.angular.iter().enumerate() {
            s.q[i] = a.x.into();
            s.v[i] = a.v.into();
        }
        let elapsed = f64::from(time - self.angular[0].t);
        if elapsed <= 0. || (s.q == DVec3::ZERO && s.v == DVec3::ZERO) {
            return s;
        }
        // Predict from the latest impulse on a fixed grid. Every query
        // uses the same prefix and only its final short interval differs,
        // so changing the query time cannot repartition earlier motion
        // while a swept contact search converges. At most 16 RK4 steps.
        let tick = f64::from(0.001_f32);
        let target = min_f64(0.5 * tick, 0.05 / self.spin_bound(s));
        let h = max_f64(target, max_f64(tick, elapsed) / 16.);
        let mut remaining = elapsed;
        for _ in 0..15 {
            if remaining <= h {
                break;
            }
            s = self.integrate(s, h);
            remaining -= h;
        }
        s = self.integrate(s, remaining);
        s
    }

    pub(super) fn commit_angular(&mut self, s: State, time: f32) {
        for (i, a) in self.angular.iter_mut().enumerate() {
            a.t = time;
            a.x = s.q[i] as f32;
            a.v = s.v[i] as f32;
        }
    }

    pub(super) fn rotational_response(&self, f: &Frame, torque: Vec3) -> (DVec3, f32) {
        let rhs = DVec3::from_array(f.axes.map(|axis| f64::from(axis.dot(torque))));
        let j = self.jacobian(f.state.q);
        let dv = self.constrained_solve(f.state, self.mass(j), rhs);
        (dv, max_f64(rhs.dot(dv), 0.) as f32)
    }

    pub(super) fn apply_torque_impulse(&mut self, f: &Frame, time: f32, torque: Vec3) {
        let mut s = f.state;
        let (dv, _) = self.rotational_response(f, torque);
        s.v += dv;
        self.stop(&mut s);
        if s.v.as_vec3().is_finite() {
            self.commit_angular(s, time);
        }
    }

    pub(super) fn spin(&self, f: &Frame) -> Vec3 {
        let mut w = Vec3::ZERO;
        for (i, &axis) in f.axes.iter().enumerate() {
            w += axis * f.state.v[i] as f32;
        }
        w
    }

    pub(super) fn momentum(&self, f: &Frame) -> Vec3 {
        if self.angular.len() < 2 {
            return self.spin(f) * self.angular.first().map_or(0., |a| a.inertia);
        }
        let local = self.moments() * (self.jacobian(f.state.q) * f.state.v);
        let x = self.angular[0].direction;
        let y = self.angular[1].direction;
        let vector = x * local.x as f32 + y * local.y as f32 + x.cross(y) * local.z as f32;
        crate::quat_ops::mul_vec3(f.rotation, vector)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ball::MovingBodies;
    use crate::mech::{SpringSet, TorsionParams};

    // Isolate the free Euler equations from spring preload and damping.
    // Table loading still rejects a zero-stiffness torsion spring.
    fn rotor(moments: &[f32], velocity: Vec3) -> SpringSet {
        let mut set = SpringSet::default();
        let angular: Vec<_> = moments
            .iter()
            .enumerate()
            .map(|(i, &inertia)| TorsionParams {
                axis: [Vec3::X, Vec3::Y, Vec3::Z][i],
                inertia_kg_m2: inertia,
                stiffness_nm_rad: 0.00001,
                damping_nms_rad: 0.,
                travel_rad: 3.0,
            })
            .collect();
        set.add_suspension(Vec3::ZERO, 0.1, &[], &angular).unwrap();
        for (i, a) in set.mounts[0].angular.iter_mut().enumerate() {
            a.stiffness = 0.;
            a.v = velocity[i];
        }
        set
    }

    #[test]
    fn torque_free_asymmetric_top_precesses_while_spatial_momentum_stays_fixed() {
        let initial = Vec3::new(3., 7., 11.);
        let mut set = rotor(&[0.012, 0.017, 0.023], initial);
        let l = set.angular_momentum(0).unwrap();
        let e = set.kinetic_energy(0).unwrap();
        for _ in 0..125 {
            set.begin_tick(0.001);
            set.end_tick(0.001);
            assert!((set.angular_momentum(0).unwrap() - l).length() < 2e-6);
            assert!((set.kinetic_energy(0).unwrap() - e).abs() < 1e-5);
        }
        assert!((set.angular_velocity(0).unwrap() - initial).length() > 1.);
    }

    #[test]
    fn spherical_top_has_constant_world_spin_despite_changing_joint_rates() {
        let initial = Vec3::new(4., -5., 7.);
        let mut set = rotor(&[0.02; 3], initial);
        for _ in 0..100 {
            set.begin_tick(0.001);
            set.end_tick(0.001);
        }
        assert!((set.angular_velocity(0).unwrap() - initial).length() < 0.00005);
        assert!((set.axis_state(0, 0).unwrap().1 - initial.x).abs() > 0.1);
    }

    #[test]
    fn two_axis_joint_transports_momentum_about_unconstrained_world_axis() {
        let mut set = rotor(&[0.02, 0.03], Vec3::new(6., 5., 0.));
        assert!(set.set_transverse_inertia(0, 0.06).is_err());
        assert!(set.set_transverse_inertia(0, 0.001).is_err());
        set.set_transverse_inertia(0, 0.045).unwrap();
        // q1 is cyclic, so L_y stays constant, even though q1' changes
        // with the varying effective moment I_y cos²(q0)+I_z sin²(q0).
        let e = set.kinetic_energy(0).unwrap();
        for _ in 0..150 {
            set.begin_tick(0.001);
            set.end_tick(0.001);
            assert!((set.angular_momentum(0).unwrap().y - 0.15).abs() < 1e-6);
            assert!((set.kinetic_energy(0).unwrap() - e).abs() < 1e-5);
        }
        let angle = set.axis_state(0, 0).unwrap().0;
        let speed = set.axis_state(0, 1).unwrap().1;
        let inertia = 0.03 + 0.015 * libm::sinf(angle).powi(2);
        assert!((speed - 0.15 / inertia).abs() < 0.00005);
        assert!(speed < 4.);
    }

    #[test]
    fn gyroscopic_transport_converges_with_step_refinement() {
        let set = rotor(&[0.012, 0.017, 0.023], Vec3::new(22., 29., 42.));
        let m = &set.mounts[0];
        let solve = |n| {
            let mut s = m.angular_state(0.);
            for _ in 0..n {
                s = m.integrate(s, 0.020 / f64::from(n));
            }
            s
        };
        let reference = solve(256);
        let error = |n| (solve(n).v - reference.v).length();
        assert!(error(10) < error(5) / 10.);
        assert!(error(20) < error(10) / 10.);
    }

    #[test]
    fn coupled_stop_reaction_preserves_free_momentum_and_dissipates_energy() {
        let mut set = rotor(&[0.012, 0.017, 0.023], Vec3::ZERO);
        let m = &mut set.mounts[0];
        m.angular[0].limit = 0.25;
        let mut s = State {
            q: DVec3::new(0.25, 0.4, 0.15),
            v: DVec3::new(2., 3., 5.),
        };
        let mass = m.mass(m.jacobian(s.q));
        let p = mass * s.v;
        let before = m.kinetic2(s);
        m.stop(&mut s);
        assert_eq!(s.v.x, 0.);
        assert!(m.kinetic2(s) < before);
        let change = mass * s.v - p;
        assert!(change.y.abs() + change.z.abs() < 1e-12);
    }
}
