//! 6.2 T2: the Sky Deck's two levels in the headless simulation.
//!
//! * (a) A ball in the centre VUK (layer 0) is lifted onto the upper deck
//!   (layer 1) and rolls on the deck at deck height; `vuk_sw` and
//!   `deck_opto` count it.
//! * (b) A ball on the upper deck shot by the `upper_right` flipper (button
//!   `right_flipper`) leaves up the deck towards the drop-target bank, over a
//!   sweep of start positions along the bat.
//! * (c) Balls on different layers never collide: a layer-0 steel ball and
//!   a layer-1 Glo-Ball driven through the same point (offsets, speeds and
//!   approach angles, head-on included) pass through each other with no
//!   velocity change beyond gravity's, while two layer-0 balls on the same
//!   paths collide (control).

mod sky_deck_support;

use pin_sim::Simulation;
use sky_deck_support::{
    DECK_Z_MM, VUK_HOLD_TICKS, at, bundle_manifest, healthy, key, load, on_big_stack, only_ball,
    put_in_vuk, start_game,
};

#[test]
fn vuk_lifts_the_ball_onto_the_upper_deck() {
    on_big_stack(|| {
        let mut s = load();
        s.advance(10);
        start_game(&mut s);
        let h = only_ball(&s);
        let (vuk0, deck0) = (
            s.switch_hits("vuk_sw").unwrap(),
            s.switch_hits("deck_opto").unwrap(),
        );
        put_in_vuk(&mut s, h);
        s.advance(5);
        assert_eq!(s.switch_closed("vuk_sw"), Some(true), "captured");
        assert_eq!(s.switch_hits("vuk_sw").unwrap(), vuk0 + 1);
        // Held for the rules' hold time, then ejected onto the deck.
        // REQ-VIS-007. The drawer hides the ball after 50 ms at rest in
        // the pocket (spec_kp027_balls_gpu). Keep it at the inlet right
        // through the tick before ejection. No intermediate pose can
        // draw a streak from the centre scoop across the field.
        let inlet = s.ball(h).unwrap().position_m;
        let mut lifted_at = None;
        for t in 0..(VUK_HOLD_TICKS as u32 + 3000) {
            s.advance(1);
            let b = s.ball(h).expect("ball on the table");
            if b.layer == 1 {
                assert!((b.position_m[0] - 0.450).abs() < 0.001);
                assert!((b.position_m[1] - 0.960).abs() < 0.001);
                lifted_at = Some(t);
                break;
            }
            assert_eq!(b.layer, 0);
            assert_eq!(b.position_m, inlet, "moving before release at {t}");
        }
        assert!(
            lifted_at.is_some_and(|t| u64::from(t) + 100 > VUK_HOLD_TICKS),
            "lifted after the hold: {lifted_at:?}"
        );
        // On the deck: at deck height, on layer 1, rolling down the deck.
        s.advance(300);
        let b = s.ball(h).unwrap();
        assert_eq!(b.layer, 1);
        let rest_z = (DECK_Z_MM + 13.5) * 1.0e-3;
        assert!(
            (b.position_m[2] - rest_z).abs() < 1.0e-3,
            "z {}",
            b.position_m[2]
        );
        assert!(
            b.position_m[0] > 0.25 && b.position_m[0] < 0.465,
            "{:?}",
            b.position_m
        );
        assert!(
            b.position_m[1] > 0.77 && b.position_m[1] < 1.04,
            "{:?}",
            b.position_m
        );
        assert_eq!(s.switch_hits("deck_opto").unwrap(), deck0 + 1, "deck_opto");
        // It comes back to the main deck through the acrylic return funnel:
        // the layer 1 -> 0 change happens inside the `deck_return`
        // transition zone (not a safety exit such as `deck_exit_left`).
        let ret = bundle_manifest()
            .layer_transitions
            .iter()
            .find(|z| z.id == "deck_return")
            .cloned()
            .expect("deck_return transition");
        assert_eq!((ret.from_layer, ret.to_layer), (1, 0));
        // The engine tests the zone at a CCD sub-step end point; the ball
        // moves on for the rest of the tick after the switch, so the plan
        // position read at the end of that tick may lie just outside the
        // zone. Tolerance: one ball radius (13.5 mm), far less than the
        // distance to any other 1 -> 0 zone's interior.
        let tol_mm = 13.5f32;
        let mut back = None;
        for _ in 0..8000 {
            s.advance(1);
            match s.ball(h) {
                Some(b) if b.layer == 0 => {
                    back = Some(b.position_m);
                    break;
                }
                Some(_) => {}
                None => break,
            }
        }
        let p = back.expect("returned to the main deck");
        let (x, y) = (p[0] * 1.0e3, p[1] * 1.0e3);
        let (lo, hi) = (ret.zone.min, ret.zone.max);
        assert!(
            x >= lo[0] - tol_mm
                && x <= hi[0] + tol_mm
                && y >= lo[1] - tol_mm
                && y <= hi[1] + tol_mm,
            "layer change at ({x}, {y}) mm, outside deck_return {lo:?}..{hi:?}"
        );
        healthy(&s);
    });
}

/// Rest position of a ball on the upper_right flipper's bat, `d` mm from
/// the pivot (pivot (440, 805), rest 202 degrees, radius 9 -> 5.5 mm).
fn on_bat(d: f32) -> (f32, f32) {
    let a = 202f32.to_radians();
    let (ux, uy) = (a.cos(), a.sin());
    // Upper face normal of the bat (pointing up and left).
    let (nx, ny) = (-uy, ux);
    let (nx, ny) = if ny < 0.0 { (-nx, -ny) } else { (nx, ny) };
    let r = 9.0 - 3.5 * d / 52.0 + 13.5 + 0.5;
    (440.0 + ux * d + nx * r, 805.0 + uy * d + ny * r)
}

/// The x (m) at which a ball at `pos` moving with `vel` reaches the line
/// y = `line_y` (m), projected from that one state. A ball already at or
/// past the line (t <= 0) has crossed it: its sampled x is returned.
fn x_at_line(pos: [f32; 3], vel: [f32; 3], line_y: f32) -> f32 {
    let t = (line_y - pos[1]) / vel[1];
    if t <= 0.0 {
        pos[0]
    } else {
        pos[0] + vel[0] * t
    }
}

