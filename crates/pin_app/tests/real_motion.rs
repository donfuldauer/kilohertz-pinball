//! REQ-FEEL-001. Independent measurements on the shipped Sky Deck.
//! SI throughout. The first three trials place steel on layer 0, then
//! run the complete machine. The upper-deck drops use cabinet inputs alone.
mod sky_deck_support;

use pin_core::{CabinetInput, InputEvent, SimStep, TICK_NS, snapshot::BallState};
use sky_deck_support::{healthy, load_seeded, mm, on_big_stack, only_ball, start_game};

const SEED: u64 = 0x4B_485A;
const R: f32 = 0.0135;
const DT: f32 = 0.001;

fn gravity() -> (f32, f32) {
    // Sky Deck, 6.5 degrees. Positive magnitudes down-table and into the floor.
    let (s, c) = 6.5_f32.to_radians().sin_cos();
    (9.81 * s, 9.81 * c)
}

fn square(v: [f32; 3]) -> f32 {
    v.iter().map(|x| x * x).sum()
}

// Specific mechanical energy of solid steel, I = 2mr²/5, including
// the machine's pitch when measuring the actual height above the room.
fn energy(b: &BallState) -> f32 {
    let (gy, gz) = gravity();
    0.5 * square(b.velocity_m_s)
        + R * R * square(b.angular_velocity_rad_s) / 5.
        + gy * b.position_m[1]
        + gz * b.position_m[2]
}

#[test]
fn shooter_lane_travel_matches_rotation_and_incline() {
    on_big_stack(|| {
        let (gy, gz) = gravity();
        for (y, speed) in [(700., -0.5_f32), (400., 1.)] {
            let mut sim = load_seeded(SEED);
            let p = mm(492., y);
            let h = sim
                .spawn_ball("standard_steel", p, [0., speed, 0.])
                .unwrap();
            let mut b = sim.ball(h).unwrap();
            b.angular_velocity_rad_s = [-speed / R, 0., 0.];
            assert!(sim.set_ball_state(h, &b));
            // Rolling resistance moment c*N*r opposes spin. The effective
            // inertia about the floor contact is 7mr²/5. Neither run reverses.
            let a = -(gy + speed.signum() * 0.002 * gz) * 5. / 7.;
            let mut radians = 0.;
            let mut prev = b.orientation;
            for tick in 1..=300 {
                sim.advance(1);
                let ball = sim.snapshot().balls()[0];
                assert_eq!(ball, sim.ball(h).unwrap());
                let [x, y, z, w] = ball.orientation;
                assert!((x * x + w * w - 1.).abs() < 1e-5 && y.abs() + z.abs() < 1e-5);
                // Unwrap successive rotations even after several full turns.
                radians += 2. * (x * prev[3] - w * prev[0]).atan2(w * prev[3] + x * prev[0]);
                prev = ball.orientation;
                let t = tick as f32 * DT;
                let travel = ball.position_m[1] - p[1];
                let v = ball.velocity_m_s[1];
                assert_eq!(ball.layer, 0);
                assert!(
                    (ball.position_m[2] - R).abs() < 1e-5
                        && (ball.position_m[0] - p[0]).abs() < 1e-5
                );
                assert!(
                    (v - speed - a * t).abs() < 0.001,
                    "v0={speed} t={tick}: {v}"
                );
                // Allow one 1 ms gravity step in velocity integration.
                assert!((travel - speed * t - 0.5 * a * t * t).abs() < 0.0003);
                assert!((v + R * ball.angular_velocity_rad_s[0]).abs() < 0.0001);
                assert!(
                    (travel + R * radians).abs() < 0.0002,
                    "v0={speed} t={tick}: {travel}m {radians}rad"
                );
            }
            eprintln!(
                "shooter v0={speed} m/s, 300 ms: {} m, {radians} rad",
                sim.ball(h).unwrap().position_m[1] - p[1]
            );
            healthy(&sim);
        }
    });
}

