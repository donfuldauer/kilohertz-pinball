//! Audio observations shared by native gameplay and the browser. The
//! simulation remains the sole owner of contact, support and coil state.
use pin_audio::mechanics::Cue;
use pin_core::{Material, TableManifest, schema::table::MechKind, snapshot::MAX_FLIPPERS};
use pin_sim::Simulation;

#[derive(Clone, Copy, Default)]
struct Bat {
    x: f32,
    energized: bool,
    moved: bool,
    speed: f32,
}

/// One observer per loaded table. No allocation on the tick path.
pub struct Pickup {
    left: f32,
    width: f32,
    bats: [Bat; MAX_FLIPPERS],
    rolling: bool,
    own_roll: bool,
    own_bat: bool,
    own_pop: bool,
    own_sling: bool,
}
impl Pickup {
    /// A declared replacement sound owns that mechanism.
    pub fn new(table: &TableManifest) -> Self {
        let mut bats = [Bat::default(); MAX_FLIPPERS];
        for (bat, def) in bats.iter_mut().zip(&table.flippers) {
            bat.x = def.base_position[0] * 0.001;
        }
        let has = |s: &str| table.sounds.iter().any(|x| x.id == s);
        Self {
            left: 0.,
            width: 0.514,
            bats,
            rolling: false,
            own_roll: has("sfx_ball_roll"),
            own_bat: has("sfx_flipper"),
            own_pop: has("sfx_bumper"),
            own_sling: has("sfx_sling"),
        }
    }
    /// Use the loaded playfield's actual bounds in metres.
    pub fn with_bounds(mut self, left: f32, right: f32) -> Self {
        if (right - left).is_finite() && right > left {
            self.left = left;
            self.width = right - left;
        }
        self
    }

    /// Call exactly once after each simulated millisecond. No button guesses:
    /// a bat moves only through its actual coil and observed stroke.
    pub fn observe(&mut self, sim: &Simulation, mut emit: impl FnMut(Cue)) {
        let tick = sim.tick();
        let pan = |x: f32| ((x - self.left) * 255. / self.width) as u8;
        if !self.own_bat {
            for (bat, f) in self.bats.iter_mut().zip(sim.snapshot().flippers()) {
                if f.coil_energised && !bat.energized {
                    emit(Cue([1, pan(bat.x), 228, tick as u8]));
                }
                bat.energized = f.coil_energised;
                if f.angle_rad.abs() > 0.045 {
                    bat.moved = true;
                } else if bat.moved && !bat.energized && f.angle_rad.abs() < 0.015 {
                    // Sample the incident speed, before the stop reverses
                    // angular velocity. A feathered return makes less noise.
                    let force = (bat.speed * 7.) as u8;
                    if force > 0 {
                        emit(Cue([2, pan(bat.x), force, tick as u8]));
                    }
                    bat.moved = false;
                }
                bat.speed = f.angular_velocity_rad_s.abs();
            }
        }
        // A solver boundary can report more than one contact at the same
        // edge. Play the strongest incident for each acoustic material.
        let mut hits = [Cue::default(); 4];
        for h in sim.strikes() {
            if h.speed < 0.24 {
                continue;
            }
            let kind = match h.mech {
                Some(MechKind::Bumper) if self.own_pop => continue,
                Some(MechKind::Sling) if self.own_sling => continue,
                Some(MechKind::Bumper | MechKind::Plunger) => 6,
                _ => match h.material {
                    Material::Rubber => 4,
                    Material::Steel | Material::Ceramic => 5,
                    _ => 3,
                },
            };
            let power = (h.speed * 53.) as u8;
            let slot = &mut hits[kind - 3];
            if power > slot.0[2] {
                *slot = Cue([kind as u8, pan(h.x), power, tick as u8]);
            }
        }
        for h in hits {
            if h.0[2] != 0 {
                emit(h);
            }
        }
        if !self.own_roll && tick.is_multiple_of(10) {
            let mut speed = 0.;
            let mut x = 0.;
            for (handle, b) in sim.solver().balls() {
                let v = b.velocity.length_squared();
                if v > speed && sim.solver().supported(handle) {
                    speed = v;
                    x = b.position.x;
                }
            }
            let active = speed > 0.012;
            if active || self.rolling {
                emit(Cue::roll(
                    pan(x),
                    if active {
                        (speed.sqrt() * 64.) as u8
                    } else {
                        0
                    },
                ));
            }
            self.rolling = active;
        }
    }
}