#[test]
fn bank_line_projection_uses_one_state() {
    // The review's example: pre-stroke y 0.800 m, sample (0.420, 0.880) m,
    // v (0.5, 2.0) m/s: from the sample the ball reaches y 0.995 at
    // x 0.420 + 0.5 * 0.0575 = 0.44875 m (the mixed projection from the
    // pre-stroke y gave 0.4688).
    let x = x_at_line([0.420, 0.880, 0.0], [0.5, 2.0, 0.0], 0.995);
    assert!((x - 0.449).abs() < 1.0e-3, "x {x}");
    assert!((0.360..0.465).contains(&x));
    // Past the line: the sampled x, not a back-extrapolation.
    let x = x_at_line([0.430, 1.000, 0.0], [0.5, 2.0, 0.0], 0.995);
    assert_eq!(x, 0.430);
}

#[test]
fn upper_right_flipper_shoots_up_the_deck_towards_the_drop_bank() {
    on_big_stack(|| {
        for d in [15.0f32, 22.0, 29.0, 36.0, 43.0] {
            let mut s = load();
            s.advance(10);
            let (x, y) = on_bat(d);
            let h = s
                .spawn_ball_on_layer("standard_steel", 1, at(x, y, DECK_Z_MM), [0.0; 3])
                .unwrap();
            // Let it settle against the bat for a moment (it rolls slowly
            // towards the tip).
            s.advance(10);
            s.set_switch("right_flipper", true).unwrap();
            s.advance(40);
            let b = s.ball(h).unwrap();
            let v = b.velocity_m_s;
            let speed = v[0].hypot(v[1]);
            let ang = v[1].atan2(v[0]).to_degrees();
            assert_eq!(b.layer, 1, "d {d}: still on the deck");
            assert!((1.0..8.0).contains(&speed), "d {d}: speed {speed} m/s");
            assert!((60.0..130.0).contains(&ang), "d {d}: direction {ang} deg");
            // Its path crosses the bank's line (y 980..1010) between the
            // bank's ends (x 372..452). Projected from the sampled state
            // alone; a sample already at or past the line counts as crossed
            // at its own x (no back-extrapolation).
            let x_at_bank = x_at_line(b.position_m, v, 0.995);
            assert!(
                (0.360..0.465).contains(&x_at_bank),
                "d {d}: reaches the bank line at x {x_at_bank}"
            );
            s.release_switch("right_flipper").unwrap();
            healthy(&s);
        }
    });
}

/// One pass of two balls through the point (220, 380) mm, 95 mm up (in the
/// air above the main deck, under the glass: no floor or glass contact
/// during the pass; both fall alike, so they meet in 3-D too). Ball A moves along `angle_a` degrees at `speed` m/s, ball B
/// along `angle_a + approach` at the same speed, B offset sideways by
/// `offset` mm. Returns the largest velocity change of either ball beyond
/// free fall (m/s) and the closest plan-view centre distance (mm).
fn pass(layer_b: u8, profile_b: &str, speed: f32, approach: f32, offset: f32) -> (f32, f32) {
    let mut s = load();
    s.advance(5);
    let (cx, cy, z) = (220.0f32, 380.0f32, 95.0f32);
    // Each ball starts 40 mm before the meeting point.
    let lead_mm = 40.0f32;
    let dir = |deg: f32| {
        let a = deg.to_radians();
        (a.cos(), a.sin())
    };
    let (ax, ay) = dir(0.0);
    let (bx, by) = dir(approach);
    let start = |ux: f32, uy: f32, off: f32| {
        // `off` mm to the left of the path.
        let d = lead_mm;
        [
            (cx - ux * d - uy * off) * 1.0e-3,
            (cy - uy * d + ux * off) * 1.0e-3,
            z * 1.0e-3,
        ]
    };
    let a = s
        .spawn_ball_on_layer(
            "standard_steel",
            0,
            start(ax, ay, 0.0),
            [ax * speed, ay * speed, 0.0],
        )
        .unwrap();
    let b = s
        .spawn_ball_on_layer(
            profile_b,
            layer_b,
            start(bx, by, offset),
            [bx * speed, by * speed, 0.0],
        )
        .unwrap();
    let va0 = s.ball(a).unwrap().velocity_m_s;
    let vb0 = s.ball(b).unwrap().velocity_m_s;
    let g = s.solver().config().gravity;
    let mut closest = f32::INFINITY;
    let mut worst = 0.0f32;
    let ticks = (lead_mm / speed) as u32 + 25;
    for t in 1..=ticks {
        s.advance(1);
        let (pa, pb) = (s.ball(a).unwrap(), s.ball(b).unwrap());
        let d = (pa.position_m[0] - pb.position_m[0]).hypot(pa.position_m[1] - pb.position_m[1]);
        closest = closest.min(d * 1000.0);
        let secs = t as f32 * 1.0e-3;
        for (v0, now) in [(va0, pa.velocity_m_s), (vb0, pb.velocity_m_s)] {
            let dv = (0..3)
                .map(|i| now[i] - (v0[i] + g[i] * secs))
                .map(|x| x * x)
                .sum::<f32>()
                .sqrt();
            worst = worst.max(dv);
        }
    }
    healthy(&s);
    (worst, closest)
}

#[test]
fn balls_on_different_layers_never_collide() {
    on_big_stack(|| {
        for speed in [0.5f32, 1.5, 3.0] {
            for approach in [180.0f32, 135.0, 90.0] {
                for offset in [0.0f32, 8.0, 18.0] {
                    let (dv, closest) = pass(1, "uv_globall", speed, approach, offset);
                    assert!(
                        closest < 27.0,
                        "{speed} m/s, {approach} deg, {offset} mm: closest {closest} mm"
                    );
                    assert!(
                        dv < 1.0e-3,
                        "different layers interacted: {speed} m/s, {approach} deg, \
                         {offset} mm: dv {dv} m/s"
                    );
                    // Control: the same paths on one layer collide.
                    let (dv, _) = pass(0, "uv_globall", speed, approach, offset);
                    assert!(
                        dv > 0.1 * speed,
                        "same layer did not collide: {speed} m/s, {approach} deg, \
                         {offset} mm: dv {dv} m/s"
                    );
                }
            }
        }
    });
}