#[test]
fn passive_post_and_shooter_wall_transfer_spin() {
    on_big_stack(|| {
        for rubber in [true, false] {
            for vn in [1.5, 2.5] {
                for vt in [-0.6, 0., 0.6] {
                    let mut sim = load_seeded(SEED);
                    // Arrive at 0.1 ms, above floor friction, no initial
                    // spin. Post (258,100) r5, +Y normal. Wall x514, -X
                    // normal. The wall acts as a different material control.
                    let lead = 0.0001;
                    let (p, v, e) = if rubber {
                        (
                            [0.258 - vt * lead, 0.100 + 0.005 + R + vn * lead, 0.021],
                            [vt, -vn, 0.],
                            0.65,
                        )
                    } else {
                        (
                            [0.514 - R - vn * lead, 0.446 - vt * lead, 0.021],
                            [vn, vt, 0.],
                            0.25,
                        )
                    };
                    let h = sim.spawn_ball("standard_steel", p, v).unwrap();
                    let before = sim.ball(h).unwrap();
                    sim.advance(1);
                    let b = sim.ball(h).unwrap();
                    let [x, y, _] = b.velocity_m_s;
                    let (normal, tangent) = if rubber { (y, x) } else { (-x, y) };
                    let spin = b.angular_velocity_rad_s[2];
                    eprintln!(
                        "rubber={rubber}, in={vn},{vt} out={normal},{tangent} m/s spin={spin} rad/s"
                    );
                    assert!(b.position_m[2] > R && energy(&b) < energy(&before));
                    assert!((normal - e * vn).abs() < 0.01);
                    // Both friction cones suffice to stop tangential slip.
                    // Linear plus angular momentum about the contact then
                    // gives v' = 5v/7 and rω' = -v'. Budget 1 ms gravity
                    // and the rolling-resistance impulse (c = 0.002).
                    assert!((tangent - 5. * vt / 7.).abs() < 0.012);
                    assert!((tangent + R * spin).abs() < 0.015);
                    assert!((tangent - vt - 0.4 * R * spin).abs() < 0.015);
                    healthy(&sim);
                }
            }
        }
    });
}

// Signed clearance to the common tangent of the 11 and 6.5 mm end
// circles. The incoming ball must be between them, not on an end cap.
fn clearance(b: &BallState, angle: f32) -> f32 {
    let (sin, cos) = angle.sin_cos();
    let x = b.position_m[0] - 0.151;
    let y = b.position_m[1] - 0.150;
    let along = cos * x + sin * y;
    assert!((0.011..0.069).contains(&along));
    let taper = 0.0045_f32 / 0.076;
    taper * along + (1. - taper * taper).sqrt() * (cos * y - sin * x) - 0.011 - R
}

