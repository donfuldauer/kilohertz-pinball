//! Driven surfaces. The gearbox prescribes their motion. Ball impulses
//! still pass through the ordinary CCD and material-pair friction solver.
use super::{CoilId, Cylinder, Material, MechSet, OBox, SwitchId, Vec3, layer_bit, set_bit};
use core::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, TAU};

use pin_core::schema::motors::MotorManifest;

enum Rotor {
    Disc {
        top_speed: f32,
        acceleration: f32,
    },
    Tower {
        switches: [SwitchId; 4],
        front: f32,
        face: usize,
        turn_ns: u64,
        remaining_ns: u64,
        half: Vec3,
    },
}

pub(super) struct Motor {
    pub coil: CoilId,
    pub held: bool,
    pub pulse_ns: u64,
    was_on: bool,
    pub pivot: Vec3,
    pub mask: u8,
    pub material: Material,
    pub radius: f32,
    pub yaw: f32,
    pub omega: f32,
    pub hit: Option<SwitchId>,
    rotor: Rotor,
}

impl MechSet {
    /// Bind the optional assembly once, during setup. The two lookups
    /// resolve names from the validated table in declaration order.
    pub fn install_motors(
        &mut self,
        spec: &MotorManifest,
        coil: impl Fn(&str) -> Option<CoilId>,
        switch: impl Fn(&str) -> Option<SwitchId>,
    ) -> Result<(), String> {
        if !self.motors.is_empty() {
            return Err("motors already installed".into());
        }
        spec.check().map_err(|e| e.to_string())?;
        let mut motors = Vec::with_capacity(spec.discs.len() + spec.indexed_targets.len());
        let mut own = self.own;
        let drive = |name: &str| coil(name).ok_or_else(|| format!("unknown coil {name}"));
        for d in &spec.discs {
            let top_speed = d.rpm * (TAU / 60.);
            motors.push(Motor {
                coil: drive(&d.coil)?,
                held: false,
                pulse_ns: 0,
                was_on: false,
                pivot: Vec3::from_array(d.position) * 0.001,
                mask: layer_bit(d.layer),
                material: Material::Rubber,
                radius: d.radius * 0.001,
                yaw: 0.,
                omega: 0.,
                hit: None,
                rotor: Rotor::Disc {
                    top_speed,
                    acceleration: top_speed.abs() * 1000. / f32::from(d.spin_up_ms),
                },
            });
        }
        for t in &spec.indexed_targets {
            let mut switches = [SwitchId(0); 4];
            for (id, name) in switches.iter_mut().zip(&t.switches) {
                *id = switch(name)
                    .filter(|id| {
                        id.index() < 256 && own[id.index() / 64] & (1 << (id.index() % 64)) == 0
                    })
                    .ok_or_else(|| format!("invalid or shared tower switch {name}"))?;
                set_bit(&mut own, *id);
            }
            let front = t.angle_deg.to_radians();
            motors.push(Motor {
                coil: drive(&t.coil)?,
                held: false,
                pulse_ns: 0,
                was_on: false,
                pivot: Vec3::from_array(t.position) * 0.001,
                mask: layer_bit(t.layer),
                material: Material::Plastic,
                radius: t.width * 0.001 * FRAC_1_SQRT_2,
                yaw: front,
                omega: 0.,
                hit: None,
                rotor: Rotor::Tower {
                    switches,
                    front,
                    face: 0,
                    turn_ns: u64::from(t.step_ms) * 1_000_000,
                    remaining_ns: 0,
                    half: Vec3::new(t.width, t.width, t.height) * 0.0005,
                },
            });
        }
        self.own = own;
        self.edges
            .reserve(2 * (self.mechs.len() + 1 + spec.indexed_targets.len() * 4));
        self.motors = motors;
        Ok(())
    }

    /// SI pivot and yaw in radians, discs first then targets, in manifest order.
    pub fn motor_poses(&self) -> impl ExactSizeIterator<Item = (Vec3, f32)> + '_ {
        self.motors.iter().map(|m| (m.pivot, m.yaw))
    }
}