#[test]
fn a_ball_on_the_deck_passes_over_a_ball_below() {
    // The real table: a layer-1 Glo-Ball rolling down the deck over a
    // layer-0 steel ball rolling up the main deck under it.
    on_big_stack(|| {
        let mut s: Simulation = load();
        s.advance(5);
        let up = s
            .spawn_ball_on_layer(
                "uv_globall",
                1,
                at(300.0, 900.0, DECK_Z_MM),
                [0.0, -0.3, 0.0],
            )
            .unwrap();
        let down = s
            .spawn_ball_on_layer("standard_steel", 0, at(300.0, 820.0, 0.0), [0.0, 0.6, 0.0])
            .unwrap();
        let mut closest = f32::INFINITY;
        for _ in 0..120 {
            s.advance(1);
            let (a, b) = (s.ball(up).unwrap(), s.ball(down).unwrap());
            assert_eq!((a.layer, b.layer), (1, 0));
            closest = closest
                .min((a.position_m[0] - b.position_m[0]).hypot(a.position_m[1] - b.position_m[1]));
        }
        assert!(closest < 0.027, "plan-view closest {closest} m");
        assert!(
            s.ball(up).unwrap().velocity_m_s[1] < 0.0,
            "Glo-Ball still rolling down"
        );
        assert!(
            s.ball(down).unwrap().velocity_m_s[1] > 0.0,
            "steel ball still rolling up"
        );
        let _ = key::BALL;
        healthy(&s);
    });
}

/// Recreate the flight just before impact. Retain the measured spin because
/// friction at the rail changes which side of the guide a loft lands on.
fn launch_with_spin(
    s: &mut Simulation,
    profile: &str,
    position: [f32; 3],
    velocity: [f32; 3],
    spin: [f32; 3],
) -> pin_sim::BallHandle {
    let h = s.spawn_ball(profile, position, velocity).unwrap();
    let mut ball = s.ball(h).unwrap();
    ball.angular_velocity_rad_s = spin;
    assert!(s.set_ball_state(h, &ball));
    h
}

#[test]
fn opposing_multiball_returns_cannot_bridge_the_right_inlane() {
    // Seed 1, Standard 109, tick 71240. The descending steel ball and
    // ascending Glo-Ball formed a stationary arch at y=424 and 420 mm.
    on_big_stack(|| {
        let mut s = load();
        let steel = launch_with_spin(
            &mut s,
            "standard_steel",
            [0.39172083, 0.46800482, 0.0135],
            [0.056544915, -0.3630261, 0.0],
            [26.890821, 4.188512, 5.1149263],
        );
        let glo = launch_with_spin(
            &mut s,
            "uv_globall",
            [0.42154583, 0.3853808, 0.0135],
            [0.0013771827, 0.39199442, 1.5521984e-10],
            [-29.036621, 0.10201352, 34.24543],
        );
        for h in [steel, glo] {
            assert!(s.ball(h).unwrap().position_m[1] > 0.32);
        }
        assert_both_pass_the_sling(&mut s, [steel, glo]);
    });
}

/// Standard 6, tick 66100. These balls are moving in the same direction.
/// The steel ball drops from the upper deck while the Glo-Ball rolls
/// beside it. A tapered throat used to let them bridge the two guards
/// side by side, at (415, 563) and (440, 553) mm.
#[test]
fn simultaneous_deck_and_orbit_returns_clear_the_right_guards() {
    on_big_stack(|| {
        let mut s = load();
        let steel = launch_with_spin(
            &mut s,
            "standard_steel",
            [0.3968776, 0.70713603, 0.04203667],
            [0.10942146, -0.77614486, -0.8382378],
            [14.093233, 11.667402, 7.1484895],
        );
        let glo = launch_with_spin(
            &mut s,
            "uv_globall",
            [0.4533992, 0.6643413, 0.0135376565],
            [-0.039139796, -0.49863684, 0.04279346],
            [36.93606, -2.899244, 7.496331],
        );
        assert_both_pass_the_sling(&mut s, [steel, glo]);
    });
}

/// Seed 1, Novice 901 at tick 90630. Both balls are airborne after the
/// deck drop. The leading ball glanced off the wing and held the other
/// against the return guide at (401, 688) and (425, 700) mm.
#[test]
fn paired_deck_drops_clear_the_wing_and_return_guide() {
    on_big_stack(|| {
        for (rear, front) in [
            ("standard_steel", "uv_globall"),
            ("uv_globall", "standard_steel"),
        ] {
            for dx in [-0.001, 0.0, 0.001] {
                for dy in [-0.001, 0.0, 0.001] {
                    let mut s = load();
                    let trailing = launch_with_spin(
                        &mut s,
                        rear,
                        [0.40826342 + dx, 0.7275928 + dy, 0.037699282],
                        [0.20095728, -0.51159704, -0.88697267],
                        [30.410347, 14.885724, 4.446938],
                    );
                    let leading = launch_with_spin(
                        &mut s,
                        front,
                        [0.3900077, 0.7061299, 0.018860945],
                        [0.07241204, -0.4267622, -0.2288136],
                        [26.342747, 5.364216, -1.6111798],
                    );
                    assert_pass_before(&mut s, [trailing, leading], 2500);
                }
            }
        }
    });
}

/// Standard 451, seed 1 at tick 21760. The steel has just bounced on the
/// playfield and the Glo-Ball is still falling. The straight deflector
/// let one settle on the return tip and hold the other at the shooter wall.
#[test]
fn following_drop_clears_the_shooter_divider() {
    on_big_stack(|| {
        for (front, rear) in [
            ("standard_steel", "uv_globall"),
            ("uv_globall", "standard_steel"),
        ] {
            for dx in [-0.001, 0.0, 0.001] {
                for dv in [-0.030, 0.0, 0.030] {
                    let mut s = load();
                    let leading = launch_with_spin(
                        &mut s,
                        front,
                        [0.40346295, 0.7326654, 0.014685893],
                        [0.1471408, -0.3357236, 0.24253213],
                        [24.539371, 10.899318, 25.585764],
                    );
                    let trailing = launch_with_spin(
                        &mut s,
                        rear,
                        [0.40128243 + dx, 0.76347834, 0.07645037],
                        [0.20498186 + dv, -0.31574547, -0.19474965],
                        [21.756496, 15.531328, -20.73116],
                    );
                    assert_pass_before(&mut s, [leading, trailing], 2500);
                }
            }
        }
    });
}