#[test]
fn player_stroke_reaction_and_unpowered_ramp_return() {
    on_big_stack(|| {
        for press in [None, Some(34), Some(35)] {
            let mut sim = load_seeded(SEED);
            sim.advance(10);
            start_game(&mut sim);
            let id = sim.ids().flipper("lower_left").unwrap();
            let h = only_ball(&sim);
            let mut prev = sim.ball(h).unwrap();
            prev.position_m = mm(193., 240.);
            prev.velocity_m_s = [0., -1.2, 0.];
            prev.angular_velocity_rad_s = [1.2 / R, 0., 0.];
            assert!(sim.set_ball_state(h, &prev));
            let mut moved = None;
            let mut hit = None;
            let mut entry = None;
            let mut crest = None;
            let mut worst = 0f32;
            let mut returned = false;
            for tick in 1..=1600 {
                let omega = sim.flipper_set().angular_velocity(id);
                let angle = sim.flipper_set().angle_deg(id).to_radians();
                if Some(tick) == press {
                    let t = sim.tick() + 1;
                    let event = InputEvent::button(t * TICK_NS, CabinetInput::LeftFlipper, true);
                    sim.step_1ms(t, &[event], &mut Default::default());
                } else {
                    sim.advance(1);
                }
                let b = sim.ball(h).expect("same ball until the return");
                let bat = sim.flipper_set();
                let theta = bat.angle_deg(id).to_radians();
                let drive = bat.coil_torque_nm(id);
                let active = press.is_some_and(|p| tick >= p);
                assert_eq!(bat.is_energised(id), active);
                assert_eq!(drive > 0., active);
                if Some(tick) == press {
                    // Peak 3 N·m with a 10.2 ms rise time. Compare the
                    // first tick to the continuous first-order response.
                    let first = 3. * (1. - (-DT / 0.0102).exp());
                    assert!((drive - first).abs() < 0.01);
                }
                // 50 microns of actual tip travel, distinct from energising.
                if 0.076 * (theta + 30_f32.to_radians()) > 0.00005 && moved.is_none() {
                    moved = Some(tick);
                }
                if hit.is_none() && b.velocity_m_s[1] > 0. {
                    assert!(prev.velocity_m_s[1] < -1.);
                    let gap = clearance(&prev, angle);
                    let exit = clearance(&b, theta);
                    // The swept tip and incoming ball must physically reach
                    // each other during this one tick.
                    assert!((-0.0002..=0.076 * (theta - angle).abs() + 0.0016).contains(&gap));
                    assert!((-0.0002..=0.003).contains(&exit));
                    hit = Some(tick);
                    eprintln!(
                        "press={press:?} motion={moved:?} impact during {}→{tick} ms, clearance before={gap} m after={exit} m, outgoing={:?} m/s",
                        tick - 1,
                        b.velocity_m_s
                    );
                    if !active {
                        assert_eq!(moved, None);
                        assert!(energy(&b) < energy(&prev) && omega == 0.);
                        break;
                    }
                    assert!(drive > 2. && omega > 0. && bat.angular_velocity(id) < omega);
                    assert!(b.velocity_m_s[1] > 2. && energy(&b) > energy(&prev));
                    // About the pivot, ball impulse and bat recoil cancel.
                    // Only external torque (at most peak coil + spring)
                    // and one tick's gravity may change total momentum.
                    let momentum = |ball: &BallState, w: f32| {
                        let [x, y, _] = ball.position_m;
                        let [vx, vy, _] = ball.velocity_m_s;
                        1.02e-4 * w
                            + 0.080
                                * ((x - 0.151) * vy - (y - 0.150) * vx
                                    + 0.4 * R * R * ball.angular_velocity_rad_s[2])
                    };
                    let impulse = momentum(&b, bat.angular_velocity(id)) - momentum(&prev, omega);
                    assert!(
                        (0.0..3.1 * DT).contains(&impulse),
                        "external angular impulse {impulse}"
                    );
                }
                if hit.is_some() {
                    // Bound every step, including layer changes. The wire
                    // starts 0.1 mm above the deck. Allow 0.2 mm for contact
                    // correction in addition to one tick of gravity.
                    let speed = square(prev.velocity_m_s).max(square(b.velocity_m_s)).sqrt();
                    let delta = std::array::from_fn(|k| b.position_m[k] - prev.position_m[k]);
                    let excess = square(delta).sqrt() - DT * (speed + 9.81 * DT);
                    worst = worst.max(excess);
                    assert!(excess < 0.0002, "t={tick} excess={excess} m");
                    if b.layer != prev.layer {
                        assert!((b.position_m[2] - R).abs() < 0.0002);
                        if b.layer == 1 {
                            assert!(entry.is_none() && b.velocity_m_s[1] > 0.);
                            entry = Some((tick, energy(&b)));
                        } else {
                            assert_eq!(b.layer, 0);
                            assert!(crest.is_some() && b.velocity_m_s[1] < 0.);
                            returned = true;
                            eprintln!(
                                "entry={entry:?} crest={crest:?} return={tick} greatest excess over travel bound {worst} m"
                            );
                            break;
                        }
                    }
                    if let Some((_, initial)) = entry {
                        assert!(energy(&b) <= initial + 0.005);
                        if b.position_m[1] > 0.93 && crest.is_none() {
                            assert!((b.position_m[2] - R - 0.065).abs() < 0.001);
                            crest = Some(tick);
                        }
                    }
                }
                prev = b;
            }
            assert!(hit.is_some());
            if let Some(t) = press {
                assert!(matches!(moved, Some(first) if (t..=t+2).contains(&first)));
                assert!((t + 10..=t + 30).contains(&hit.unwrap()));
                assert!(returned);
                // Raw opto closes once on ascent and once on return. The
                // rules debounce the second edge as the same scored shot.
                assert_eq!(sim.switch_hits("ramp_made"), Some(2));
                assert_eq!(sim.switch_hits("vuk_sw"), Some(0));
            }
            healthy(&sim);
        }
    });
}

