//! Compliant surfaces with translational and torsional guides. Mesh vertices describe installed equilibrium
//! (gravity and preload already balanced). Each primitive has its own BVH,
//! material and impact switch. All primitives on one mount share one mass.
mod geometry;
mod gyro;
mod pairs;
use crate::ball::body::AssemblyContact;
use crate::ball::{BodyCast, BodyPoint, MovingBodies};
use crate::quat_ops;
use crate::world::{StaticShape, StaticWorld, StaticWorldBuilder};
use arrayvec::ArrayVec;
use glam::{Quat, Vec3};
use pin_core::{
    Material, SwitchId,
    fmath::{max_f32, min_f32},
};

/// Physical parameters of an axial spring mount, SI units.
#[derive(Clone, Copy, Debug)]
pub struct SpringParams {
    /// Direction of motion in playfield coordinates. Normalized at setup.
    pub axis: Vec3,
    /// Moving mass in kg.
    pub mass_kg: f32,
    /// Linear spring rate in N/m.
    pub stiffness_n_m: f32,
    /// Viscous drag coefficient in N·s/m.
    pub damping_ns_m: f32,
    /// Distance in metres from equilibrium to either inelastic stop.
    pub travel_m: f32,
}

/// Parameters for one rotational degree of freedom about the shared pivot.
#[derive(Clone, Copy, Debug)]
pub struct TorsionParams {
    /// Rotation axis in playfield coordinates, normalized at setup.
    pub axis: Vec3,
    /// Principal moment at the installed pivot about this rest axis, kg·m².
    pub inertia_kg_m2: f32,
    /// Restoring torque per radian.
    pub stiffness_nm_rad: f32,
    /// Damping torque per radian/second.
    pub damping_nms_rad: f32,
    /// Maximum deflection either side of rest, radians.
    pub travel_rad: f32,
}

// One independent generalized coordinate, in metres or radians.
struct Axis {
    direction: Vec3,
    inertia: f32,
    stiffness: f32,
    damping: f32,
    limit: f32,
    // Latest trajectory segment: start time, displacement and speed.
    t: f32,
    x: f32,
    v: f32,
    kick: f32,
    decay: f32,
}

impl Axis {
    fn new(
        axis: Vec3,
        inertia: f32,
        stiffness: f32,
        damping: f32,
        limit: f32,
        others: &[Self],
    ) -> Result<Self, &'static str> {
        let direction = axis.try_normalize().ok_or("invalid suspension axis")?;
        if others
            .iter()
            .any(|a| direction.dot(a.direction).abs() > 1e-5)
        {
            return Err("suspension axes must be orthogonal within each group");
        }
        if stiffness / inertia > 250000.0 || damping / inertia > 500.0 {
            return Err("suspension frequency or damping exceeds the 1 kHz limit");
        }
        Ok(Self {
            direction,
            inertia,
            stiffness,
            damping,
            limit,
            t: 0.0,
            x: 0.0,
            v: 0.0,
            kick: 0.0,
            decay: 1.0,
        })
    }

    fn mobility(&self, time: f32, projection: f32) -> f32 {
        let (x, v) = self.at(time);
        if x.abs() >= self.limit && v == 0.0 && x * projection > 0.0 {
            0.0
        } else {
            projection * projection / self.inertia
        }
    }

    fn begin(&mut self, dt: f32) {
        // Symmetric kick-drift-kick, with half of the exponential damping
        // on each side. Choose a so 2a - dt*a² = dt*k/m. Without damping
        // the free step is then a rotation in (sqrt(k/m)*x, v) space:
        // the drift used by CCD conserves physical spring + kinetic energy.
        let w2 = self.stiffness / self.inertia;
        self.kick = dt * w2 / (1.0 + libm::sqrtf(max_f32(1.0 - dt * dt * w2, 0.0)));
        self.decay = libm::expf(-0.5 * dt * self.damping / self.inertia);
        let driven = self.v * self.decay - self.kick * self.x;
        // Only momentum already present can carry us beyond a stop.
        let lo = min_f32((-self.limit - self.x) / dt, self.v);
        let hi = max_f32((self.limit - self.x) / dt, self.v);
        self.v = driven.clamp(lo, hi);
        self.t = 0.0;
    }

    fn stop_time(&self) -> f32 {
        let limit = self.limit;
        if self.v == 0.0 {
            f32::INFINITY
        } else {
            self.t + (limit.copysign(self.v) - self.x) / self.v
        }
    }

    fn at(&self, time: f32) -> (f32, f32) {
        let limit = self.limit;
        let x = self.x + self.v * (time - self.t);
        if time >= self.stop_time() || (self.v > 0.0 && x >= limit) || (self.v < 0.0 && x <= -limit)
        {
            (limit.copysign(self.v), 0.0)
        } else {
            (x, self.v)
        }
    }

    fn impulse(&mut self, time: f32, dv: f32) {
        let (x, v) = self.at(time);
        self.x = x;
        self.t = time;
        self.v = v + dv;
        if !self.v.is_finite() || (x.abs() >= self.limit && x * self.v > 0.0) {
            self.v = 0.0;
        }
    }
}