/// Standard 224, seed 1 at tick 224820. With the return starting just
/// below the wing, the lighter ball on the bevel held the heavier one
/// against the moving wing. Start before either ball touches down.
#[test]
fn leading_ball_cannot_prop_up_a_second_drop_on_the_wing() {
    on_big_stack(|| {
        for (dx, dy) in [(0., 0.), (0.001, -0.001), (-0.001, 0.001)] {
            let mut s = load();
            let steel = launch_with_spin(
                &mut s,
                "standard_steel",
                [0.39028877 + dx, 0.75090355 + dy, 0.0695068],
                [0.19907191, -0.46407092, -0.4138297],
                [30.922424, 14.792099, -4.231259],
            );
            let glo = launch_with_spin(
                &mut s,
                "uv_globall",
                [0.39844775, 0.7197791, 0.026086139],
                [0.11440303, -0.5390989, -1.0063075],
                [31.514278, 8.441225, 8.521072],
            );
            assert_both_pass_the_sling(&mut s, [steel, glo]);
        }
    });
}

/// Standard 885 at tick 43200. A falling Glo-Ball strikes rolling steel
/// before the guard. They wedged on the guide tip and the opposing bevel
/// at (409.2, 544.9) and (436.2, 545.4) mm with both velocities zero.
#[test]
fn glancing_deck_drop_cannot_bridge_the_sling_guide() {
    on_big_stack(|| {
        // Earlier deflection alone still jammed with a small shift of
        // the falling ball and 10 mm/s less horizontal steel speed.
        for (dx, dy, dv) in [(0., 0., 0.), (-0.002, 0.001, -0.010)] {
            let mut s = load();
            let steel = launch_with_spin(
                &mut s,
                "standard_steel",
                [0.37749052, 0.6388731, 0.0135],
                [0.20085676 + dv, 0.008512025, 0.0],
                [-0.63052034, 14.878278, -37.390606],
            );
            let glo = launch_with_spin(
                &mut s,
                "uv_globall",
                [0.38884044 + dx, 0.7255121 + dy, 0.07235623],
                [0.07431402, -1.2599139, -0.34132102],
                [9.333613, 8.583342, 3.1657002],
            );
            assert_both_pass_the_sling(&mut s, [steel, glo]);
        }
    });
}

/// Two balls entering the descending turn abreast, with slightly
/// different speeds. A continuous tapered guide holds them indefinitely
/// at y=766 mm. A 47 mm entry after the break traps them near y=706.
#[test]
fn simultaneous_orbits_can_split_before_the_inlane() {
    on_big_stack(|| {
        for (phase, vx, lag, speed) in [
            (0.0, 0.03, 0.12, 0.70),
            (0.005, -0.03, 0.12, 0.70),
            (0.015, 0.03, 0.0, 0.82),
        ] {
            let launch = |s: &mut Simulation, speed: f32| {
                let left = launch_with_spin(
                    s,
                    "standard_steel",
                    [0.406, 0.86, 0.0135],
                    [vx, -speed, 0.0],
                    [speed / 0.0135, vx / 0.0135, 2.0],
                );
                let vy = -speed + lag;
                let right = launch_with_spin(
                    s,
                    "uv_globall",
                    [0.453, 0.86 + phase, 0.0135],
                    [vx, vy, 0.0],
                    [-vy / 0.0135, vx / 0.0135, 2.0],
                );
                [left, right]
            };

            // Keep the 2 s end-to-end check for all three phasings with
            // rolling entries that still strike the Falcon's right wing.
            let mut s = load();
            let pair = launch(&mut s, speed);
            assert_both_pass_the_sling(&mut s, pair);
            assert!(s.switch_hits("falcon_hit").unwrap() > 0);

            // At the original 0.65 m/s, the Falcon deflects steel toward
            // the sling. Both clear the orbit guards by 1439 ms, then
            // steel rebounds near the sling and passes y=320 at 2098,
            // 2002 and 2077 ms respectively. Bound both stages so a delay
            // at the turn cannot hide in the extra rebound time.
            let mut s = load();
            let pair = launch(&mut s, 0.65);
            s.advance(1500);
            assert!(s.switch_hits("falcon_hit").unwrap() > 0);
            assert!(
                pair.iter()
                    .all(|&h| s.ball(h).unwrap().position_m[1] < 0.40)
            );
            assert_pass_before(&mut s, pair, 650);
        }
    });
}

fn assert_both_pass_the_sling(s: &mut Simulation, balls: [pin_sim::BallHandle; 2]) {
    assert_pass_before(s, balls, 2000);
}

fn assert_pass_before(s: &mut Simulation, balls: [pin_sim::BallHandle; 2], ticks: usize) {
    // Track each ball separately through the shoulder of the sling,
    // before either can disappear into the trough.
    let mut passed = [false; 2];
    for _ in 0..ticks {
        s.advance(1);
        for (i, h) in balls.into_iter().enumerate() {
            if !passed[i] {
                passed[i] = s.ball(h).unwrap().position_m[1] < 0.32;
            }
        }
        if passed == [true; 2] {
            break;
        }
    }
    healthy(s);
    assert_eq!(passed, [true; 2], "both balls must clear the divider");
}

#[test]
fn airborne_glo_ball_cannot_land_behind_either_orbit_rail() {
    // Seed 1. Standard 704 at tick 75085 entered the inner triangle.
    // Expert 873 at tick 134480 fell behind the outer rail by the cabinet.
    on_big_stack(|| {
        for (p, v, spin) in [
            (
                [0.05911113, 0.66348165, 0.06290389],
                [1.1579007, 1.1054692, 0.24023373],
                [-19.14891, 91.81203, 129.09602],
            ),
            (
                [0.05289035, 0.66325104, 0.08055276],
                [-0.61519814, -0.6144583, -0.6517351],
                [-8.895583, -26.420189, 60.124596],
            ),
        ] {
            let mut s = load();
            let h = launch_with_spin(&mut s, "uv_globall", p, v, spin);
            for _ in 0..2000 {
                s.advance(1);
                if s.ball(h).unwrap().position_m[1] < 0.55 {
                    break;
                }
            }
            let end = s.ball(h).unwrap();
            assert!(end.position_m[1] < 0.55, "loft from {p:?}: {end:?}");
            healthy(&s);
        }
    });
}