// The cabinet rhythm uses the two standard side buttons only.
// Right-hand timing is chosen at the start of a cycle so every press
// has its matching release, even if the ball leaves the deck mid-stroke.
fn inputs(
    t: u64,
    period: u64,
    frame: &pin_core::snapshot::FrameStateSnapshot,
    right: &mut u64,
    deck_delay: u64,
    out: &mut Vec<InputEvent>,
) {
    out.clear();
    let mut push = |button, down| out.push(InputEvent::button(t * TICK_NS, button, down));
    if t == 10 || t == 40 {
        push(CabinetInput::Start, t == 10);
    }
    if matches!(t % 2500, 1600 | 1630) {
        push(CabinetInput::Launch, t % 2500 == 1600);
    }
    let slot = period / 8;
    if t.is_multiple_of(period) {
        let deck = frame
            .balls()
            .iter()
            .any(|b| b.layer == 1 && b.position_m[0] > 0.24);
        *right = if deck {
            4 * slot + deck_delay
        } else {
            2 * slot
        };
    }
    for (on, button) in [
        (slot, CabinetInput::LeftFlipper),
        (*right, CabinetInput::RightFlipper),
        (5 * slot, CabinetInput::Action),
    ] {
        if t % period == on || t % period == on + slot - 1 {
            push(button, t % period == on);
        }
    }
}
/// Continuous cabinet play through the upper deck's open return. No
/// warps, hand placement, forced switches or script calls in this trial.
#[test]
fn upper_deck_roll_off_is_a_ballistic_drop() {
    // With the Falcon below the return, some trajectories hit the
    // model before the floor. Exercise three distinct clear steel shots,
    // then two multiball games with opposite signs of Magnus deflection.
    for period in [314, 340, 378] {
        check_returns(period, 10_000, 0, 0);
    }
    // The plastic ball's new surface pairs changed its spin, so both delays were re-derived.
    check_returns(220, 20_000, 67, -1);
    check_returns(220, 20_000, 55, 1);
}

// Keep the steel return identical through landing. Vary the upper-right
// stroke thereafter for two signs of clear deflection and one edge hit.
fn deck_stroke(tick: u64, delay: u64) -> u64 {
    match tick {
        ..12_000 => 0,
        12_000..=13_774 => 11,
        _ => delay,
    }
}

