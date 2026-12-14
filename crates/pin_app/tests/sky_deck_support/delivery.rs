//! Contact checks for the Sky Deck flow test. All positions are in metres.
use super::{R, touches_flipper};
use pin_core::{profiles::BUILTIN_PROFILE_NAMES, snapshot::BallState};
use pin_sim::Simulation;
use std::path::Path;

type V = [f32; 3];
const DT: f32 = 0.001;

fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn at(p: V, v: V, t: f32) -> V {
    std::array::from_fn(|i| p[i] + v[i] * t)
}

// As in KP-027, intersect the measured incoming and outgoing paths to
// locate the impulse within the tick. Reject a discontinuity or a close
// pass without an impulse. The existing 1.5 mm contact tolerance is unchanged.
pub fn bat_impulse(a: BallState, b: BallState, dir: [f32; 2], omega: f32, pivot: [f32; 2]) -> bool {
    if a.layer != 0 || b.layer != 0 || a.profile != b.profile {
        return false;
    }
    let dv = sub(b.velocity_m_s, a.velocity_m_s);
    let power = dot(dv, dv);
    if power < 0.2 * 0.2 {
        return false;
    }
    let outgoing = at(b.position_m, b.velocity_m_s, -DT);
    let t = dot(sub(a.position_m, outgoing), dv) / power;
    if !(0.0..=DT).contains(&t) {
        return false;
    }
    let p = at(a.position_m, a.velocity_m_s, t);
    let residual = sub(p, at(outgoing, b.velocity_m_s, t));
    if dot(residual, residual) > 0.00025_f32.powi(2) || p[2] > 0.030 {
        return false;
    }
    // Rewind the post-impact segment with its own angular speed.
    // At contact the bat slows, so using a tick-average angle biases
    // the result toward the pre-impact pose.
    let (sin, cos) = (omega * (DT - t)).sin_cos();
    let x = dir[0] * cos + dir[1] * sin;
    let y = dir[1] * cos - dir[0] * sin;
    let (px, py) = (p[0] - pivot[0], p[1] - pivot[1]);
    let along = (px * x + py * y).clamp(0., 0.076);
    let (nx, ny) = (px - x * along, py - y * along);
    let radius = 0.011 + (0.0065 - 0.011) * along / 0.076;
    nx * dv[0] + ny * dv[1] > 0.0 && nx.hypot(ny) <= R + radius + 0.0015
}

// Only consider impacts on the final descending approach. Both balls
// must be present on the same layer before and after, close to touching,
// moving together then apart, and receive opposing outward impulses.
pub fn redirect(a: BallState, b: BallState, c: BallState, d: BallState) -> bool {
    if [a.layer, b.layer, c.layer, d.layer] != [0; 4]
        || a.profile != b.profile
        || c.profile != d.profile
        || !(0.135..0.265).contains(&a.position_m[1])
        || a.velocity_m_s[1] >= 0.0
    {
        return false;
    }
    let n = sub(a.position_m, c.position_m);
    let v = sub(a.velocity_m_s, c.velocity_m_s);
    let out = sub(b.velocity_m_s, d.velocity_m_s);
    let j = sub(b.velocity_m_s, a.velocity_m_s);
    let k = sub(d.velocity_m_s, c.velocity_m_s);
    let delta = sub(b.position_m, d.position_m);
    let distance = dot(delta, delta).sqrt();
    dot(n, v) < 0.0
        && dot(delta, out) > 0.0
        && dot(n, j) > 0.10 * (2. * R)
        && dot(n, k) < -0.10 * (2. * R)
        && dot(j, k) < -0.8 * (dot(j, j) * dot(k, k)).sqrt()
        && (distance - 2. * R).abs() < 0.00075
        && (dot(n, n).sqrt() - 2. * R).abs() < 0.0015
}