fn guide_layer(id: &str) -> u8 {
    bundle_manifest()
        .splines
        .iter()
        .find(|s| s.id == id)
        .expect("guide in bundle")
        .layer
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.into_iter()
        .zip(b)
        .map(|(x, y)| (x - y) * (x - y))
        .sum::<f32>()
        .sqrt()
}

// A 1 ms tick at v m/s covers v mm. Allow 1 mm for contact correction
// and rounding, less than 4% of the ball diameter. A bad handoff once
// moved a 2.9 m/s ball 24.6 mm in a single tick.
fn assert_bridge_step(before: pin_core::snapshot::BallState, after: pin_core::snapshot::BallState) {
    let speed = distance(before.velocity_m_s, [0.; 3]).max(distance(after.velocity_m_s, [0.; 3]));
    let step_mm = 1000. * distance(before.position_m, after.position_m);
    assert!(
        step_mm <= speed + 1.,
        "step {step_mm} mm at {speed} m/s: {before:?} -> {after:?}"
    );
    assert!(
        after.position_m[2] > DECK_Z_MM * 0.001,
        "fell below the bridge: {after:?}"
    );
}

/// Expert 684 at tick 163330. A Glo-Ball rolls back onto the bridge while
/// steel is crossing in the other direction. An overlap at the seam used
/// to push the Glo-Ball clear of both rails, through the floor in 216 ms.
/// Vary the approaching balls' offsets and relative speed independently.
#[test]
fn bridge_collision_keeps_the_returning_ball_on_the_deck() {
    on_big_stack(|| {
        let layer = guide_layer("bridge_rail_lower");
        let mut s = load();
        for dx in [-0.003, 0., 0.003] {
            for dy in [-0.003, 0., 0.003] {
                for dv in [-0.1, 0., 0.1] {
                    let steel = s
                        .spawn_ball_on_layer(
                            "standard_steel",
                            layer,
                            [0.2479743 + dx, 0.93177587, 0.078499995],
                            [0.0148655865, -0.0033870742, -6.6564315e-10],
                        )
                        .unwrap();
                    let mut a = s.ball(steel).unwrap();
                    a.angular_velocity_rad_s = [0.25089607, 1.1011544, -0.40163836];
                    assert!(s.set_ball_state(steel, &a));
                    let glo = s
                        .spawn_ball_on_layer(
                            "uv_globall",
                            1,
                            [0.2908002, 0.9423933 + dy, 0.078499995],
                            [-3.3412898 + dv, -1.1432898, -1.430891e-10],
                        )
                        .unwrap();
                    let mut b = s.ball(glo).unwrap();
                    b.angular_velocity_rad_s = [-4.283486, -16.800318, -113.47508];
                    assert!(s.set_ball_state(glo, &b));

                    let mut crossed = false;
                    let mut returned = false;
                    for _ in 0..250 {
                        s.advance(1);
                        let steel_next = s.ball(steel).expect("steel lost at the bridge");
                        let glo_next = s.ball(glo).expect("Glo-Ball lost at the bridge");
                        assert_bridge_step(a, steel_next);
                        assert_bridge_step(b, glo_next);
                        a = steel_next;
                        b = glo_next;
                        // Both surfaces are at the same height, so neither
                        // centre can pass through the other at a layer change.
                        assert!(
                            distance(a.position_m, b.position_m) >= 0.026,
                            "overlap at dx={dx} dy={dy} dv={dv}: {a:?} {b:?}"
                        );
                        crossed |=
                            b.layer == layer && distance(a.position_m, b.position_m) <= 0.031;
                        returned |= crossed
                            && b.layer == 1
                            && b.position_m[0] > 0.284
                            && b.velocity_m_s[0] > 0.;
                    }
                    assert!(returned, "no rebound at dx={dx} dy={dy} dv={dv}: {b:?}");
                    // Follow the recorded collision all the way through the
                    // open edge. The adjacent cases exercise contact only.
                    if dx == 0. && dy == 0. && dv == 0. {
                        for _ in 250..4000 {
                            s.advance(1);
                            let b = s.ball(glo).expect("lost before deck return");
                            if b.layer == 0 {
                                assert!(b.position_m[1] < 0.770, "fell through deck: {b:?}");
                                break;
                            }
                            assert!(b.position_m[2] > DECK_Z_MM * 0.001);
                        }
                        assert_eq!(s.ball(glo).unwrap().layer, 0);
                    }
                    healthy(&s);
                    for h in s.ball_handles() {
                        assert!(s.remove_ball(h));
                    }
                }
            }
        }
    });
}

/// A clear bridge must carry shots in either direction, including shallow
/// diagonals that pass near the rail ends. Exercise both ball profiles.
#[test]
fn bridge_is_continuous_in_both_directions() {
    on_big_stack(|| {
        let mut s = load();
        let landing = guide_layer("landing_top");
        for profile in ["standard_steel", "uv_globall"] {
            for (from, to, x, sign) in [(landing, 1, 190., 1.), (1, landing, 300., -1.)] {
                for y in [950., 970.] {
                    for speed in [1.5, 3.5] {
                        for slope in [-0.125, 0., 0.125] {
                            let h = s
                                .spawn_ball_on_layer(
                                    profile,
                                    from,
                                    at(x, y, DECK_Z_MM),
                                    [sign * speed, slope * speed, 0.],
                                )
                                .unwrap();
                            let mut b = s.ball(h).unwrap();
                            for _ in 0..120 {
                                s.advance(1);
                                let next = s.ball(h).expect("lost at rail end");
                                assert_eq!(next.layer, 1);
                                assert_bridge_step(b, next);
                                b = next;
                                if (b.position_m[0] - x * 0.001) * sign > 0.100 {
                                    break;
                                }
                            }
                            assert!(
                                (b.position_m[0] - x * 0.001) * sign > 0.100,
                                "blocked crossing: {x}, {y}, {speed}, {slope}, {b:?}"
                            );
                            assert_eq!(b.layer, to);
                            healthy(&s);
                            assert!(s.remove_ball(h));
                        }
                    }
                }
            }
        }
    });
}

