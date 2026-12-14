//! KP-131 (issue #282), Independent Tester: property tests and bounded random
//! bytes for stand-up targets.
//!
//! * REQ-VIS-001 / REQ-VIS-006: for random angle, size and position the
//!   generated face bounds equal the collider box (0.1 mm) and every vertex
//!   is within 0.5 mm of the box or flush.
//! * REQ-VIS-006: a random ball state stepped with `MechSet` and a floor
//!   never ends a tick with its centre closer than radius - 0.1 mm to the
//!   box (nothing passes through) and the switch is closed on every tick
//!   whose gap after the step is at most 0.1 mm.
//! * R11: random and mutated bytes into `TableManifest::from_toml_str` never
//!   panic.
//!
//! Every property runs 64 cases with a fixed seed (R3).

#[path = "spec_kp131_common.rs"]
mod common;

use common::*;
use glam::{Quat, Vec3};
use pin_core::PhysicsDefaults;
use pin_core::ids::SwitchId;
use pin_core::profiles::{BUILTIN_PROFILE_NAMES, builtin_profiles};
use pin_core::schema::TableManifest;
use pin_core::schema::table::MechDef;
use pin_core::{BallProfile, ProfileId};
use pin_physics::ball::{Ball, BallEvents, BallSolver, BallSolverConfig, Geometry};
use pin_physics::mech::{MechSet, MechSpec};
use pin_physics::world::{StaticShape, StaticWorldBuilder, layers};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

const RADIUS_M: f32 = 0.0135;

fn runner() -> TestRunner {
    TestRunner::new_with_rng(
        Config {
            cases: 64,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[131u8; 32]),
    )
}

fn def_of(
    pos: (f32, f32),
    angle: f32,
    len: f32,
    height: f32,
    thick: f32,
    switch: Option<&str>,
) -> MechDef {
    let mut d = standup("prop_st", switch, [pos.0, pos.1, 0.0]);
    d.angle_deg = Some(angle);
    d.length = Some(len);
    d.height = Some(height);
    d.thickness = Some(thick);
    d
}

// ------------------------------------------------------------------ generator