struct Mount {
    pivot: Vec3,
    linear: ArrayVec<Axis, 3>,
    angular: ArrayVec<Axis, 3>,
    transverse: f32,
    handedness: f64,
}

struct Frame {
    center: Vec3,
    rotation: Quat,
    axes: [Vec3; 3],
    state: gyro::State,
}

impl Mount {
    fn axes_mut(&mut self) -> impl Iterator<Item = &mut Axis> {
        // Coupled rotations integrate their own torques and stops.
        let independent = self.angular.len() < 2;
        self.linear
            .iter_mut()
            .chain(self.angular.iter_mut().filter(move |_| independent))
    }

    fn set_third(&mut self, value: f32) -> Result<(), &'static str> {
        let x = self.angular[0].inertia;
        let y = self.angular[1].inertia;
        let largest = max_f32(x, max_f32(y, value));
        if 2.0 * largest > x + y + value + 1e-6 * largest {
            return Err("principal inertia exceeds sum of other two moments");
        }
        self.transverse = value;
        Ok(())
    }

    fn frame(&self, time: f32) -> Frame {
        let mut center = self.pivot;
        for axis in &self.linear {
            center += axis.direction * axis.at(time).0;
        }
        // R = R_last ... R_first. The instantaneous world axis of each
        // joint is its authored direction transformed by all later joints.
        // Using these same axes for torque and velocity preserves work:
        // J·v(point) = Σ (J·∂point/∂q_i) q̇_i.
        let state = self.angular_state(time);
        let mut rotation = Quat::IDENTITY;
        let mut axes = [Vec3::ZERO; 3];
        for (i, axis) in self.angular.iter().enumerate().rev() {
            axes[i] = quat_ops::mul_vec3(rotation, axis.direction);
            let half = 0.5 * state.q[i] as f32;
            let v = axis.direction * libm::sinf(half);
            let q = Quat::from_xyzw(v.x, v.y, v.z, libm::cosf(half));
            rotation = quat_ops::normalize(quat_ops::mul(rotation, q));
        }
        Frame {
            center,
            rotation,
            axes,
            state,
        }
    }
}

struct Surface {
    index: usize,
    world: StaticWorld,
    geometry: geometry::Mesh,
    mask: u8,
    material: Material,
    restitution: Option<f32>,
    hit: Option<SwitchId>,
    bounds: (Vec3, Vec3),
    radius: f32,
}

/// Setup-time storage for up to 32 independently mounted parts.
#[derive(Default)]
pub struct SpringSet {
    mounts: Vec<Mount>,
    surfaces: Vec<Surface>,
    triangles: usize,
    impacts: [u64; 4],
}

