//! Identify Newton balls without changing the published snapshot. The
//! simulation appends one per Newton path, in manifest order, after every
//! free ball and up to MAX_BALLS. Never filter the render or physics feed.

use pin_core::profiles::builtin_profile;
use pin_core::schema::table::{MechDef, MechKind};
use pin_core::snapshot::{BallState, FrameStateSnapshot, MAX_BALLS};

#[derive(Clone, Debug, PartialEq)]
struct Path {
    start: [f32; 3],
    direction: [f32; 2],
    length: f32,
    layer: u8,
}

impl Path {
    fn contains(&self, ball: &BallState) -> bool {
        let [x, y, z] = ball.position_m;
        let [sx, sy, sz] = self.start;
        let [u, v] = self.direction;
        let [vx, vy, vz] = ball.velocity_m_s;
        let along = (x - sx) * u + (y - sy) * v;
        let across = (x - sx) * v - (y - sy) * u;
        // REQ-CAM-005 replay tolerances. Match the finite, one-way
        // segment, its layer and tangent, including the ball at rest.
        ball.layer == self.layer
            && (z - sz).abs() <= 0.003
            && (-0.003..=self.length + 0.003).contains(&along)
            && across.abs() <= 0.003
            && (vx * v - vy * u).abs() <= 1.0e-4
            && vz.abs() <= 1.0e-4
            && ball.orientation == [0.0, 0.0, 0.0, 1.0]
            && ball.angular_velocity_rad_s == [0.0; 3]
    }
}

/// Immutable path data for the ball-following camera (REQ-CAM-005).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraFeed(Vec<Path>);

impl CameraFeed {
    pub(super) fn new(mechs: &[MechDef]) -> Self {
        // Match pin_sim::load, including the defaults for a custom table.
        let radius = builtin_profile("standard_steel").map_or(0.0135, |p| p.radius_m());
        Self(
            mechs
                .iter()
                .filter(|m| m.kind == MechKind::NewtonBall)
                .take(MAX_BALLS)
                .map(|m| {
                    let mut start = m.position.unwrap_or_default().map(|x| x * 1e-3);
                    start[2] += radius;
                    let a = m.angle_deg.unwrap_or(90.0).to_radians();
                    Path {
                        start,
                        direction: [libm::cosf(a), libm::sinf(a)],
                        length: m.length.unwrap_or(pin_sim::load::DEFAULT_NEWTON_PATH_MM) * 1e-3,
                        layer: m.layer.unwrap_or(0),
                    }
                })
                .collect(),
        )
    }

    /// Keep the longest matching suffix of published captive balls out of
    /// the camera input. A full snapshot may truncate the chain list, so
    /// always check positions instead of blindly subtracting its length.
    pub fn live<'a>(&self, snapshot: &'a FrameStateSnapshot) -> &'a [BallState] {
        let balls = snapshot.balls();
        for n in (1..=self.0.len().min(balls.len())).rev() {
            let (live, tail) = balls.split_at(balls.len() - n);
            if self.0.iter().zip(tail).all(|(path, b)| path.contains(b)) {
                return live;
            }
        }
        balls
    }
}