/// Moving a handoff away from the recorded impact can simply move the
/// overlap to the landing. Catch up from either side and meet head-on,
/// swapping the profiles so both balls take each role.
#[test]
fn bridge_landing_resolves_staggered_and_opposing_pairs() {
    on_big_stack(|| {
        let mut s = load();
        let landing = guide_layer("landing_top");
        let bridge = guide_layer("bridge_rail_lower");
        for (left, right) in [
            ("standard_steel", "uv_globall"),
            ("uv_globall", "standard_steel"),
        ] {
            for (vl, vr) in [(0.25, -2.2), (3.2, 0.25), (-0.25, -3.2)] {
                for x in [191., 204.] {
                    for y in [952., 968.] {
                        for dy in [-3., 0., 3.] {
                            let l = s
                                .spawn_ball_on_layer(
                                    left,
                                    landing,
                                    at(x, y, DECK_Z_MM),
                                    [vl, 0., 0.],
                                )
                                .unwrap();
                            let r = s
                                .spawn_ball_on_layer(
                                    right,
                                    bridge,
                                    at(x + 43., y + dy, DECK_Z_MM),
                                    [vr, 0., 0.],
                                )
                                .unwrap();
                            let mut a = s.ball(l).unwrap();
                            let mut b = s.ball(r).unwrap();
                            let mut closest = f32::INFINITY;
                            let mut separated = false;
                            for _ in 0..20 {
                                s.advance(1);
                                let next_a = s.ball(l).expect("lost on landing");
                                let next_b = s.ball(r).expect("lost on bridge");
                                assert_bridge_step(a, next_a);
                                assert_bridge_step(b, next_b);
                                a = next_a;
                                b = next_b;
                                assert!(a.layer > 0 && b.layer > 0);
                                let gap = distance(a.position_m, b.position_m);
                                closest = closest.min(gap);
                                separated |= a.velocity_m_s[0] < b.velocity_m_s[0];
                            }
                            assert!(
                                (0.026..=0.031).contains(&closest) && separated,
                                "gap {closest} m at {x} {y} {dy} {vl} {vr}: {a:?} {b:?}"
                            );
                            healthy(&s);
                            assert!(s.remove_ball(l));
                            assert!(s.remove_ball(r));
                        }
                    }
                }
            }
        }
    });
}

/// The two acrylic triangles abut along the full landing seam. Check the
/// indexed, transformed faces used by the renderer, including the chrome
/// edges where independently generated guides meet.
#[test]
fn landing_material_faces_meet_the_bridge_at_collision_height() {
    let vfs = pin_assets::Vfs::open(sky_deck_support::sky_deck_bundle()).unwrap();
    let scene = pin_assets::load_gltf(&vfs, "playfield.glb").unwrap();
    let faces = |name: &str, material: &str, collider: bool, edge: [[f32; 3]; 2]| {
        let mesh = scene.meshes.iter().find(|m| m.name == name).unwrap();
        assert_eq!(mesh.extras.collision_layer, Some(1));
        assert_eq!(mesh.extras.collider, collider);
        assert_eq!(scene.materials[mesh.material.unwrap()].name, material);
        let world_mm = |index: u32| {
            let [x, y, z] = mesh.positions[index as usize];
            let [a, b, c, t] = mesh.transform;
            std::array::from_fn(|i| 1000. * (x * a[i] + y * b[i] + z * c[i] + t[i]))
        };
        assert!(
            mesh.indices.chunks_exact(3).any(|tri| {
                edge.iter()
                    .all(|endpoint| tri.iter().any(|&i| distance(world_mm(i), *endpoint) < 0.01))
            }),
            "{name} missing seam edge {edge:?}"
        );
    };
    for name in ["decks[1]", "decks[2]"] {
        faces(
            name,
            "acrylic",
            true,
            [[205., 910., DECK_Z_MM], [205., 1002., DECK_Z_MM]],
        );
    }
    let table = bundle_manifest();
    for (end, start, y) in [
        ("landing_right", "bridge_rail_lower", 927.),
        ("landing_top", "bridge_rail_upper", 1000.),
    ] {
        // Guides can meet before the acrylic seam. Verify both the joint
        // and the point where the rail crosses between the two surfaces.
        let guide = |id: &str| table.splines.iter().find(|rail| rail.id == id).unwrap();
        let contact = *guide(end).points.last().unwrap();
        assert_eq!(guide(start).points.first(), Some(&contact));
        assert_eq!(contact[2], DECK_Z_MM);
        for id in [end, start] {
            faces(
                &format!("visual:{id}"),
                "chrome",
                false,
                [contact, [contact[0], contact[1], 100.]],
            );
        }
        let seam = [205., y, DECK_Z_MM];
        assert!(guide(start).points.contains(&seam));
        if contact != seam {
            faces(
                &format!("visual:{start}"),
                "chrome",
                false,
                [seam, [205., y, 100.]],
            );
        }
    }
}

const RETURN_PAIRS: [(&str, &str); 4] = [
    ("standard_steel", "uv_globall"),
    ("uv_globall", "standard_steel"),
    ("standard_steel", "standard_steel"),
    ("uv_globall", "uv_globall"),
];