impl SpringSet {
    /// Add an unloaded mount at rest. The returned index is stable.
    /// Rejects non-finite or out-of-range parameters and frequencies
    /// too high to integrate at the fixed 1 kHz rate.
    pub fn add_mount(&mut self, p: SpringParams) -> Result<usize, &'static str> {
        self.add_suspension(Vec3::ZERO, p.mass_kg, &[p], &[])
    }

    /// Set up independent translational and rotational spring coordinates.
    /// The installed pivot translates with the moving mass. Rotations apply
    /// in list order about playfield axes. Each group accepts up to three
    /// orthogonal directions, and the mount needs at least one coordinate.
    pub fn add_suspension(
        &mut self,
        pivot_m: Vec3,
        mass_kg: f32,
        linear: &[SpringParams],
        angular: &[TorsionParams],
    ) -> Result<usize, &'static str> {
        let index = self.mounts.len();
        if index >= 32 {
            return Err("more than 32 spring mounts");
        }
        if !pivot_m.is_finite()
            || pivot_m.abs().cmpgt(Vec3::splat(10.)).any()
            || !(0.005..=20.).contains(&mass_kg)
            || linear.len() > 3
            || angular.len() > 3
            || (linear.is_empty() && angular.is_empty())
        {
            return Err("invalid suspension pivot, mass or axis count");
        }
        let mut m = Mount {
            pivot: pivot_m,
            linear: ArrayVec::new(),
            angular: ArrayVec::new(),
            transverse: 0.,
            handedness: 1.,
        };
        for p in linear {
            if p.mass_kg != mass_kg
                || !(0.1..=100000.).contains(&p.stiffness_n_m)
                || !(0.0..=500.).contains(&p.damping_ns_m)
                || !(0.0001..=0.25).contains(&p.travel_m)
            {
                return Err("invalid spring mass, stiffness, damping or travel");
            }
            m.linear.push(Axis::new(
                p.axis,
                mass_kg,
                p.stiffness_n_m,
                p.damping_ns_m,
                p.travel_m,
                &m.linear,
            )?);
        }
        for p in angular {
            if !(1e-7..=10.).contains(&p.inertia_kg_m2)
                || !(1e-5..=10000.).contains(&p.stiffness_nm_rad)
                || !(0.0..=1000.).contains(&p.damping_nms_rad)
                || !(0.1_f32.to_radians()..=core::f32::consts::PI).contains(&p.travel_rad)
            {
                return Err("invalid torsion inertia, stiffness, damping or travel");
            }
            m.angular.push(Axis::new(
                p.axis,
                p.inertia_kg_m2,
                p.stiffness_nm_rad,
                p.damping_nms_rad,
                p.travel_rad,
                &m.angular,
            )?);
        }
        if m.angular.len() == 3 {
            m.handedness = f64::from(
                m.angular[0]
                    .direction
                    .cross(m.angular[1].direction)
                    .dot(m.angular[2].direction)
                    .signum(),
            );
            m.set_third(m.angular[2].inertia)?;
        } else if m.angular.len() == 2 {
            // Perpendicular axis theorem for a thin plate.
            m.set_third(m.angular[0].inertia + m.angular[1].inertia)?;
        }
        self.mounts.push(m);
        Ok(index)
    }

    /// Override a two-axis mount's moment about the missing principal
    /// direction (kg·m²). Its default is the sum of the two moments, as
    /// for a thin plate. All three must obey the inertia triangle inequality.
    pub fn set_transverse_inertia(
        &mut self,
        index: usize,
        inertia_kg_m2: f32,
    ) -> Result<(), &'static str> {
        let m = self.mounts.get_mut(index).ok_or("unknown spring mount")?;
        if m.angular.len() != 2 || !(1e-7..=10.).contains(&inertia_kg_m2) {
            return Err("invalid transverse moment or axis count");
        }
        m.set_third(inertia_kg_m2)
    }

    /// Angular velocity in world coordinates at the tick boundary, rad/s.
    pub fn angular_velocity(&self, index: usize) -> Option<Vec3> {
        let m = self.mounts.get(index)?;
        Some(m.spin(&m.frame(0.)))
    }

    /// World angular momentum about the moving pivot, kg·m²/s.
    pub fn angular_momentum(&self, index: usize) -> Option<Vec3> {
        let m = self.mounts.get(index)?;
        Some(m.momentum(&m.frame(0.)))
    }

    /// Translational and rotational kinetic energy at the tick boundary, J.
    pub fn kinetic_energy(&self, index: usize) -> Option<f32> {
        let m = self.mounts.get(index)?;
        let f = m.frame(0.);
        let linear: f32 = m.linear.iter().map(|a| a.inertia * a.v * a.v).sum();
        Some(0.5 * (linear + m.spin(&f).dot(m.momentum(&f))))
    }

    /// Attach one two-sided triangle surface in rest coordinates. Setup
    /// only. Rejects invalid bindings, degenerate geometry and excess work.
    pub fn add_mesh(
        &mut self,
        index: usize,
        shape: StaticShape,
        layer_mask: u8,
        material: Material,
        restitution: Option<f32>,
        hit_switch: Option<SwitchId>,
    ) -> Result<(), &'static str> {
        let m = self.mounts.get(index).ok_or("unknown spring mount")?;
        if layer_mask == 0
            || restitution.is_some_and(|e| !(0.0..=1.0).contains(&e))
            || hit_switch.is_some_and(|s| s.index() >= 256)
        {
            return Err("invalid spring mesh binding");
        }
        let StaticShape::TriMesh { vertices, indices } = &shape else {
            return Err("spring surface requires a triangle mesh");
        };
        if self.surfaces.len() >= 128
            || indices.is_empty()
            || indices.len() > 32768 - self.triangles
        {
            return Err("empty or over-budget spring mesh");
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        let mut radius = 0.0;
        for &v in vertices {
            if !v.is_finite() {
                return Err("invalid spring vertex");
            }
            radius = max_f32(radius, v.distance(m.pivot));
            for i in 0..3 {
                lo[i] = min_f32(lo[i], v[i]);
                hi[i] = max_f32(hi[i], v[i]);
            }
        }
        for &[i, j, k] in indices {
            let get = |id: u32| {
                vertices
                    .get(id as usize)
                    .copied()
                    .ok_or("invalid spring mesh index")
            };
            let (a, b, c) = (get(i)?, get(j)?, get(k)?);
            let longest = max_f32(
                max_f32(a.distance_squared(b), b.distance_squared(c)),
                c.distance_squared(a),
            );
            let area = (b - a).cross(c - a).length();
            if !area.is_finite() || area <= 1e-6 * longest {
                return Err("degenerate spring triangle");
            }
        }
        let geometry = geometry::Mesh::new(vertices, indices);
        self.triangles += indices.len();
        let mut builder = StaticWorldBuilder::new();
        builder.add_collider(shape, layer_mask, true);
        // Chord length is bounded by both arc length and diameter.
        let angle: f32 = m.angular.iter().map(|a| a.limit).sum();
        let mut pad = Vec3::splat(min_f32(angle, 2.) * radius);
        for axis in &m.linear {
            pad += axis.direction.abs() * axis.limit;
        }
        self.surfaces.push(Surface {
            index,
            world: builder.build(),
            geometry,
            mask: layer_mask,
            material,
            restitution,
            hit: hit_switch,
            bounds: (lo - pad, hi + pad),
            radius,
        });
        Ok(())
    }

    /// Number of independent mounts in setup order.
    pub fn len(&self) -> usize {
        self.mounts.len()
    }
    /// Whether the table has any spring mounts.
    pub fn is_empty(&self) -> bool {
        self.mounts.is_empty()
    }
    /// First coordinate for the single-axis spring interface.
    pub fn state(&self, index: usize) -> Option<(f32, f32)> {
        self.axis_state(index, 0)
    }

    /// Signed deflection and speed at a tick boundary. Linear axes in
    /// declaration order (m, m/s), then angular axes (rad, rad/s).
    pub fn axis_state(&self, index: usize, axis: usize) -> Option<(f32, f32)> {
        let m = self.mounts.get(index)?;
        m.linear
            .iter()
            .chain(&m.angular)
            .nth(axis)
            .map(|a| (a.x, a.v))
    }

    /// Displacement of the mount pivot, metres.
    pub fn offset(&self, index: usize) -> Vec3 {
        self.mounts
            .get(index)
            .map_or(Vec3::ZERO, |m| m.frame(0.).center - m.pivot)
    }

    /// World-space delta transforming a rest vertex p into R p + t.
    pub fn pose(&self, index: usize) -> (Vec3, Quat) {
        let Some(m) = self.mounts.get(index) else {
            return (Vec3::ZERO, Quat::IDENTITY);
        };
        let f = m.frame(0.);
        (
            f.center - quat_ops::mul_vec3(f.rotation, m.pivot),
            f.rotation,
        )
    }
    /// Fresh impacts, indexed by switch number, in the last physics tick.
    pub fn impact_switches(&self) -> [u64; 4] {
        self.impacts
    }
    /// Relative velocity from a change of cabinet velocity between ticks.
    pub fn nudge(&mut self, delta_v: Vec3) {
        if delta_v.is_finite() {
            for m in &mut self.mounts {
                for a in &mut m.linear {
                    a.impulse(0.0, -delta_v.dot(a.direction));
                }
            }
        }
    }
    fn mount(&self, body: usize) -> &Mount {
        &self.mounts[self.surfaces[body].index]
    }
}

