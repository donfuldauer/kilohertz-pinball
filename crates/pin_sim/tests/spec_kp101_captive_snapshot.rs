//! #210 KP-101 (independent tests): captive Newton balls are published as
//! ordinary `balls` entries (REQ-VIS-002, SPEC Appendix A "Dynamic mesh slot
//! convention"; Subphase 2.2, captive balls on a 1D spline).
//!
//! Expected positions are derived from the table text (mm and degrees, D17),
//! never from the simulator: a `newton_ball` is one captive ball on a straight
//! path starting at the mech `position` lifted by one ball radius, running
//! `length` mm along the plan direction `angle_deg`.

mod spec_kp023_support;

use pin_core::input::InputEvent;
use pin_core::sim::SimStep;
use pin_core::snapshot::{BallState, FrameStateSnapshot, MAX_BALLS};
use pin_sim::alloc_guard::{CountingAlloc, count_allocs_split};
use pin_sim::cli::record_pattern;
use pin_sim::{SimConfig, Simulation};
use proptest::test_runner::{Config, TestRunner};
use spec_kp023_support::*;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const GOLDEN_HASH: u64 = 0x25097c21c2c3adc1;

fn load(b: &Bundle) -> Simulation {
    Simulation::load(&b.path(), SimConfig::default()).expect("load bundle")
}

/// A `newton_ball` mech snippet with explicit geometry.
fn newton(id: &str, pos: [f64; 2], angle_deg: f64, length: f64, sw: &str) -> String {
    format!(
        "\n[[mechs]]\nid = \"{id}\"\nkind = \"newton_ball\"\nswitch = \"{sw}\"\n\
         position = [{:.3}, {:.3}, 0.0]\nangle_deg = {angle_deg:.3}\nlength = {length:.3}\n",
        pos[0], pos[1]
    )
}

/// Analytic path of a Newton mech: (start in m, unit direction, length in m).
fn path(pos: [f64; 2], angle_deg: f64, length: f64) -> ([f64; 3], [f64; 3], f64) {
    (
        [pos[0] / 1000.0, pos[1] / 1000.0, f64::from(R)],
        dir(angle_deg),
        length / 1000.0,
    )
}