/// Novice 177, seed 1 at tick 72100. Steel caught up to the slower
/// Glo-Ball on the back of the VUK. The pair formed an arch between
/// the wood and the moving wing. Test both orders and equal masses.
#[test]
fn descending_pair_files_past_the_scoop_and_wing() {
    on_big_stack(|| {
        for (rear, front) in RETURN_PAIRS {
            for dx in [0., -0.004, 0.004] {
                let mut s = load();
                let trailing = launch_with_spin(
                    &mut s,
                    rear,
                    [0.33922687 + dx, 0.7992789, 0.0135],
                    [0.033467475, -0.4317772, 0.],
                    [31.983494, 2.479072, 0.],
                );
                let leading = launch_with_spin(
                    &mut s,
                    front,
                    [0.34981412, 0.73307496, 0.0135],
                    [-0.17872502, -0.035516288, -1.5521984e-10],
                    [12.086902, -10.768202, 7.5459967],
                );
                let mut cleared = [false; 2];
                for _ in 0..1500 {
                    s.advance(1);
                    for (i, h) in [trailing, leading].into_iter().enumerate() {
                        if !cleared[i] {
                            let [x, y, _] = s.ball(h).unwrap().position_m;
                            if y < 0.580 {
                                assert!((0.270..0.430).contains(&x), "wrong lane {x}");
                                cleared[i] = true;
                            }
                        }
                    }
                    if cleared == [true; 2] {
                        break;
                    }
                }
                assert_eq!(cleared, [true; 2], "{rear} behind {front}, dx={dx}");
                healthy(&s);
            }
        }
    });
}

#[derive(Clone, Copy)]
enum Exit {
    Inlane,
    Playfield,
}

// Keep both balls in play through the throat. Track the two exits
// independently, before either ball can hit the bat or drain.
#[track_caller]
fn check_left_return(s: &mut Simulation, balls: [pin_sim::BallHandle; 2], second: Exit) {
    let mut exited = [false; 2];
    for _ in 0..1500 {
        s.advance(1);
        for (i, route) in [Exit::Inlane, second].into_iter().enumerate() {
            if exited[i] {
                continue;
            }
            let [x, y, _] = s.ball(balls[i]).unwrap().position_m;
            if y < 0.240 || x > 0.150 {
                match route {
                    Exit::Inlane => assert!(y < 0.240 && (0.096..0.114).contains(&x), "{x}, {y}"),
                    Exit::Playfield => assert!(x > 0.150 && y > 0.240, "{x}, {y}"),
                }
                exited[i] = true;
                assert!(s.remove_ball(balls[i]));
            }
        }
        if exited == [true; 2] {
            healthy(s);
            return;
        }
    }
    panic!("left sling held a return: {:?}", balls.map(|h| s.ball(h)));
}

/// Static equilibrium found by perturbing return 416. Both balls are
/// supported by the floor. The lighter one also bears on the steel tip
/// and the other on the wooden divider. Test that a real nudge breaks
/// the arch without a timer, a scripted eject or a tilt.
#[test]
fn digital_nudges_release_a_pair_balanced_at_the_sling() {
    use pin_core::{CabinetAxis, InputEvent, SimStep, TICK_NS};
    use pin_input::{DIGITAL_NUDGE_MS, DIGITAL_NUDGE_STRENGTH};

    on_big_stack(|| {
        let mut s = load();
        let initial = [
            ("uv_globall", [0.061015416, 0.35734057, 0.0135]),
            ("standard_steel", [0.044946715, 0.37903842, 0.0135]),
        ];
        let pair = initial.map(|(profile, pos)| s.spawn_ball(profile, pos, [0.; 3]).unwrap());
        s.advance(1_000);
        for (h, (_, pos)) in pair.into_iter().zip(initial) {
            let p = s.ball(h).unwrap().position_m;
            assert!(
                p.into_iter()
                    .zip(pos)
                    .all(|(x, x0)| (x - x0).abs() < 0.0001),
                "{p:?}"
            );
        }
        let mut pending = pair.to_vec();
        let mut snap = Default::default();
        for ms in 0..2_000 {
            let edge = match ms % 250 {
                0 => Some(-DIGITAL_NUDGE_STRENGTH),
                DIGITAL_NUDGE_MS => Some(0.),
                _ => None,
            };
            let time = s.tick() * TICK_NS;
            let input = edge
                .filter(|_| ms < 750)
                .map(|value| InputEvent::axis(time, CabinetAxis::NudgeX, value));
            s.step_1ms(s.tick() + 1, input.as_slice(), &mut snap);
            assert!(!s.mech_set().tilt_closed());
            pending.retain(|&h| {
                let [x, y, _] = s.ball(h).unwrap().position_m;
                if y < 0.24 || x > 0.15 {
                    assert!(s.remove_ball(h));
                    return false;
                }
                true
            });
        }
        assert!(
            pending.is_empty(),
            "still held after three taps: {pending:?}"
        );
        healthy(&s);
    });
}

/// Expert 416, seed 1 at tick 55970. Two slowly descending balls held
/// each other on the end of the left guard and the opposite divider.
/// Either ball alone could pass. Keep the recorded approach and vary
/// both the offset and which profile leads.
#[test]
fn following_balls_clear_the_left_sling_together() {
    on_big_stack(|| {
        let mut s = load();
        for (lead, trail) in RETURN_PAIRS {
            for dx in [0., -0.004, 0.004] {
                let a = launch_with_spin(
                    &mut s,
                    lead,
                    [0.058632676 + dx, 0.3594914, 0.0135],
                    [0.04336069, -0.14720742, 0.],
                    [10.904254, 3.2119029, -0.13332188],
                );
                let b = launch_with_spin(
                    &mut s,
                    trail,
                    [0.054764673 + dx, 0.3883406, 0.0135],
                    [0.034040883, -0.18790925, 1.0671375e-10],
                    [13.919203, 2.5215468, 6.619195],
                );
                check_left_return(&mut s, [a, b], Exit::Inlane);
            }
        }
    });
}

/// Expert 861, seed 1 at tick 88700. A wider bend passed the two
/// following balls but caught these arrivals side by side. The inside
/// ball should reach the bat while its neighbour clears the sling.
#[test]
fn side_by_side_returns_split_at_the_left_sling() {
    on_big_stack(|| {
        let mut s = load();
        for (left, right) in RETURN_PAIRS {
            for dx in [0., -0.001, 0.001] {
                let a = launch_with_spin(
                    &mut s,
                    left,
                    [0.044842664, 0.3843194, 0.0135],
                    [0.007754638, -0.19821084, 0.],
                    [14.682283, 0.5744176, 0.86109084],
                );
                let b = launch_with_spin(
                    &mut s,
                    right,
                    [0.08037581 + dx, 0.38339198, 0.0135],
                    [-0.22461565, -0.46235552, 8.246026e-11],
                    [34.248558, -16.638197, -9.466922],
                );
                check_left_return(&mut s, [a, b], Exit::Playfield);
            }
        }
    });
}

