//! Sphere casts and two-point impacts against a pair of wire rails.
use glam::Vec3;
use pin_core::fmath::max_f32;

use super::Ball;
use super::contact::{
    ContactCoefficients, ContactImpulse, SphereBody, effective_restitution,
    resolve_surface_contact, solve_surface_contact,
};
use crate::world::{ClosestPoint, Wireform};

/// Gap tolerance for the first closing root (0.1 μm). A second
/// rail within the solver's active skin counts as simultaneous.
pub(super) const ROOT_EPS: f32 = 1.0e-7;

#[derive(Copy, Clone)]
pub(super) struct Foot {
    pub normal: Vec3,
    pub point: Vec3,
}

#[derive(Copy, Clone)]
pub(super) struct Hit {
    pub first: Foot,
    pub second: Option<Foot>,
}

// Distance to a smooth rail has derivative n.v at its closest point. Refine
// the first closing zero, keeping a bracket in case a curved rail crosses
// before the tangent estimate. The grid continues to bound travel to 1/16
// of the radius near a wire. Use the last foot to seed each projection.
pub(super) fn cast(
    wire: &Wireform,
    p: Vec3,
    r: f32,
    v: Vec3,
    limit: f32,
    skin: f32,
    min_speed: f32,
) -> Option<(f32, Hit)> {
    let travel = v.length() * limit + skin;
    let center = wire.centerline().closest_point(p, None);
    if center.distance > r + 0.5 * wire.gauge() + travel {
        return None;
    }
    let mut hit_time = limit;
    let mut hit = None;
    for side in [1.0, -1.0] {
        let mut foot = wire.closest_on_rail(p, center.t, side);
        if foot.distance > r + travel {
            continue;
        }
        let mut lo = 0.0;
        let mut bracketed = false;
        let mut hi = hit_time;
        let mut time = 0.0;
        for _ in 0..10 {
            let at = p + v * time;
            let gap = foot.distance - r;
            if foot.distance <= 1.0e-9 {
                break;
            }
            let normal = (at - foot.point) / foot.distance;
            let speed = -v.dot(normal);
            if gap.abs() <= ROOT_EPS * 0.5
                || (gap < 0.0 && time == 0.0)
                || (gap.abs() <= ROOT_EPS && time == hi)
            {
                if speed > min_speed {
                    hit = Some((
                        side,
                        Foot {
                            point: foot.point,
                            normal,
                        },
                    ));
                    hit_time = time;
                }
                break;
            }
            if gap > 0.0 {
                lo = time;
                if time == hi {
                    break;
                }
            } else {
                hi = time;
                bracketed = true;
            }
            let estimate = if speed > 0.0 { time + gap / speed } else { hi };
            time = if estimate > lo && estimate < hi {
                estimate
            } else if time == lo && !bracketed {
                hi
            } else {
                0.5 * (lo + hi)
            };
            foot = wire.closest_on_rail(p + v * time, foot.t, side);
        }
    }
    let (side, first) = hit?;
    let pos = p + v * hit_time;
    let ClosestPoint {
        point, distance, ..
    } = wire.closest_on_rail(pos, center.t, -side);
    let second = if distance > 1e-9 && distance <= r + skin {
        let normal = (pos - point) / distance;
        (-v.dot(normal) > min_speed).then_some(Foot { point, normal })
    } else {
        None
    };
    Some((hit_time, Hit { first, second }))
}

// Solve for a linear combination of normals having the specified dot
// products with them. No attractive impulses or ill-conditioned wedges.
fn loads(c: f32, a: [f32; 2]) -> [f32; 2] {
    let det = 1.0 - c * c;
    [(a[0] - c * a[1]) / det, (a[1] - c * a[0]) / det]
}

// Fresh simultaneous contacts share a compression state. Both normal
// velocities vanish there, so slip on one rail cannot come from the bounce
// off its neighbour. Solve friction on that state with both full normal
// loads, then restore the two relative rebound velocities together.
pub(super) fn resolve(
    ball: &mut Ball,
    body: SphereBody,
    n: [Vec3; 2],
    vs: [Vec3; 2],
    k: ContactCoefficients,
    min: f32,
) -> Option<f32> {
    let a = [0, 1].map(|i| -(ball.velocity - vs[i]).dot(n[i]));
    if a.iter().all(|v| *v > min) && resolve_both(ball, body, n, vs, k, a) {
        return Some(max_f32(a[0], a[1]));
    }

    // If compression would need to pull on a rail, only the faster
    // closing foot is bearing load. Resolve that side first, independent
    // of spline direction. Any remaining closure is handled as usual.
    let i = usize::from(a[1] > a[0]);
    let out = resolve_surface_contact(ball, body, n[i], vs[i], k, false, min);
    (out.normal_impulse > 0.0).then_some(out.approach_speed)
}