/// REQ-VIS-001, REQ-VIS-006: for random angle in [-720, 720], sizes in
/// [1, 60] mm and positions in the playfield, the face bounds equal the
/// collider box within 0.1 mm and every vertex of the mech is inside the box
/// expanded by 0.5 mm or flush.
#[test]
fn req_vis_001_property_face_bounds_and_vertices() {
    let strat = (
        60.0f32..450.0,
        220.0f32..560.0,
        -720.0f32..720.0,
        1.0f32..60.0,
        1.0f32..60.0,
        1.0f32..60.0,
    );
    runner()
        .run(&strat, |(x, y, a, l, h, t)| {
            let d = def_of((x, y), a, l, h, t, Some("sw_prop"));
            let g = gen_ok(&layout(), &table_with(vec![d.clone()]));
            let (_b, _t, scene) = bundle_of(&g, "prop_gen");
            let bx = BoxMm::of(&d);
            let face = node_vertices(&scene, &face_name(&d.id));
            prop_assert!(!face.is_empty(), "no face node");
            let e = bx.face_error(&face);
            prop_assert!(e <= FOOT_MM, "face error {e} mm for {d:?}");
            for m in mech_meshes(&scene, &d.id) {
                for p in world_mm(m) {
                    prop_assert!(
                        bx.near_or_flush(p, TOL_MM),
                        "node {} vertex {p:?} is {} mm from the box ({d:?})",
                        m.name,
                        bx.distance(p)
                    );
                }
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
}

// ------------------------------------------------------------------ physics

fn profiles() -> Vec<BallProfile> {
    builtin_profiles().collect()
}

fn steel_id() -> ProfileId {
    ProfileId(
        BUILTIN_PROFILE_NAMES
            .iter()
            .position(|n| *n == "standard_steel")
            .unwrap() as u16,
    )
}

/// REQ-VIS-006: a ball fired at a random box from a random place never ends a
/// tick with its centre nearer than radius - 0.1 mm to the box, and the
/// switch is closed after every tick with a gap of at most 0.1 mm.
#[test]
fn req_vis_006_property_no_pass_through_and_switch_closes_on_contact() {
    let strat = (
        60.0f32..450.0,   // x mm
        220.0f32..560.0,  // y mm
        -720.0f32..720.0, // angle
        1.0f32..60.0,     // length
        1.0f32..60.0,     // height
        1.0f32..60.0,     // thickness
        0.0f32..360.0,    // bearing of the start from the box
        0.03f32..0.09,    // start distance, m
        -25.0f32..25.0,   // aim jitter, degrees
        0.2f32..6.0,      // speed
    );
    runner()
        .run(&strat, |(x, y, a, l, h, t, bearing, dist, jit, speed)| {
            let d = def_of((x, y), a, l, h, t, Some("sw"));
            let bx = BoxMm::of(&d);
            let defaults = PhysicsDefaults::builtin();
            let spec = MechSpec::from_def(&d, None, Some(SwitchId(1)));
            let mut mechs = MechSet::new(&[spec], &defaults).expect("valid stand-up");

            let mut wb = StaticWorldBuilder::new();
            wb.add_collider(
                StaticShape::Cuboid {
                    center: Vec3::new(0.0, 0.0, -0.05),
                    half_extents: Vec3::new(2.0, 2.0, 0.05),
                    rotation: Quat::IDENTITY,
                },
                layers::ALL,
                true,
            );
            let world = wb.build();
            let mut cfg = BallSolverConfig::from_defaults(&defaults);
            cfg.gravity = Vec3::new(0.0, 0.0, -9.81);
            let mut solver = BallSolver::new(cfg, &profiles());

            // Start place: polar around the box centre, outside the box.
            let b = bearing.to_radians();
            let centre = [bx.pos[0], bx.pos[1]];
            let start_mm = [
                centre[0] + f64::from(dist) * 1000.0 * f64::from(libm::cosf(b)),
                centre[1] + f64::from(dist) * 1000.0 * f64::from(libm::sinf(b)),
                f64::from(RADIUS_M) * 1000.0,
            ];
            prop_assume!(bx.distance(start_mm) >= f64::from(RADIUS_M) * 1000.0 + 2.0);
            // Velocity towards the box centre, jittered.
            let to = [centre[0] - start_mm[0], centre[1] - start_mm[1]];
            let ang = libm::atan2(to[1], to[0]) + f64::from(jit).to_radians();
            let mut ball = Ball::new(
                steel_id(),
                Vec3::new(
                    (start_mm[0] * 0.001) as f32,
                    (start_mm[1] * 0.001) as f32,
                    RADIUS_M + 1.0e-4,
                ),
            );
            ball.velocity = Vec3::new(
                speed * libm::cos(ang) as f32,
                speed * libm::sin(ang) as f32,
                0.0,
            );
            let h0 = solver.add_ball(ball).expect("slot");

            let mut events = BallEvents::new();
            let mut ever_closed = false;
            for tick in 0..400 {
                events.clear();
                let geo = Geometry::new(&world);
                mechs.step(&mut solver, &geo, None, 0.001, &mut events);
                let bl = *solver.ball(h0).expect("ball");
                prop_assert!(bl.position.is_finite(), "tick {tick}: non-finite ball");
                let p = [
                    f64::from(bl.position.x) * 1000.0,
                    f64::from(bl.position.y) * 1000.0,
                    f64::from(bl.position.z) * 1000.0,
                ];
                let dist_mm = bx.distance(p);
                let r_mm = f64::from(RADIUS_M) * 1000.0;
                prop_assert!(
                    dist_mm >= r_mm - 0.1,
                    "tick {tick}: ball centre {dist_mm} mm from the box (radius {r_mm}); {d:?} speed {speed}"
                );
                let closed = mechs.mech_switch_closed(0);
                if dist_mm - r_mm <= 0.1 {
                    prop_assert!(
                        closed,
                        "tick {tick}: gap {} mm <= 0.1 but the switch is open; {d:?}",
                        dist_mm - r_mm
                    );
                }
                ever_closed |= closed;
            }
            // A ball aimed at the box centre from at most 9 cm at >= 0.2 m/s
            // and jittered less than 25 degrees is not asserted to hit (the
            // jitter and a thin box can miss); only that when the closest
            // approach was within contact range the switch closed, which the
            // per-tick check above already enforces.
            let _ = ever_closed;
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
}

// ------------------------------------------------------------------ R11

/// A fixed-seed PCG-style generator of the test (no external state).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let x = self.0;
        (x ^ (x >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd) ^ (x >> 29)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// REQ-VIS-001, R11: 200 random byte strings (up to 2 KiB) and 50 mutated
/// copies of a valid stand-up table never panic `TableManifest::from_toml_str`.
#[test]
fn req_vis_001_random_and_mutated_bytes_never_panic() {
    let mut rng = Lcg(0x004b_5031_3331);
    for _ in 0..200 {
        let n = rng.below(2049);
        let bytes: Vec<u8> = (0..n).map(|_| (rng.next() >> 24) as u8).collect();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let _ = TableManifest::from_toml_str(&text);
    }
    // Structured noise: TOML-looking fragments around a stand-up entry.
    let valid = table_text();
    assert!(
        TableManifest::from_toml_str(&valid).is_ok(),
        "fixture parses"
    );
    let vb = valid.as_bytes();
    let frag: [&[u8]; 8] = [
        b"[[mechs]]\nkind = \"standup_target\"\n",
        b"length = nan\n",
        b"thickness = -1e39\n",
        b"angle_deg = 1e400\n",
        b"position = [1, 2]\n",
        b"kind = \"standup_target\" kind = 1\n",
        b"\xff\xfe",
        b"\"\"\"",
    ];
    for i in 0..50 {
        let mut b = vb.to_vec();
        for _ in 0..(1 + rng.below(8)) {
            let at = rng.below(b.len());
            match rng.below(4) {
                0 => b[at] = (rng.next() >> 16) as u8,
                1 => {
                    b.remove(at);
                }
                2 => {
                    let f = frag[rng.below(frag.len())];
                    for (k, c) in f.iter().enumerate() {
                        b.insert(at + k, *c);
                    }
                }
                _ => {
                    let end = (at + rng.below(64)).min(b.len());
                    let chunk = b[at..end].to_vec();
                    let to = rng.below(b.len());
                    for (k, c) in chunk.iter().enumerate() {
                        b.insert(to + k, *c);
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&b).into_owned();
        let _ = TableManifest::from_toml_str(&text);
        let _ = i;
    }
}