/// Expert 508, seed 1 at tick 152500. The steel ball came down across
/// the shoulder and held the lighter one against the divider at y=378 mm.
/// A single guide has to pass these two approaches as well as Expert 861.
#[test]
fn crossing_return_glances_off_the_left_guide() {
    on_big_stack(|| {
        let mut s = load();
        for (left, right) in RETURN_PAIRS {
            let a = launch_with_spin(
                &mut s,
                left,
                [0.051345125, 0.4035603, 0.0135],
                [0.026733126, -0.09524126, 1.9402568e-10],
                [7.0549088, 1.9802316, -3.3566635],
            );
            let b = launch_with_spin(
                &mut s,
                right,
                [0.10416637, 0.4142272, 0.0135],
                [-0.23461121, -0.30893487, 0.],
                [22.884064, -17.378609, -10.663335],
            );
            check_left_return(&mut s, [a, b], Exit::Playfield);
        }
    });
}

/// Novice 658. The Glo-Ball banked off the left divider, rolled back
/// uphill, then balanced over the end of the sling guard for 10 seconds.
/// Keep both the recorded bank and slow approach. The latter also probes
/// a nearby steel-ball rest observed with an earlier guard bevel.
#[test]
fn banked_and_slow_returns_clear_the_left_sling_guard() {
    on_big_stack(|| {
        let mut s = load();
        for profile in ["uv_globall", "standard_steel"] {
            // Tick 411050. Include the recorded spin and vary the amount
            // of spin carried into the bank by a quarter in either direction.
            for scale in [1., 0.75, 1.25] {
                let h = launch_with_spin(
                    &mut s,
                    profile,
                    [0.092246525, 0.39042804, 0.0135],
                    [-3.1836855, 1.7529439, 5.5777605e-11],
                    [9.054053, -30.62905, 21.099277].map(|w| w * scale),
                );
                assert_left_inlane_return(&mut s, h);
            }
            // Tick 411300. Offset across the approach by ±2.5 mm and
            // vary horizontal speed by ±5 mm/s independently.
            for dx in [0., -0.0025, 0.0025] {
                for dv in [0., -0.005, 0.005] {
                    let h = launch_with_spin(
                        &mut s,
                        profile,
                        [0.055022433 + dx, 0.35800463, 0.0135],
                        [0.039467704 + dv, -0.008560918, 2.8133706e-10],
                        [0.6341421, 2.9235334, 0.0],
                    );
                    assert_left_inlane_return(&mut s, h);
                }
            }
            // Ordinary rolling deliveries through the narrow part of
            // the lane must pass behind the sling on the same route.
            for x in [0.0475, 0.0485, 0.0495] {
                for speed in [0.25, 0.65, 1., 1.5] {
                    let h = launch_with_spin(
                        &mut s,
                        profile,
                        [x, 0.380, 0.0135],
                        [0., -speed, 0.],
                        [speed / 0.0135, 0., 0.],
                    );
                    assert_left_inlane_return(&mut s, h);
                }
            }
        }
    });
}

fn assert_left_inlane_return(s: &mut Simulation, h: pin_sim::BallHandle) {
    let initial = s.ball(h).unwrap();
    for _ in 0..2500 {
        s.advance(1);
        let b = s.ball(h).expect("lost at left guard");
        let [x, y, _] = b.position_m;
        assert_eq!(b.layer, 0);
        if y < 0.240 {
            // At the bottom of the guard the ball centre runs between
            // the inlane guide and the end of the guard behind the sling.
            assert!(
                (0.096..0.114).contains(&x),
                "missed inlane: {initial:?} -> {b:?}"
            );
            healthy(s);
            assert!(s.remove_ball(h));
            return;
        }
    }
    panic!("failed to clear the sling: {initial:?} -> {:?}", s.ball(h));
}

// Expert game 49, seed 1, t=274851 in the high-backstop trial. The
// rebound reaches 107.8 mm above the playfield. The side sheet alone
// let it clear the wire and enter the sling lane at y=756 mm. Repeat
// from the recorded state and its mirror to isolate both return rails.
#[test]
fn lofted_rollback_stays_between_the_wire_sides() {
    on_big_stack(|| {
        let mut sim = load();
        let layer = guide_layer("ramp_return_left");
        for side in [-1., 1.] {
            for dx in [-0.001, 0., 0.001] {
                for dv in [-0.060, 0., 0.060] {
                    for down in [-0.3, 0., 0.3] {
                        for lift in [-0.085, 0., 0.085] {
                            let p = [0.175 + side * (0.00029263 + dx), 0.9861959, 0.09582322];
                            let v = [
                                side * (-0.16176172 + dv),
                                -1.6018283 + down,
                                0.48858857 + lift,
                            ];
                            let h = sim
                                .spawn_ball_on_layer("standard_steel", layer, p, v)
                                .unwrap();
                            let mut b = sim.ball(h).unwrap();
                            b.angular_velocity_rad_s = [-36.19175, 0., -11.982349 * side];
                            assert!(sim.set_ball_state(h, &b));
                            for _ in 0..3000 {
                                sim.advance(1);
                                let next = sim.ball(h).expect("lost on the wire");
                                let [x, y, z] = next.position_m;
                                assert!(z < 0.1086, "through glass: {p:?} {v:?} {next:?}");
                                if (0.560..0.905).contains(&y) {
                                    assert!(
                                        (0.1555..0.1945).contains(&x),
                                        "over the side: {p:?} {v:?} {next:?}"
                                    );
                                }
                                b = next;
                                if b.layer == 0 {
                                    break;
                                }
                            }
                            assert!(
                                b.layer == 0
                                    && b.position_m[1] < 0.560
                                    && (0.154..0.196).contains(&b.position_m[0]),
                                "missed the mouth: {p:?} {v:?} {b:?}"
                            );
                            assert!(sim.remove_ball(h));
                        }
                    }
                }
            }
        }
        healthy(&sim);
    });
}