fn resolve_both(
    ball: &mut Ball,
    body: SphereBody,
    n: [Vec3; 2],
    vs: [Vec3; 2],
    k: ContactCoefficients,
    a: [f32; 2],
) -> bool {
    let c = n[0].dot(n[1]);
    if c.abs() >= 0.9999 {
        return false;
    }
    // Inverting the 2×2 Gram matrix gives the compression and rebound
    // impulses per unit ball mass. Reject either tensile compression or
    // a tensile total load.
    let target = a.map(|u| u * effective_restitution(k.restitution, u, false));
    let x = loads(c, a);
    let y = loads(c, target);
    if (0..2).any(|i| x[i] <= 0.0 || x[i] + y[i] <= 0.0) {
        return false;
    }
    let mut current = *ball;
    current.velocity += n[0] * x[0] + n[1] * x[1];
    let mut acc = [0, 1].map(|i| ContactImpulse {
        normal: (x[i] + y[i]) * body.mass,
        ..ContactImpulse::default()
    });
    // Average simultaneous contact updates to make the response invariant
    // under exchanging the two rails. Averaging preserves the friction cone.
    for _ in 0..48 {
        let mut trial = [current; 2];
        for i in 0..2 {
            let mut next = acc[i];
            solve_surface_contact(&mut trial[i], body, n[i], vs[i], k, 0.0, &mut next);
            acc[i].normal = 0.5 * (acc[i].normal + next.normal);
            acc[i].tangent = 0.5 * (acc[i].tangent + next.tangent);
            acc[i].rolling = 0.5 * (acc[i].rolling + next.rolling);
        }
        let velocity = (trial[0].velocity + trial[1].velocity) * 0.5;
        let spin = (trial[0].angular_velocity + trial[1].angular_velocity) * 0.5;
        let change = (current.velocity - velocity).length_squared()
            + (current.angular_velocity - spin).length_squared() * body.radius * body.radius;
        current.velocity = velocity;
        current.angular_velocity = spin;
        if change < 1.0e-14 {
            break;
        }
    }
    // Project any remaining normal drift out of the friction impulse.
    // Scale *all* the friction if the revised load would make either cone
    // too small. Scaling keeps the normal equations and both cones feasible.
    let f = [0, 1].map(|i| x[i] + y[i]);
    let j = (acc[0].tangent + acc[1].tangent) / body.mass;
    let d = loads(c, n.map(|ni| -ni.dot(j)));
    let mut scale = 1.0;
    for i in 0..2 {
        let bound = acc[i].normal / body.mass - d[i];
        if bound * scale > f[i] {
            scale = f[i] / bound;
        }
    }
    current.velocity =
        ball.velocity + (n[0] * f[0] + n[1] * f[1]) + (j + (n[0] * d[0] + n[1] * d[1])) * scale;
    let angular = [0, 1].map(|i| (n[i] * -body.radius).cross(acc[i].tangent) + acc[i].rolling);
    current.angular_velocity =
        ball.angular_velocity + (angular[0] + angular[1]) * (scale / body.inertia());
    // The per-contact restitution fade can differ across a nearly
    // grazing pair. Accept only passive solutions, allowing for work
    // by a moving surface and f32 rounding. Energy below is doubled.
    let energy = |b: &Ball| {
        body.mass * b.velocity.length_squared()
            + body.inertia() * b.angular_velocity.length_squared()
    };
    let work =
        |i: usize| (n[i] * ((f[i] + d[i] * scale) * body.mass) + acc[i].tangent * scale).dot(vs[i]);
    if energy(&current) > energy(ball) * 1.000_005 + 2.0 * (work(0) + work(1)) {
        return false;
    }
    ball.velocity = current.velocity;
    ball.angular_velocity = current.angular_velocity;
    true
}