impl MovingBodies for SpringSet {
    fn has_assembly_pairs(&self) -> bool {
        self.mounts.len() >= 2 && self.surfaces.len() >= 2
    }
    fn assembly_contact(&self, from: f32, until: f32) -> Option<AssemblyContact> {
        self.next_pair(from, until)
    }
    fn resolve_assembly(&mut self, hit: AssemblyContact, restitution: f32, friction: f32) {
        self.resolve_pair(hit, restitution, friction);
    }

    fn body_count(&self) -> usize {
        self.surfaces.len()
    }
    fn begin_tick(&mut self, dt: f32) {
        self.impacts = [0; 4];
        if dt > 0.0 && dt.is_finite() {
            for m in self.mounts.iter_mut().flat_map(Mount::axes_mut) {
                m.begin(dt);
            }
        }
    }
    fn end_tick(&mut self, dt: f32) {
        if dt > 0.0 && dt.is_finite() {
            for m in &mut self.mounts {
                if m.angular.len() >= 2 {
                    m.commit_angular(m.angular_state(dt), 0.);
                }
            }
            for m in self.mounts.iter_mut().flat_map(Mount::axes_mut) {
                let (x, v) = m.at(dt);
                m.x = x;
                // An inelastic stop discards the incoming velocity.
                // Release from rest on the next step, without a kick
                // that would act for time spent held against the stop.
                m.v = if v == 0.0 && x.abs() == m.limit {
                    0.0
                } else {
                    (v - m.kick * x) * m.decay
                };
                m.t = 0.0;
            }
        }
    }
    fn layer_mask(&self, body: usize) -> u8 {
        self.surfaces[body].mask
    }
    fn material(&self, body: usize) -> Material {
        self.surfaces[body].material
    }
    fn swept_bounds(&self, body: usize) -> (Vec3, Vec3) {
        self.surfaces[body].bounds
    }
    fn max_surface_speed(&self, body: usize) -> f32 {
        let m = self.mount(body);
        let speed: f32 = m.linear.iter().map(|a| a.v.abs()).sum();
        let spin = m.angular_bound();
        speed + spin * self.surfaces[body].radius
    }
    fn closest_point(&self, body: usize, time: f32, point: Vec3) -> Option<BodyPoint> {
        let m = self.mount(body);
        let f = m.frame(time);
        let query = m.pivot + quat_ops::mul_vec3(f.rotation.conjugate(), point - f.center);
        let (p, n, distance) = self.surfaces[body].world.nearest_surface(query)?;
        Some(BodyPoint {
            point: f.center + quat_ops::mul_vec3(f.rotation, p - m.pivot),
            normal: quat_ops::mul_vec3(f.rotation, n),
            distance,
        })
    }
    fn velocity_at(&self, body: usize, time: f32, point: Vec3) -> Vec3 {
        let m = self.mount(body);
        let f = m.frame(time);
        let mut v = Vec3::ZERO;
        for a in &m.linear {
            v += a.direction * a.at(time).1;
        }
        for (i, axis) in f.axes.iter().take(m.angular.len()).enumerate() {
            v += axis.cross(point - f.center) * f.state.v[i] as f32;
        }
        v
    }
    fn inverse_mass_at(&self, body: usize, time: f32, point: Vec3, direction: Vec3) -> f32 {
        let m = self.mount(body);
        let f = m.frame(time);
        let torque = (point - f.center).cross(direction);
        let mut k = 0.;
        for a in &m.linear {
            k += a.mobility(time, a.direction.dot(direction));
        }
        if m.angular.len() >= 2 {
            k += m.rotational_response(&f, torque).1;
        } else if let Some(a) = m.angular.first() {
            k += a.mobility(time, f.axes[0].dot(torque));
        }
        k
    }
    fn apply_impulse(&mut self, body: usize, time: f32, point: Vec3, impulse: Vec3) {
        let m = &mut self.mounts[self.surfaces[body].index];
        let f = m.frame(time);
        let torque = (point - f.center).cross(impulse);
        for a in &mut m.linear {
            a.impulse(time, a.direction.dot(impulse) / a.inertia);
        }
        if m.angular.len() >= 2 {
            m.apply_torque_impulse(&f, time, torque);
        } else if let Some(a) = m.angular.first_mut() {
            a.impulse(time, f.axes[0].dot(torque) / a.inertia);
        }
    }
    fn restitution(&self, body: usize, _: f32, _: Vec3, _: f32) -> Option<f32> {
        self.surfaces[body].restitution
    }
    fn impact(&mut self, body: usize, _: f32, _: Vec3, _: Vec3, _: f32) {
        if let Some(id) = self.surfaces[body].hit {
            self.impacts[id.index() / 64] |= 1 << (id.index() % 64);
        }
    }
    fn cast_sphere(
        &self,
        body: usize,
        time: f32,
        center: Vec3,
        radius: f32,
        velocity: Vec3,
        window: f32,
    ) -> Option<BodyCast> {
        if !window.is_finite() || window <= 0.0 {
            return None;
        }
        let surface = &self.surfaces[body];
        let m = self.mount(body);
        if !m.angular.is_empty() || m.linear.len() != 1 {
            // Conservative advancement uses the sum of linear speeds and
            // each angular speed times the maximum pivot-to-vertex radius.
            return crate::ball::conservative_cast(
                self, body, time, center, radius, velocity, window,
            );
        }
        let m = &m.linear[0];
        let axis = m.direction;
        // Constant relative velocity on each side of a stop. Transform only
        // the query and result. The mesh BVH remains immutable.
        let stop = (m.stop_time() - time).clamp(0.0, window);
        let cast = |start: f32, duration: f32, (x, v): (f32, f32)| {
            let h = surface.world.cast_sphere(
                center + velocity * start - axis * x,
                radius,
                velocity - axis * v,
                duration,
                surface.mask,
            )?;
            Some(BodyCast::Hit {
                time: start + h.time,
                point: h.point
                    + axis
                        * if v == 0.0 {
                            x
                        } else {
                            m.at(time + start + h.time).0
                        },
                normal: h.normal,
            })
        };
        if stop > 0.0
            && let Some(hit) = cast(0.0, stop, m.at(time))
        {
            return Some(hit);
        }
        if stop < window {
            // At rest on the stop. `at(time + stop)` can round to just before
            // the stop and give the speed from before it.
            cast(stop, window - stop, (m.limit.copysign(m.v), 0.0))
        } else {
            None
        }
    }
}
