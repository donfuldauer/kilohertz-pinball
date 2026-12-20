//! Continuous contacts between mounted assemblies. A pair is identified by
//! surface indices, but its impulses act on the two shared mount states.

use super::{AssemblyContact, MovingBodies, SpringSet, geometry, quat_ops};
use arrayvec::ArrayVec;
use glam::Vec3;
use pin_core::fmath::{max_f32, min_f32};

/// Relative normal speed below which a numerical residual is treated as rest.
pub(super) const CLOSING_SPEED: f32 = 1e-5;
const IMPACT_SPEED: f32 = 0.05;
const SLOP_M: f32 = 1e-5;

struct Sweep {
    lo: Vec3,
    hi: Vec3,
    moving: bool,
}

impl Sweep {
    // Transform the rest AABB once per surface. The speed bound includes
    // rotation about the moving pivot, so it covers intermediate poses even
    // when the endpoint boxes coincide. Storage is fixed by add_mesh's cap.
    fn of(set: &SpringSet, i: usize, from: f32, until: f32) -> Self {
        let (lo, hi) = set.surfaces[i].geometry.bounds();
        let mount = set.mount(i);
        let f = mount.frame(from);
        let rotate = |v| quat_ops::mul_vec3(f.rotation, v);
        let center = f.center + rotate((hi + lo) * 0.5 - mount.pivot);
        let h = (hi - lo) * 0.5;
        let speed = set.max_surface_speed(i);
        let extent = rotate(Vec3::X).abs() * h.x
            + rotate(Vec3::Y).abs() * h.y
            + rotate(Vec3::Z).abs() * h.z
            + Vec3::splat(SLOP_M + speed * (until - from));
        Self {
            lo: center - extent,
            hi: center + extent,
            moving: speed > 0.0,
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        (self.moving || other.moving)
            && self.lo.cmple(other.hi).all()
            && other.lo.cmple(self.hi).all()
    }
}

impl SpringSet {
    fn compatible(&self, a: usize, b: usize) -> bool {
        let (Some(a), Some(b)) = (self.surfaces.get(a), self.surfaces.get(b)) else {
            return false;
        };
        a.index != b.index && a.mask & b.mask != 0
    }

    fn relative(&self, hit: AssemblyContact) -> Vec3 {
        self.velocity_at(hit.a, hit.time, hit.point) - self.velocity_at(hit.b, hit.time, hit.point)
    }

    // One-sided inverse masses must be queried along the received impulses,
    // including for an assembly held against one of its travel limits.
    fn mobility(&self, hit: AssemblyContact, direction: Vec3) -> f32 {
        self.inverse_mass_at(hit.a, hit.time, hit.point, -direction)
            + self.inverse_mass_at(hit.b, hit.time, hit.point, direction)
    }

    fn closing(&self, hit: AssemblyContact) -> Option<(f32, f32)> {
        let speed = self.relative(hit).dot(hit.normal);
        if !speed.is_finite() || speed <= CLOSING_SPEED {
            return None;
        }
        let k = self.mobility(hit, hit.normal);
        (k.is_finite() && k > 0.0).then_some((speed, k))
    }

    pub(super) fn next_pair(&self, from: f32, until: f32) -> Option<AssemblyContact> {
        if self.mounts.len() < 2 || !(0.0..=until).contains(&from) || !until.is_finite() {
            return None;
        }
        let mut sweeps = ArrayVec::<Sweep, 128>::new();
        for i in 0..self.surfaces.len() {
            sweeps.push(Sweep::of(self, i, from, until));
        }
        // Preserve insertion order on exact ties. The solver re-casts at
        // the same time after an impulse, including for a shared third body.
        let mut best = None;
        let mut end = until;
        for a in 0..sweeps.len() {
            for b in a + 1..sweeps.len() {
                if !self.compatible(a, b) || !sweeps[a].overlaps(&sweeps[b]) {
                    continue;
                }
                if let Some(hit) = geometry::cast(self, a, b, from, end)
                    && (from..=end).contains(&hit.time)
                    && (best.is_none() || hit.time < end)
                    && self.closing(hit).is_some()
                {
                    end = hit.time;
                    best = Some(hit);
                    if end == from {
                        return best;
                    }
                }
            }
        }
        best
    }