fn check_returns(period: u64, end: u64, deck_delay: u64, spin_sign: i32) {
    on_big_stack(move || {
        let mut sim = load_seeded(SEED);
        let (gy, gz) = gravity();
        let mut events = Vec::new();
        let mut frame = *sim.snapshot();
        let mut flight = None;
        let mut landed = 0;
        let mut magnus = 0;
        let mut right = period / 8 * 2;
        for tick in 1..=end {
            let delay = deck_stroke(tick, deck_delay);
            inputs(tick, period, &frame, &mut right, delay, &mut events);
            let before = sim.ball_handles().into_iter().find_map(|h| {
                let b = sim.ball(h)?;
                (b.layer == 1 && (0.76..0.78).contains(&b.position_m[1]) && b.position_m[0] > 0.30)
                    .then_some((h, b))
            });
            sim.step_1ms(tick, &events, &mut frame);
            if let Some((h, b)) = before
                && sim.ball(h).is_some_and(|ball| ball.layer == 0)
            {
                assert!(flight.is_none());
                assert!((b.position_m[2] - R - 0.065).abs() < 0.0001);
                assert!(b.velocity_m_s[1] < 0.);
                flight = Some((tick - 1, h, b));
            }
            let Some((off, h, start)) = flight else {
                continue;
            };
            let b = sim.ball(h).expect("same handle to landing");
            assert_eq!(b.layer, 0);
            let t = (tick - off) as f32 * DT;
            let [x, y, z] = start.position_m;
            let [vx, vy, vz] = start.velocity_m_s;
            let mut velocity = [vx, vy - gy * t, vz - gz * t];
            let mut predicted = [
                x + vx * t,
                y + vy * t - 0.5 * gy * t * t,
                z + vz * t - 0.5 * gz * t * t,
            ];
            assert_eq!(b.profile, start.profile);
            if start.profile == sky_deck_support::profile_id("uv_globall") {
                // The 24 g Glo-Ball clears the VUK to its right. Continue
                // checking free flight past the 35 mm wall tops to 10 mm
                // above the floor. Integrate (S/m) ω×(v0 + gt) once:
                // omitted higher orders scale with (S |ω| t / m)^2.
                let [a, beta, c] = start.angular_velocity_rad_s;
                let k = 1e-5 / 0.024;
                let drift =
                    |[x, y, z]: [f32; 3]| [beta * z - c * y, c * x - a * z, a * y - beta * x];
                let dv = drift([vx, vy - gy * t / 2., vz - gz * t / 2.]);
                let dp = drift([vx, vy - gy * t / 3., vz - gz * t / 3.]);
                for i in 0..3 {
                    velocity[i] += k * t * dv[i];
                    predicted[i] += k * t * t * dp[i] / 2.;
                }
                if predicted[2] - R <= 0.010 {
                    // Measure sideways relative to the outgoing shot. Remove
                    // ordinary gravitational drift down the inclined table
                    // before projecting on its horizontal perpendicular.
                    let dx = b.velocity_m_s[0] - vx;
                    let dy = b.velocity_m_s[1] - (vy - gy * t);
                    let deflection = (vx * dy - vy * dx) / vx.hypot(vy);
                    eprintln!(
                        "Glo-Ball clear flight {off}→{tick}, Δv=({dx},{dy}), lateral Δv={deflection} m/s"
                    );
                    assert!(
                        frame
                            .balls()
                            .iter()
                            .any(|ball| ball.profile
                                == sky_deck_support::profile_id("standard_steel")),
                        "expected multiball alongside steel"
                    );
                    assert!(
                        deflection * spin_sign as f32 > 0.0005,
                        "wrong or insufficient Magnus response"
                    );
                    magnus += 1;
                    flight = None;
                }
            } else {
                assert_eq!(b.profile, sky_deck_support::profile_id("standard_steel"));
            }
            // Semi-implicit Euler offsets the ballistic position by at
            // most half a tick of accumulated gravitational velocity.
            // At the first reversal the ball has already bounced. Compute
            // the two endpoints of the semi-implicit free step independently
            // from departure. The surface must lie *inside* this tick. The
            // unused time carries the ball upward at a quarter of impact
            // speed, rather than onward through the playfield.
            if b.velocity_m_s[2] > 0. {
                let end = predicted[2] - 0.5 * gz * t * DT;
                let begin = end - velocity[2] * DT;
                assert!(begin > R && end <= R, "t={tick}: z={begin}→{end}");
                let remaining = (R - end) / -velocity[2];
                predicted[2] = R - 0.25 * velocity[2] * remaining;
                assert!(
                    (predicted[2] - b.position_m[2]).abs() < 0.00001,
                    "t={tick} expected {} observed {}",
                    predicted[2],
                    b.position_m[2]
                );
            }
            let error = std::array::from_fn(|i| b.position_m[i] - predicted[i]);
            assert!(square(error).sqrt() < 0.00065, "t={tick} {error:?}");
            if b.velocity_m_s[2] > 0. {
                // At slow rolls the sphere begins falling just before the
                // y=769 mm layer change. Retain its actual departure velocity.
                let impact = (vz * vz + 2. * gz * (z - R)).sqrt();
                let time = (vz + impact) / gz;
                let restitution = b.velocity_m_s[2] / impact;
                eprintln!(
                    "upper return {off}→{tick}: {t} s vs ballistic {time} s, e={restitution}"
                );
                assert!((t - time).abs() < DT && (b.position_m[2] - R).abs() < 0.0003);
                assert!((restitution - 0.25).abs() < 0.01);
                landed += 1;
                flight = None;
                continue;
            }
            for (observed, expected) in b.velocity_m_s.into_iter().zip(velocity) {
                assert!(
                    (observed - expected).abs() < 0.0001,
                    "tick {tick}: {observed} vs {expected}"
                );
            }
        }
        assert_eq!(magnus, spin_sign.abs(), "{period}: spinning returns");
        assert!(
            landed == 1 && flight.is_none(),
            "{period}: {landed} complete upper-deck returns"
        );
        healthy(&sim);
    });
}

