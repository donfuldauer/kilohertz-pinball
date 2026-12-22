//! Motion inside a through-floor VUK. The cup arrests the incoming ball,
//! the coil supplies the vertical impulse and a deflector at the outlet
//! supplies the horizontal kick. Free collision response resumes at the lip.
use super::{BallHandle, BallSolver, Vec3, max_f32, min_f32};

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Exit {
    pub position: Vec3,
    pub velocity: Vec3,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Lift {
    seat: Vec3,
    offset: Vec3,
    settle: f32,
    elapsed: f32,
    gravity: f32,
    pub exit: Option<Exit>,
}

impl Lift {
    pub fn capture(solver: &BallSolver, h: BallHandle, floor: Vec3) -> Option<Self> {
        let b = solver.ball(h)?;
        let seat = floor + Vec3::Z * solver.profiles().get(b.profile.index())?.radius_m();
        let offset = b.position - seat;
        // Constant braking to the centre from the capture point. The curved
        // cup guides even a slow roll, and dissipates fast arrivals at its
        // rim. Bound this seating speed to 0.2..1.5 m/s.
        let speed = b.velocity.length().clamp(0.2, 1.5);
        Some(Self {
            seat,
            offset,
            settle: 2.0 * offset.length() / speed,
            elapsed: 0.0,
            gravity: max_f32(-solver.config().gravity.z, 0.0),
            exit: None,
        })
    }

    /// True on the first sample at the lip. An early pulse is latched until
    /// the ball is seated, even if the coil is already off by then.
    pub fn step(&mut self, solver: &mut BallSolver, h: BallHandle, layer: u8, dt: f32) -> bool {
        let Some(b) = solver.ball_mut(h) else {
            return true;
        };
        b.angular_velocity = Vec3::ZERO;
        if self.elapsed < self.settle {
            self.elapsed = min_f32(self.elapsed + dt, self.settle);
            let left = max_f32(1.0 - self.elapsed / self.settle, 0.0);
            b.position = self.seat + self.offset * (left * left);
            b.velocity = self.offset * (-2.0 * left / self.settle);
            return false;
        }
        let Some(exit) = self.exit else {
            b.position = self.seat;
            b.velocity = Vec3::ZERO;
            return false;
        };
        let travel = exit.position - self.seat;
        // v² = u² - 2gh. The authored speed (including scatter) is at the
        // mouth. Evaluate from elapsed time so integration cannot drift.
        let v = exit.velocity.z;
        let u = libm::sqrtf(v * v + 2.0 * self.gravity * max_f32(travel.z, 0.0));
        let duration = 2.0 * travel.z / (u + v);
        self.elapsed += dt;
        let t = self.elapsed - self.settle;
        if t >= duration {
            b.position = exit.position;
            b.velocity = exit.velocity;
            b.layer = layer;
            return true;
        }
        // The small lateral scatter runs along the guide, not a step at exit.
        let drift = Vec3::new(travel.x, travel.y, 0.0) / duration;
        b.position = self.seat + drift * t + Vec3::Z * ((u - 0.5 * self.gravity * t) * t);
        b.velocity = drift + Vec3::Z * (u - self.gravity * t);
        false
    }
}