// A second ball can knock a return away from the bat at the last instant.
// Test the incoming state without that ball, on the same table with both
// bats at rest and no player input. Reject a drain, a detour, or a miss.
pub fn reaches_resting_bat(bundle: &Path, before: BallState) -> bool {
    let mut sim = Simulation::load(bundle, Default::default()).unwrap();
    let name = BUILTIN_PROFILE_NAMES[before.profile.index()];
    let h = sim
        .spawn_ball_on_layer(name, before.layer, before.position_m, before.velocity_m_s)
        .unwrap();
    assert!(sim.set_ball_state(h, &before));
    let mut prev = before;
    for _ in 0..200 {
        sim.advance(1);
        let Some(now) = sim.ball(h) else {
            return false;
        };
        let p = now.position_m;
        if now.layer != 0 || p[1] < 0.120 || p[1] > before.position_m[1] {
            return false;
        }
        let kick = sub(now.velocity_m_s, prev.velocity_m_s);
        if dot(kick, kick) > 0.1 * 0.1 {
            return ["lower_left", "lower_right"]
                .into_iter()
                .any(|id| touches_flipper(&sim, (id, 76., 11., 6.5), p));
        }
        prev = now;
    }
    false
}

#[test]
fn fast_tick_requires_an_impulse_on_the_bat() {
    // Expert 48, tick 17580–17581. Both tick-end gaps exceed 1.5 mm.
    let a = BallState {
        position_m: [0.18604, 0.17496, 0.01350],
        velocity_m_s: [0.02787, -1.27712, 0.0],
        ..Default::default()
    };
    let b = BallState {
        position_m: [0.18618, 0.17648, 0.01375],
        velocity_m_s: [0.18928, 2.62202, 0.35348],
        ..a
    };
    let contact =
        |before, after| bat_impulse(before, after, [0.99767, 0.06826], 9.02334, [0.151, 0.150]);
    assert!(contact(a, b));
    assert!(!contact(
        a,
        BallState {
            velocity_m_s: a.velocity_m_s,
            ..b
        }
    ));
    let shift = |mut ball: BallState| {
        ball.position_m[1] += 0.003;
        ball
    };
    assert!(!contact(shift(a), shift(b)));
    // Real near-miss control at the same tick. Translating the incoming
    // ball upfield by 4 mm leaves a 0.15 mm end gap but no impact.
    let near = BallState {
        position_m: [0.18604, 0.17896, 0.0135],
        ..a
    };
    let next = BallState {
        position_m: [0.18606, 0.17768, 0.0135],
        velocity_m_s: [0.02787, -1.2779, 0.],
        ..near
    };
    assert!(!bat_impulse(
        near,
        next,
        [0.98963, 0.14367],
        0.0,
        [0.151, 0.150]
    ));
}

#[test]
fn measured_redirect_requires_a_real_solo_delivery() {
    super::on_big_stack(|| {
        // E44 at tick 104893, immediately before the steel ball moving up
        // from the left bat knocked the descending Glo-Ball sideways.
        let a = BallState {
            position_m: [0.16328801, 0.1980529, 0.0135],
            orientation: [-0.25628412, 0.81469136, 0.46380562, 0.23554386],
            velocity_m_s: [-0.057427533, -1.1369505, -9.216272e-11],
            angular_velocity_rad_s: [84.21855, -4.253891, 3.3176546],
            profile: pin_core::ids::ProfileId(3),
            layer: 0,
        };
        let b = BallState {
            position_m: [0.16272, 0.19713, 0.0135],
            velocity_m_s: [-1.2189, -0.64474, 0.0],
            ..a
        };
        let c = BallState {
            position_m: [0.18974, 0.19005, 0.01575],
            velocity_m_s: [-0.26892, 3.37253, 0.27679],
            ..Default::default()
        };
        let d = BallState {
            position_m: [0.18963, 0.19336, 0.01603],
            velocity_m_s: [0.08607, 3.22091, 0.29214],
            ..c
        };
        assert!(redirect(a, b, c, d));
        assert!(!redirect(
            a,
            b,
            c,
            BallState {
                velocity_m_s: c.velocity_m_s,
                ..d
            }
        ));
        assert!(!redirect(a, b, c, BallState { layer: 1, ..d }));
        let bundle = super::sky_deck_bundle();
        assert!(reaches_resting_bat(bundle, a));
        let centre = BallState {
            position_m: [0.257, 0.19805, 0.0135],
            velocity_m_s: [0., -1.13695, 0.],
            ..a
        };
        assert!(!reaches_resting_bat(bundle, centre));
    });
}