/// With seed 66 and the 50 ms delay the Glo-Ball grazes the top of the folded
/// pocket. A 2D infinite wall or a floor bounce would give a different
/// impulse. Measure in the plane perpendicular to the wooden edge.
#[test]
fn spinning_drop_grazes_the_top_edge_of_the_pocket() {
    on_big_stack(|| {
        let mut sim = load_seeded(66);
        let mut frame = *sim.snapshot();
        let mut events = Vec::new();
        let mut right = 54;
        for tick in 1..=17_897 {
            inputs(
                tick,
                220,
                &frame,
                &mut right,
                deck_stroke(tick, 50),
                &mut events,
            );
            sim.step_1ms(tick, &events, &mut frame);
        }
        let uv = sky_deck_support::profile_id("uv_globall");
        let h = sim
            .ball_handles()
            .into_iter()
            .find(|&h| sim.ball(h).unwrap().profile == uv)
            .unwrap();
        let before = sim.ball(h).unwrap();
        inputs(17_898, 220, &frame, &mut right, 50, &mut events);
        sim.step_1ms(17_898, &events, &mut frame);
        let after = sim.ball(h).unwrap();

        // Edge from (257,725,35) to (312,715,35) mm. The signed
        // horizontal gap and height above the edge are orthogonal.
        let length = 0.055_f32.hypot(0.010);
        let across = |[x, y, _]: [f32; 3]| (0.010 * x + 0.055 * y) / length;
        let [x, y, z] = before.position_m;
        let offset = [x - 0.257, y - 0.725, z - 0.035];
        let along = (0.055 * offset[0] - 0.010 * offset[1]) / length;
        assert!((R..length - R).contains(&along));
        let (gap, height) = (across(offset), offset[2]);
        assert!(gap < R && height > 0. && gap.hypot(height) > R);
        let (gy, gz) = gravity();
        let [vx, vy, vz] = before.velocity_m_s;
        let incoming = [vx, vy - gy * DT, vz - gz * DT];
        let (u, w) = (across(incoming), incoming[2]);
        // Intersect the centre ray with the radius-R cylinder about
        // the edge. Spin alters velocity by under 0.0001 m/s this tick.
        let a = u * u + w * w;
        let b = gap * u + height * w;
        let c = gap * gap + height * height - R * R;
        let toi = c / (-b + (b * b - a * c).sqrt());
        assert!((0.0..DT).contains(&toi));
        let normal = |v: [f32; 3]| (across(v) * (gap + u * toi) + v[2] * (height + w * toi)) / R;
        let closing = -normal(incoming);
        let rebound = normal(after.velocity_m_s);
        assert!(closing > 0.6 && (rebound / closing - 0.35).abs() < 0.005);
        assert!(after.velocity_m_s[1] > 0. && after.velocity_m_s[2] < 0.);
        assert!(after.position_m[2] > 0.035);
        healthy(&sim);
    });
}