/// Distance of `p` from the path segment's line (lateral) and its position
/// along the path, m.
fn lateral_and_along(p: [f32; 3], start: [f64; 3], u: [f64; 3]) -> (f64, f64) {
    let d = [
        f64::from(p[0]) - start[0],
        f64::from(p[1]) - start[1],
        f64::from(p[2]) - start[2],
    ];
    let s = d[0] * u[0] + d[1] * u[1];
    let l = [d[0] - s * u[0], d[1] - s * u[1], d[2]];
    ((l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt(), s)
}

fn ball_finite(b: &BallState) -> bool {
    b.position_m
        .iter()
        .chain(&b.orientation)
        .chain(&b.velocity_m_s)
        .chain(&b.angular_velocity_rad_s)
        .all(|c| c.is_finite())
}

type Bits = Vec<[u32; 13]>;

fn ball_bits(sim: &Simulation) -> Bits {
    sim.snapshot()
        .balls()
        .iter()
        .map(|b| {
            let mut o = [0u32; 13];
            for (i, c) in b
                .position_m
                .iter()
                .chain(&b.orientation)
                .chain(&b.velocity_m_s)
                .chain(&b.angular_velocity_rad_s)
                .enumerate()
            {
                o[i] = c.to_bits();
            }
            o
        })
        .collect()
}

/// REQ-VIS-002, Appendix A: with no free ball the snapshot holds exactly the
/// captive ball: finite, layer 0 (the mech's layer), identity orientation,
/// zero angular velocity, and `balls_in_play()` (free balls only) is 0.
#[test]
fn spec_kp101_captive_only_snapshot() {
    let b = bundle("kp101_only", &[NEWTON], QUIET);
    on_sim_thread(move || {
        let mut sim = load(&b);
        for k in 0..60 {
            if k > 0 {
                sim.advance(1);
            }
            let snap = sim.snapshot();
            assert_eq!(snap.ball_count, 1, "tick {}", snap.tick);
            assert_eq!(snap.balls().len(), 1);
            assert_eq!(sim.balls_in_play(), 0, "captive balls are not free balls");
            let ball = snap.balls()[0];
            assert!(ball_finite(&ball), "{ball:?}");
            assert_eq!(ball.layer, 0, "the mech's layer");
            assert_eq!(ball.orientation, [0.0, 0.0, 0.0, 1.0]);
            assert_eq!(ball.angular_velocity_rad_s, [0.0; 3]);
        }
    });
}

/// REQ-VIS-002: a free ball is published first, the captive ball follows;
/// `balls_in_play()` counts free balls only and `balls()[..balls_in_play()]`
/// are exactly the free balls.
#[test]
fn spec_kp101_free_balls_first_then_captive() {
    let b = bundle("kp101_free", &[NEWTON], QUIET);
    let (start, u, len) = path([257.0, 300.0], 90.0, 50.0);
    on_sim_thread(move || {
        let mut sim = load(&b);
        sim.spawn_ball("standard_steel", [0.400, 0.640, R], [0.0, 0.0, 0.0])
            .expect("spawn a free ball");
        sim.advance(1);
        assert_eq!(sim.balls_in_play(), 1);
        let snap = sim.snapshot();
        assert_eq!(snap.ball_count, 2);
        let free = snap.balls()[..sim.balls_in_play()].to_vec();
        assert_eq!(free.len(), 1);
        // The free ball is the one near its spawn point, not on the path.
        assert!((f64::from(free[0].position_m[0]) - 0.400).abs() < 1e-2);
        assert!((f64::from(free[0].position_m[1]) - 0.640).abs() < 1e-2);
        let cap = snap.balls()[1];
        let (lat, along) = lateral_and_along(cap.position_m, start, u);
        assert!(lat <= 1e-6, "captive off its path by {lat}");
        assert!((-1e-6..=len + 1e-6).contains(&along), "along {along}");
        assert_eq!(cap.orientation, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(cap.angular_velocity_rad_s, [0.0; 3]);
        // Two free balls: both precede the captive one.
        sim.spawn_ball("standard_steel", [0.100, 0.640, R], [0.0, 0.0, 0.0])
            .expect("spawn a second free ball");
        sim.advance(1);
        assert_eq!(sim.balls_in_play(), 2);
        let snap = sim.snapshot();
        assert_eq!(snap.ball_count, 3);
        let cap = snap.balls()[2];
        let (lat, _) = lateral_and_along(cap.position_m, start, u);
        assert!(lat <= 1e-6, "the captive ball is last, lateral {lat}");
    });
}

/// REQ-VIS-002 (within 1e-6): at load the captive ball sits at the path start
/// computed analytically from the table's mech `position`, `angle_deg` and
/// `length`; later it stays on the path segment (lateral error and the
/// velocity's off-axis part within tolerance) over a sweep of geometries.
#[test]
fn spec_kp101_captive_position_matches_table_geometry() {
    let cases: [([f64; 2], f64, f64); 4] = [
        ([257.0, 300.0], 90.0, 50.0),
        ([180.0, 420.0], 90.0, 80.0),
        ([300.0, 500.0], 60.0, 70.0),
        ([120.0, 650.0], 135.0, 40.0),
    ];
    for (i, (pos, ang, len)) in cases.into_iter().enumerate() {
        let snippet = newton("k_newton", pos, ang, len, "newton_sw");
        let b = bundle(&format!("kp101_geo{i}"), &[snippet.as_str()], QUIET);
        let (start, u, plen) = path(pos, ang, len);
        on_sim_thread(move || {
            let mut sim = load(&b);
            let ball = sim.snapshot().balls()[0];
            for (c, want) in ball.position_m.iter().zip(start) {
                assert!(
                    (f64::from(*c) - want).abs() <= 1e-6,
                    "case {i}: at load {:?} vs {start:?}",
                    ball.position_m
                );
            }
            for _ in 0..200 {
                sim.advance(1);
                let snap = sim.snapshot();
                assert_eq!(snap.ball_count, 1);
                let ball = snap.balls()[0];
                let (lat, along) = lateral_and_along(ball.position_m, start, u);
                assert!(lat <= 1e-6, "case {i} tick {}: lateral {lat}", snap.tick);
                assert!(
                    (-1e-6..=plen + 1e-6).contains(&along),
                    "case {i} tick {}: along {along}",
                    snap.tick
                );
                let v = ball.velocity_m_s;
                let off = f64::from(v[0]) * u[1] - f64::from(v[1]) * u[0];
                assert!(
                    off.abs() <= 1e-5,
                    "case {i}: velocity off the tangent {off}"
                );
                assert!(f64::from(v[2]).abs() <= 1e-5, "case {i}: vz {}", v[2]);
            }
        });
    }
}

/// SPEC Appendix A: ordering is deterministic. Two loads give bit-identical
/// `balls()` arrays on each of 200 ticks (a free ball strikes the cradle), and
/// several Newton mechs publish in `[[mechs]]` order.
#[test]
fn spec_kp101_order_is_deterministic_and_follows_mechs() {
    let m1 = newton("n_a", [257.0, 300.0], 90.0, 50.0, "newton_sw");
    let m2 = newton("n_b", [150.0, 420.0], 90.0, 50.0, "newton2_sw");
    let m3 = newton("n_c", [350.0, 540.0], 0.0, 40.0, "newton3_sw");
    let extra_sw = "\n[[switches]]\nid = \"newton2_sw\"\nnumber = 30\nkind = \"target\"\nlayer = 0\n\
                    \n[[switches]]\nid = \"newton3_sw\"\nnumber = 31\nkind = \"target\"\nlayer = 0\n";
    let b = bundle(
        "kp101_order",
        &[extra_sw, m1.as_str(), m2.as_str(), m3.as_str()],
        QUIET,
    );
    let starts = [
        path([257.0, 300.0], 90.0, 50.0).0,
        path([150.0, 420.0], 90.0, 50.0).0,
        path([350.0, 540.0], 0.0, 40.0).0,
    ];
    on_sim_thread(move || {
        let mut a = load(&b);
        let mut c = load(&b);
        // Mech order at load: [[mechs]] order, after the (absent) free balls.
        let at_load = a.snapshot().balls().to_vec();
        assert_eq!(at_load.len(), 3);
        for (ball, want) in at_load.iter().zip(starts) {
            for (g, w) in ball.position_m.iter().zip(want) {
                assert!((f64::from(*g) - w).abs() <= 1e-6, "{ball:?} vs {want:?}");
            }
        }
        for k in 0..200u64 {
            if k == 20 {
                for s in [&mut a, &mut c] {
                    s.spawn_ball("standard_steel", [0.257, 0.24, R], [0.0, 1.5, 0.0])
                        .expect("spawn");
                }
            }
            a.advance(1);
            c.advance(1);
            assert_eq!(ball_bits(&a), ball_bits(&c), "tick {}", a.tick());
            let n = a.snapshot().ball_count as usize;
            assert_eq!(n, a.balls_in_play() + 3, "tick {}", a.tick());
            // Captive order stays the mech order every tick.
            let snap = a.snapshot();
            let caps = &snap.balls()[a.balls_in_play()..];
            for (i, (ball, st)) in caps.iter().zip(starts).enumerate() {
                let ang = [90.0, 90.0, 0.0][i];
                let (lat, _) = lateral_and_along(ball.position_m, st, dir(ang));
                assert!(
                    lat <= 1e-6,
                    "tick {}: captive {i} off its chain: {lat}",
                    a.tick()
                );
            }
        }
    });
}

/// R3: the replay hash of the replay fixture is the committed golden, and the
/// hash of a Newton table (struck) is identical across 3 runs; with only the
/// captive ball left, `balls_in_play()` is 0 yet nothing counts as a drain.
#[test]
fn spec_kp101_replay_hash_and_rules_are_free_ball_based() {
    let path = fixture();
    let hash = on_sim_thread(move || {
        let sim = Simulation::load(&path, SimConfig::default()).unwrap();
        let (sim, rec) = record_pattern(sim, 10_000, false);
        assert_eq!(rec.ticks, 10_000);
        sim.state_hash()
    });
    assert_eq!(hash, GOLDEN_HASH, "state_hash {hash:016x}");

    let b = bundle("kp101_hash", &[NEWTON], QUIET);
    let p = b.path();
    let hashes = on_sim_thread(move || {
        (0..3)
            .map(|_| {
                let mut sim = Simulation::load(&p, SimConfig::default()).unwrap();
                for k in 0..400u64 {
                    if k == 30 {
                        let _ = sim.spawn_ball("standard_steel", [0.257, 0.24, R], [0.0, 1.5, 0.0]);
                    }
                    sim.advance(1);
                }
                sim.state_hash()
            })
            .collect::<Vec<u64>>()
    });
    assert_eq!(hashes[0], hashes[1]);
    assert_eq!(hashes[1], hashes[2]);

    on_sim_thread(move || {
        let mut sim = load(&b);
        let drained = sim.counters().balls_drained;
        for _ in 0..300 {
            sim.advance(1);
            assert_eq!(sim.balls_in_play(), 0);
            assert_eq!(sim.snapshot().ball_count, 1);
        }
        assert_eq!(
            sim.counters().balls_drained,
            drained,
            "a captive is no drain"
        );
    });
}

/// R4: 500 ticks of a Newton table with a strike allocate nothing in
/// `step_1ms`, with the captive ball published every tick.
#[test]
fn spec_kp101_publishing_captive_balls_does_not_allocate() {
    let b = bundle("kp101_alloc", &[NEWTON], QUIET);
    on_sim_thread(move || {
        let mut sim = load(&b);
        let mut out = FrameStateSnapshot::default();
        let events: Vec<InputEvent> = Vec::new();
        for k in 0..500u64 {
            if k == 30 {
                let _ = sim.spawn_ball("standard_steel", [0.257, 0.24, R], [0.0, 1.5, 0.0]);
            }
            let t = sim.tick() + 1;
            let ((), n, _exempt) = count_allocs_split(|| sim.step_1ms(t, &events, &mut out));
            assert_eq!(n, 0, "tick {t}: {n} allocation(s) in step_1ms");
            assert!(
                out.ball_count >= 1,
                "tick {t}: the captive ball is published"
            );
        }
        assert!(!sim.script_faulted(), "{:?}", sim.script_error());
    });
}

/// SPEC Subphase 2.2 (property): for random strike speeds and strike ticks
/// every published ball (free and captive) is finite and `ball_count` never
/// exceeds `MAX_BALLS`; the captive ball is always published.
#[test]
fn spec_kp101_prop_published_balls_finite() {
    let b = bundle("kp101_prop", &[NEWTON], QUIET);
    let path = b.path();
    let mut runner = TestRunner::new(Config {
        cases: 16,
        ..Config::default()
    });
    runner
        .run(
            &(0.1f32..4.0f32, 0u64..100, 0.0f32..360.0f32),
            |(speed, at, deg)| {
                let path = path.clone();
                on_sim_thread(move || {
                    let mut sim = Simulation::load(&path, SimConfig::default()).unwrap();
                    let a = deg.to_radians();
                    let v = [speed * libm::cosf(a), speed * libm::sinf(a), 0.0];
                    for k in 0..300u64 {
                        if k == at {
                            let _ = sim.spawn_ball("standard_steel", [0.257, 0.24, R], v);
                        }
                        sim.advance(1);
                        let snap = sim.snapshot();
                        assert!(snap.ball_count as usize <= MAX_BALLS);
                        assert!(snap.ball_count as usize > sim.balls_in_play());
                        for ball in snap.balls() {
                            assert!(ball_finite(ball), "tick {}: {ball:?}", snap.tick);
                        }
                    }
                });
                Ok(())
            },
        )
        .unwrap();
    drop(b);
}