fn axis(yaw: f32) -> Vec3 {
    Vec3::new(libm::cosf(yaw), libm::sinf(yaw), 0.)
}
fn ns(dt: f32) -> u64 {
    (f64::from(dt) * 1.0e9).round() as u64
}

impl Motor {
    pub(super) fn owns_switch(&self, id: SwitchId) -> bool {
        matches!(&self.rotor, Rotor::Tower { switches, .. } if switches.contains(&id))
    }

    pub fn on(&self) -> bool {
        self.held || self.pulse_ns > 0
    }

    pub fn begin(&mut self, dt: f32) {
        self.hit = None;
        let on = self.on();
        match &mut self.rotor {
            Rotor::Disc {
                top_speed,
                acceleration,
            } => {
                let goal = if on { *top_speed } else { 0. };
                let delta = *acceleration * dt;
                self.omega += (goal - self.omega).clamp(-delta, delta);
            }
            Rotor::Tower {
                turn_ns,
                remaining_ns,
                ..
            } => {
                if on && !self.was_on && *remaining_ns == 0 {
                    *remaining_ns = *turn_ns;
                }
                self.omega = if *remaining_ns == 0 {
                    0.
                } else {
                    let speed = FRAC_PI_2 * 1.0e9 / (*turn_ns as f32);
                    if *remaining_ns < ns(dt) {
                        speed * (*remaining_ns as f32) * 1.0e-9 / dt
                    } else {
                        speed
                    }
                };
            }
        }
        self.was_on = on;
    }

    pub fn end(&mut self, dt: f32) {
        self.pulse_ns = self.pulse_ns.saturating_sub(ns(dt));
        match &mut self.rotor {
            Rotor::Disc { .. } => self.yaw = (self.yaw + self.omega * dt) % TAU,
            Rotor::Tower {
                turn_ns,
                remaining_ns,
                face,
                front,
                ..
            } if *remaining_ns > 0 => {
                *remaining_ns = remaining_ns.saturating_sub(ns(dt));
                if *remaining_ns == 0 {
                    *face = (*face + 1) % 4;
                    self.omega = 0.;
                }
                let progress = if *remaining_ns == 0 {
                    0.
                } else {
                    1. - (*remaining_ns as f32) / (*turn_ns as f32)
                };
                self.yaw = *front + FRAC_PI_2 * (*face as f32 + progress);
            }
            _ => {}
        }
    }

    fn plate(&self) -> Cylinder {
        // 0.3 mm rubber skin keeps the plate contact distinct from the wood.
        Cylinder {
            base: self.pivot - Vec3::Z * 0.002,
            radius: self.radius,
            height: 0.0023,
        }
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        match self.rotor {
            Rotor::Disc { .. } => self.plate().aabb(),
            Rotor::Tower { half, .. } => {
                let r = Vec3::new(self.radius, self.radius, 0.);
                (self.pivot - r, self.pivot + r + Vec3::Z * (2. * half.z))
            }
        }
    }

    pub fn closest(&self, time: f32, point: Vec3) -> super::BodyPoint {
        match self.rotor {
            Rotor::Disc { .. } => self.plate().closest(point),
            Rotor::Tower { half, .. } => {
                let u = axis(self.yaw + self.omega * time);
                OBox {
                    center: self.pivot + Vec3::Z * half.z,
                    axes: [u, Vec3::Z.cross(u), Vec3::Z],
                    half,
                }
                .closest(point)
            }
        }
    }

    pub fn impact(&mut self, point: Vec3, impulse: Vec3) {
        if let Rotor::Tower {
            switches,
            face,
            front,
            remaining_ns: 0,
            half,
            ..
        } = self.rotor
        {
            let d = point - self.pivot;
            let n = axis(front);
            // Require a push into the active panel away from the seams.
            if (d.dot(n) - half.x).abs() < 1.0e-5
                && d.dot(Vec3::Z.cross(n)).abs() < half.y - 0.0005
                && d.z > 0.
                && d.z < 2. * half.z
                && impulse.dot(n) < 0.
            {
                self.hit = Some(switches[face]);
            }
        }
    }
}