/// A different button cadence produces a different, obstructed drop.
/// Measure the first bounce on the back of the VUK pocket before the
/// ball reaches the main floor. It is not a free-flight landing.
#[test]
fn early_deck_stroke_rebounds_from_the_vuk_wall_in_flight() {
    on_big_stack(|| {
        let mut sim = load_seeded(SEED);
        let mut frame = *sim.snapshot();
        let mut events = Vec::new();
        // Delay the right stroke when the ball first reaches the deck.
        let mut right = 82;
        for tick in 1..=8_451 {
            inputs(tick, 334, &frame, &mut right, 0, &mut events);
            sim.step_1ms(tick, &events, &mut frame);
        }
        let h = only_ball(&sim);
        let exit = sim.ball(h).unwrap();
        assert_eq!(exit.layer, 1);
        assert!((exit.position_m[2] - R - 0.065).abs() < 0.0001);
        for tick in 8_452..=8_553 {
            inputs(tick, 334, &frame, &mut right, 0, &mut events);
            sim.step_1ms(tick, &events, &mut frame);
            let b = sim.ball(h).unwrap();
            assert_eq!(b.layer, 0);
            assert!(b.velocity_m_s[2] < 0. && b.position_m[2] > R);
            assert!((b.velocity_m_s[0] - exit.velocity_m_s[0]).abs() < 0.0001);
        }
        let before = sim.ball(h).unwrap();
        inputs(8_554, 334, &frame, &mut right, 0, &mut events);
        sim.step_1ms(8_554, &events, &mut frame);
        let after = sim.ball(h).unwrap();

        // Finite 35 mm wood face below the fold (290,674) -> (312,640) mm.
        let length = 0.022_f32.hypot(0.034);
        let normal = |[x, y, _]: [f32; 3]| (0.034 * x + 0.022 * y) / length;
        let gap = |[x, y, z]: [f32; 3]| {
            let p = [x - 0.290, y - 0.674, z];
            let along = (0.022 * p[0] - 0.034 * p[1]) / length;
            assert!((0.0..length).contains(&along) && (R..0.035).contains(&z));
            normal(p) - R
        };
        let closing = normal(before.velocity_m_s);
        let rebound = normal(after.velocity_m_s);
        let toi = gap(before.position_m) / -closing;
        assert!(closing < -0.9 && (0.0..DT).contains(&toi));
        assert!(rebound > 0. && (rebound / -closing - 0.25).abs() < 0.01);
        let residual = gap(after.position_m);
        assert!(residual >= 0. && (residual - rebound * (DT - toi)).abs() < 1e-5);
        assert!(after.velocity_m_s[2] < 0.);
        eprintln!(
            "VUK face t=8553 + {} ms, normal speed {closing} to {rebound} m/s",
            toi / DT
        );
        healthy(&sim);
    });
}

// A hit on the underside of the glass. Both shots are sliding fast
// enough to use the full friction impulse. Compare normal restitution,
// the ratio of impulses and the time left to fall in the impact tick.
fn check_glass_hit(before: BallState, after: BallState) {
    let (gy, gz) = gravity();
    let [u, v, w] = before.velocity_m_s;
    let [vx, vy, vz] = after.velocity_m_s;
    let lid = 0.122 - R;
    let normal = w - gz * DT;
    let toi = (lid - before.position_m[2]) / normal;
    assert!(normal > 0.19 && (0.0..DT).contains(&toi));
    assert!((-vz / normal - 0.45).abs() < 0.001);
    let tangent = (vx - u).hypot(vy - v + gy * DT);
    assert!((tangent / (normal - vz) - 0.15).abs() < 0.001);
    assert!((after.position_m[2] - (lid + vz * (DT - toi))).abs() < 1e-5);
}