    fn exchange(&mut self, hit: AssemblyContact, impulse: Vec3) {
        self.apply_impulse(hit.a, hit.time, hit.point, -impulse);
        self.apply_impulse(hit.b, hit.time, hit.point, impulse);
    }

    pub(super) fn resolve_pair(&mut self, hit: AssemblyContact, restitution: f32, friction: f32) {
        if !self.compatible(hit.a, hit.b)
            || !hit.time.is_finite()
            || hit.time < 0.
            || !hit.point.is_finite()
            || !hit.normal.is_normalized()
        {
            return;
        }
        let Some((speed, k)) = self.closing(hit) else {
            return;
        };
        let restitution = match (
            self.surfaces[hit.a].restitution,
            self.surfaces[hit.b].restitution,
        ) {
            (Some(a), Some(b)) => min_f32(a, b),
            (Some(e), None) | (None, Some(e)) => e,
            (None, None) => restitution,
        };
        // Remove at most 20% of excess overlap per millisecond and never
        // faster than 50 mm/s. The closing-speed cap guarantees passive
        // normal work: ΔK = −J v + J² k/2 ≤ 0. No pose jumps or spring
        // potential are introduced for initially overlapping geometry.
        let rebound = if speed < IMPACT_SPEED {
            0.
        } else {
            speed * restitution.clamp(0., 1.)
        };
        // Avoid scanning every vertex for support when material rebound
        // already exceeds the maximum correction speed.
        let separation = if rebound >= IMPACT_SPEED {
            rebound
        } else {
            let overlap = max_f32(0., geometry::penetration(self, hit) - SLOP_M);
            let bias = min_f32(speed, min_f32(IMPACT_SPEED, 200. * overlap));
            max_f32(rebound, bias)
        };
        let j = (speed + separation) / k;
        if !j.is_finite() || j <= 0.0 {
            return;
        }
        let mut impulse = hit.normal * j;
        self.exchange(hit, impulse);

        // A normal impulse changes angular velocity and thus slip. Use
        // post-normal slip, limiting friction both by Coulomb's cone and
        // the impulse that brings the contact to rest along its tangent.
        let relative = self.relative(hit);
        let slip = hit.normal.cross(relative.cross(hit.normal));
        if friction > 0.0
            && let Some(tangent) = slip.try_normalize()
        {
            let kt = self.mobility(hit, tangent);
            if kt.is_finite() && kt > 0.0 {
                let jt = min_f32(friction * j, relative.dot(tangent) / kt);
                if jt.is_finite() && jt > 0. {
                    let drag = tangent * jt;
                    self.exchange(hit, drag);
                    impulse += drag;
                }
            }
        }
        if speed >= IMPACT_SPEED {
            self.impact(hit.a, hit.time, hit.point, -impulse, speed);
            self.impact(hit.b, hit.time, hit.point, impulse, speed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mech::{SpringParams, TorsionParams};
    use crate::world::StaticShape;
    use pin_core::{Material, SwitchId};

    const DT: f32 = 0.001;

    fn block(x: f32) -> StaticShape {
        let vertices = (0..8)
            .map(|i| {
                let side = |bit| if i & bit == 0 { -0.01 } else { 0.01 };
                Vec3::new(x + side(1), side(2), side(4))
            })
            .collect();
        StaticShape::TriMesh {
            vertices,
            indices: vec![
                [0, 2, 1],
                [1, 2, 3],
                [4, 5, 6],
                [5, 7, 6],
                [0, 1, 4],
                [4, 1, 5],
                [2, 6, 3],
                [3, 6, 7],
                [0, 4, 2],
                [2, 4, 6],
                [1, 3, 5],
                [5, 3, 7],
            ],
        }
    }

    fn guide(axis: Vec3) -> SpringParams {
        SpringParams {
            axis,
            mass_kg: 1.,
            stiffness_n_m: 1000.,
            damping_ns_m: 0.,
            travel_m: 0.05,
        }
    }

    fn setup(xs: &[f32]) -> SpringSet {
        let mut set = SpringSet::default();
        for (i, &x) in xs.iter().enumerate() {
            let owner = set
                .add_suspension(Vec3::X * x, 1., &[guide(Vec3::X), guide(Vec3::Y)], &[])
                .unwrap();
            set.add_mesh(
                owner,
                block(x),
                1,
                Material::Rubber,
                None,
                Some(SwitchId(i as u16)),
            )
            .unwrap();
        }
        set
    }

    fn hit() -> AssemblyContact {
        AssemblyContact {
            a: 0,
            b: 1,
            time: 0.,
            point: Vec3::ZERO,
            normal: Vec3::X,
        }
    }

    fn velocity(set: &SpringSet, i: usize) -> Vec3 {
        set.velocity_at(i, 0., Vec3::ZERO)
    }

    #[test]
    fn normal_and_coulomb_impulses_are_passive_and_conserve_linear_momentum() {
        let mut set = setup(&[-0.01, 0.01]);
        set.surfaces[0].restitution = Some(0.5);
        set.surfaces[1].restitution = Some(0.25);
        set.begin_tick(DT);
        let initial = Vec3::new(2., 1., 0.);
        set.apply_impulse(0, 0., Vec3::ZERO, initial);
        set.resolve_pair(hit(), 0.9, 0.2);
        // Unit masses. Normal impulse (1+0.25)·2/2 = 1.25, drag capped at 0.25.
        let (a, b) = (velocity(&set, 0), velocity(&set, 1));
        assert!(b.distance(Vec3::new(1.25, 0.25, 0.)) < 1e-6);
        assert!((a + b).distance(initial) < 1e-6);
        assert!(a.length_squared() + b.length_squared() < initial.length_squared());
        assert_eq!(set.impact_switches()[0], 3);
        // A stale simultaneous candidate is now separating.
        set.resolve_pair(hit(), 1., 1.);
        assert_eq!((velocity(&set, 0), velocity(&set, 1)), (a, b));
    }

    #[test]
    fn oblique_contacts_respect_the_friction_cone_and_energy_bound() {
        let normal = Vec3::new(0.6, 0.8, 0.);
        let tangent = Vec3::new(-0.8, 0.6, 0.);
        // Cases include sticking, sliding either way and perfectly elastic impact.
        for mu in [0., 0.3, 1.] {
            for e in [0., 0.5, 1.] {
                for slip in [-3., -0.05, 0., 0.05, 3.] {
                    let mut set = setup(&[-0.01, 0.01]);
                    set.begin_tick(DT);
                    let initial = 2. * normal + slip * tangent;
                    set.apply_impulse(0, 0., Vec3::ZERO, initial);
                    set.resolve_pair(AssemblyContact { normal, ..hit() }, e, mu);
                    let (a, b) = (velocity(&set, 0), velocity(&set, 1));
                    let j = b.dot(normal);
                    assert!(j > 0. && b.dot(tangent).abs() <= mu * j + 1e-6);
                    assert!((a + b).distance(initial) < 1e-6);
                    assert!(
                        a.length_squared() + b.length_squared() <= initial.length_squared() + 1e-5
                    );
                }
            }
        }
    }

    #[test]
    fn eccentric_contact_transfers_energy_to_joint_rotation() {
        let mut set = setup(&[-0.01]);
        let axis = TorsionParams {
            axis: Vec3::Z,
            inertia_kg_m2: 0.0001,
            stiffness_nm_rad: 0.1,
            damping_nms_rad: 0.,
            travel_rad: 1.,
        };
        let owner = set
            .add_suspension(-0.01 * Vec3::Y, 1., &[], &[axis])
            .unwrap();
        set.add_mesh(owner, block(0.01), 1, Material::Rubber, None, None)
            .unwrap();
        set.begin_tick(DT);
        set.apply_impulse(0, 0., Vec3::ZERO, Vec3::X);
        set.resolve_pair(hit(), 1., 0.);
        // 10 mm arm, I = 10⁻⁴ kg·m². r²/I equals the slider's 1/m.
        let omega = set.axis_state(owner, 0).unwrap().1;
        assert!((omega + 100.).abs() < 1e-3);
        assert!(velocity(&set, 0).length() < 1e-6);
        assert!((axis.inertia_kg_m2 * omega * omega - 1.).abs() < 1e-5);
    }

    #[test]
    fn pair_eligibility_and_event_times_are_surface_local() {
        let mut set = setup(&[-0.01025, 0.01025]);
        set.add_mesh(0, block(0.01), 1, Material::Rubber, None, None)
            .unwrap();
        set.begin_tick(DT);
        set.apply_impulse(0, 0., Vec3::ZERO, Vec3::X);
        set.surfaces[1].mask = 2;
        assert!(set.next_pair(0., DT).is_none());
        set.surfaces[1].mask = 3;
        // The extra surface follows owner zero and cannot hit itself.
        assert!(!set.compatible(0, 2));
        set.surfaces[2].mask = 4;
        assert!(set.next_pair(0., 0.0004).is_none());
        let h = set.next_pair(0.0002, DT).unwrap();
        assert_eq!((h.a, h.b), (0, 1));
        assert!((h.time - 0.0005).abs() < 1e-6, "{h:?}");
        assert!(h.normal.x > 0.999);
    }

    #[test]
    fn simultaneous_contacts_recast_in_stable_index_order_without_energy_gain() {
        let mut set = setup(&[-0.02, 0., 0.02]);
        set.begin_tick(DT);
        set.apply_impulse(0, 0., Vec3::ZERO, Vec3::X);
        set.apply_impulse(2, 0., Vec3::ZERO, -Vec3::X);
        for expected in [(0, 1), (1, 2), (0, 1)] {
            let h = set.next_pair(0., DT).unwrap();
            assert_eq!((h.a, h.b), expected);
            assert_eq!(h.time, 0.);
            set.resolve_pair(h, 1., 0.);
            let twice_energy: f32 = (0..3).map(|i| velocity(&set, i).length_squared()).sum();
            assert!((twice_energy - 2.).abs() < 1e-5);
        }
        assert!(set.next_pair(0., DT).is_none());
        assert_eq!(velocity(&set, 0), -Vec3::X);
        assert_eq!(velocity(&set, 2), Vec3::X);
    }

    #[test]
    fn bounded_overlap_response_and_quiet_preloaded_rest() {
        let mut set = setup(&[-0.009, 0.009]);
        set.begin_tick(DT);
        set.apply_impulse(0, 0., Vec3::ZERO, 0.2 * Vec3::X);
        set.resolve_pair(hit(), 0., 0.);
        let separating = velocity(&set, 1).x - velocity(&set, 0).x;
        assert!(separating > 0. && separating <= 0.050001);

        // Both springs exert a 1 N load into the joint. Contact impulses
        // should balance it without spurious switch hits or solver chatter.
        let mut set = setup(&[-0.009, 0.009]);
        set.mounts[0].linear[0].x = -0.001;
        set.mounts[1].linear[0].x = 0.001;
        for _ in 0..100 {
            set.begin_tick(DT);
            if let Some(h) = set.next_pair(0., DT) {
                set.resolve_pair(h, 0.9, 0.3);
                assert!(set.next_pair(h.time, DT).is_none());
            }
            set.end_tick(DT);
            assert_eq!(set.impact_switches(), [0; 4]);
            assert!((set.state(0).unwrap().0 + 0.001).abs() < 2e-6);
        }
    }
}
