//! Impact against an unconstrained single-axis part.
//!
//! An impulse delivered to a bat changes *both* components of the rubber's
//! velocity, even in the absence of friction. Applying friction after an
//! independent normal solve can undo the whole rebound on the rounded tip.
//! Solve the normal and both tangent directions simultaneously. No contact
//! iteration, history or allocation is needed.

use super::Ball;
use super::contact::{ContactCoefficients, ContactImpulse, SphereBody, clamp_length, tangential};
use glam::Vec3;

/// Return the impulse on the ball. `axis` is the surface velocity per unit
/// generalized speed, `inertia` the corresponding generalized mass.
/// The signed normal relative velocity before impact is negative.
pub(super) fn free_impact(
    sphere: SphereBody,
    ball: &Ball,
    relative: Vec3,
    n: Vec3,
    k: ContactCoefficients,
    target: f32,
    (axis, inertia): (Vec3, f32),
) -> Option<ContactImpulse> {
    let m = sphere.mass;
    let r = sphere.radius;
    let u = -relative.dot(n);
    let need = u + target;
    if !(inertia > 0.0 && k.friction > 0.0 && need > 0.0 && u > 0.0) {
        return None;
    }
    // Let (x, y) be the normal and tangential impulses *per ball mass*.
    // With q the scaled surface velocity, the relative velocity change is
    // (x, 7/2 y) + q (q_n x + q_t · y). The 7/2 includes the sphere's spin.
    let q = axis * libm::sqrtf(m / inertia);
    let qn = q.dot(n);
    let qt = tangential(q, n);
    let a = 1.0 + qn * qn;
    let cross = qt * qn;
    let coupling = cross.length();
    if !(coupling > f32::EPSILON && coupling.is_finite()) {
        return None;
    }

    // The friction cone implies x >= need/(a + mu |cross|). Resolve the
    // small rolling and pivoting losses first, within that shared bound.
    let limit = k.rolling_resistance * r * m * need / (a + k.friction * coupling);
    let spin = ball.angular_velocity;
    let want = -spin * sphere.inertia();
    let axial = n * want.dot(n);
    let rolling = clamp_length(want - axial, limit) + clamp_length(axial, limit);
    let slip = tangential(
        relative + (spin + rolling / sphere.inertia()).cross(-n * r),
        n,
    );

    // Eliminate x from a x + cross · y = need. To stick,
    // (7/2 I + qt qt^T/a) y = -b. For sliding the outgoing slip is
    // antiparallel to y, so add lambda I to the left-hand side. Solve the
    // rank-one update directly, varying z = 1/(7/2 + lambda).
    let b = slip + cross * (need / a);
    let qt2 = qt.length_squared();
    let dot = qt.dot(b);
    let solve = |z: f32| {
        let y = (qt * (z * dot / (a + z * qt2)) - b) * z;
        let x = (need - cross.dot(y)) / a;
        (x, y)
    };
    let mut hi = 2.0 / 7.0;
    let (mut x, mut y) = solve(hi);
    if y.length() > k.friction * x {
        // The zero end is feasible (a frictionless hit), the sticking
        // end is outside the cone. Keep the feasible side of the bracket.
        let mut lo = 0.0;
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            let (xn, yt) = solve(mid);
            if yt.length() <= k.friction * xn {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (x, y) = solve(lo);
    }

    // A Newton restitution target coupled to friction may supply work
    // near the elastic limit. The signed total work per mass is quadratic
    // in a fraction of y after x has been eliminated. Restrict the
    // correction to the passive part, retaining the separation target.
    let c = 0.5 * (target * target - u * u) / a;
    let linear = (slip + cross * (u / a)).dot(y);
    let quad = 0.5 * (3.5 * y.length_squared() + qt.dot(y) * qt.dot(y) / a);
    if x > need || c + linear + quad > 0.0 {
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..24 {
            let t = 0.5 * (low + high);
            if (need - cross.dot(y) * t) <= a * need && c + t * (linear + t * quad) <= 0.0 {
                low = t;
            } else {
                high = t;
            }
        }
        y *= low;
        x = (need - cross.dot(y)) / a;
    }
    if !(x > 0.0 && x.is_finite() && y.is_finite() && rolling.is_finite()) {
        return None;
    }
    Some(ContactImpulse {
        normal: m * x,
        tangent: m * y,
        rolling,
    })
}