// A launched shot with substantial axial spin reaches the high end of
// the wire in flight. The former short left rail let this ball bank over
// the bridge even with the blade at rest. Keep every button edge identical
// except for Action. Include both the linked upper stroke and the return.
#[test]
fn spinning_ramp_shot_takes_the_selected_route() {
    use CabinetInput::{Action, Launch, LeftFlipper, RightFlipper, Start};
    // Standard 937, seed 1 with nudging off. Add the gate selection
    // and an upper stroke in the middle of its 12 ms hitting window.
    let presses = [
        (121, 221, Start),
        (1330, 1868, Launch),
        (3713, 4267, Launch),
        (5767, 6469, Launch),
        (7888, 9130, RightFlipper),
        (11_455, 11_620, RightFlipper),
        (11_879, 11_944, Action),
        (12_074, 12_309, LeftFlipper),
        (14_251, 14_344, RightFlipper),
    ];
    on_big_stack(move || {
        for open in [false, true] {
            let mut sim = load_seeded(2_243_109_707_722_953_116);
            let upper = sim.ids().flipper("upper_right").unwrap();
            let mut frame = *sim.snapshot();
            let mut ball = None;
            let mut last: Option<BallState> = None;
            let mut entered = false;
            let mut reached = false;
            let mut glass_hits = 0;
            let mut crossed = false;
            let mut struck = false;
            let mut returned = false;
            for t in 1..=14_800 {
                let edge = presses.iter().find_map(|&(a, b, k)| {
                    ((k != Action || open) && (t == a || t == b))
                        .then(|| InputEvent::button(t * TICK_NS, k, t == a))
                });
                sim.step_1ms(t, edge.as_slice(), &mut frame);
                if t == 1000 {
                    ball = Some(only_ball(&sim));
                }
                // The first trip to the upper deck goes through the
                // centre scoop. The same steel goes up the wire later.
                if (3413..=7413).contains(&t) {
                    let held = sim.ball(ball.unwrap()).expect("lost in the scoop");
                    assert_eq!(held.layer, 0);
                    assert!((held.position_m[0] - 0.257).abs() < 1e-6);
                    assert!((held.position_m[1] - 0.692).abs() < 1e-6);
                } else if t == 7414 {
                    assert_eq!(sim.ball(ball.unwrap()).unwrap().layer, 1);
                }
                if t < 12_075 {
                    continue;
                }
                let b = sim.ball(ball.unwrap()).expect("lost the launched steel");
                let [x, y, z] = b.position_m;
                let [vx, vy, _] = b.velocity_m_s;
                assert_eq!(
                    frame
                        .balls()
                        .iter()
                        .filter(|s| s.position_m == b.position_m)
                        .count(),
                    1
                );
                if let Some(prev) = last.replace(b) {
                    let step = std::array::from_fn(|i| b.position_m[i] - prev.position_m[i]);
                    assert!(square(step) < 0.005_f32.powi(2), "jump at {t}: {step:?}");
                    assert!(z + R <= 0.12201, "above glass at {t}");
                    if prev.position_m[2] > 0.108
                        && prev.velocity_m_s[2] > 0.
                        && b.velocity_m_s[2] < 0.
                    {
                        check_glass_hit(prev, b);
                        glass_hits += 1;
                    }
                    if b.layer == 1 && !entered {
                        assert!(x < 0.190 && (0.550..0.575).contains(&y) && vy > 3.);
                        entered = true;
                    }
                    if entered && !returned {
                        if !reached && y > 0.925 {
                            assert!(vy > 2.5 && z > 0.083 && b.angular_velocity_rad_s[2] < -100.);
                            assert_eq!(sim.switch_hits("ramp_entry"), Some(1));
                            assert_eq!(sim.switch_hits("ramp_made"), Some(1));
                            reached = true;
                        }
                        if b.layer == 0 {
                            assert!(reached && vy < 0.);
                            if open {
                                assert!(
                                    crossed && struck && x > 0.300 && (0.760..0.775).contains(&y)
                                );
                                assert!(z > 0.077);
                            } else {
                                assert!((0.160..0.190).contains(&x) && y < 0.550 && z < 0.015);
                            }
                            returned = true;
                        } else if open {
                            crossed |= reached && x > 0.250 && y > 0.915 && z > 0.078;
                            struck |= crossed
                                && (0.340..0.445).contains(&x)
                                && (0.775..0.830).contains(&y)
                                && prev.velocity_m_s[1] < -0.1
                                && vy > 0.2
                                && vx < -0.5
                                && (160.0..200.0).contains(&sim.flipper_set().angle_deg(upper));
                        } else {
                            assert!(x < 0.205, "crossed with blade retracted at {t}: {b:?}");
                        }
                    }
                }
            }
            assert!(returned, "no return with open={open}");
            assert_eq!(glass_hits, 1, "open={open}");
            healthy(&sim);
        }
    });
}
