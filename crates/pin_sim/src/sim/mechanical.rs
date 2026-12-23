//! Read-only observations of the just-completed solver step.
use super::Simulation;
use pin_core::{Material, schema::table::MechKind};
use pin_physics::ball::{BallEvent, ImpactTarget, MovingBodies};

/// One accepted impact. Position is the ball centre at the tick boundary.
#[derive(Clone, Copy, Debug)]
pub struct Strike {
    /// X in metres, across the playfield.
    pub x: f32,
    /// Speed of approach along the contact normal, m/s.
    pub speed: f32,
    /// Contact material from the actual solver or moving body.
    pub material: Material,
    /// Mechanism, only for collisions with a moving mechanism.
    pub mech: Option<MechKind>,
}

impl Simulation {
    /// Impact events from the latest step. A removed ball has no current
    /// position, so its final contacts aren't projected onto another slot.
    pub fn strikes(&self) -> impl Iterator<Item = Strike> + '_ {
        self.events.as_slice().iter().filter_map(|e| {
            let BallEvent::Impact {
                ball,
                other,
                normal_speed,
            } = *e
            else {
                return None;
            };
            let b = self.solver.ball(ball)?;
            let mut mech = None;
            let material = match other {
                ImpactTarget::Collider(c) => self.solver.collider_material(c),
                ImpactTarget::Guide(i) => self.solver.guide_material(i),
                ImpactTarget::Wireform(i) => self.solver.wireform_material(i),
                ImpactTarget::Ball(h) => {
                    self.solver
                        .profiles()
                        .get(self.solver.ball(h)?.profile.index())?
                        .material
                }
                ImpactTarget::Newton(i) => {
                    self.solver
                        .profiles()
                        .get(self.solver.newton_chain(i).profile().index())?
                        .material
                }
                ImpactTarget::Body { set, body } if set == self.mechs.body_set() => {
                    mech = self.mechs.kind(body);
                    self.mechs.material(body)
                }
                // Body sets in order: flippers, mechs, then the springs.
                ImpactTarget::Body { set, body } if set > self.mechs.body_set() => {
                    self.springs.material(body)
                }
                ImpactTarget::Body { body, .. } => self.flippers.material(body),
            };
            Some(Strike {
                x: b.position.x,
                speed: normal_speed,
                material,
                mech,
            })
        })
    }
}
