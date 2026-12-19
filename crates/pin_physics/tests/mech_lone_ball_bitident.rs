//! A lone steel ball that touches none of the third-batch mechanisms (the
//! passive one-way gate) follows exactly the path it followed before them,
//! bit for bit. The ball rolls up a pitched table, strikes a pop bumper,
//! rolls past a stand-up target and a sling and back down, for 4 s.
//!
//! The digests were recorded by running this file against the tree before
//! the gate existed (`fid/phys` at 7022f7aa, x86_64 Windows; the scene is
//! built with `libm` only, so the digest is the same on every target).
//! Run with `PRINT_LONE_BALL_HASHES=1` to print the digests instead of
//! checking them.

#[path = "mech_util.rs"]
mod util;

use pin_core::ids::{CoilId, SwitchId};
use pin_core::schema::table::MechKind;
use pin_physics::ball::BallSolver;
use pin_physics::mech::MechSpec;
use util::*;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(h: &mut u64, word: u32) {
    *h = (*h ^ u64::from(word)).wrapping_mul(FNV_PRIME);
}

fn hash_balls(h: &mut u64, s: &BallSolver) {
    for (handle, b) in s.balls() {
        mix(h, u32::from(handle.0));
        for x in b
            .position
            .to_array()
            .into_iter()
            .chain(b.velocity.to_array())
            .chain(b.angular_velocity.to_array())
            .chain(b.orientation.to_array())
        {
            mix(h, x.to_bits());
        }
    }
}

/// The mechs the ball meets (and a spinner it never reaches).
fn base_specs() -> Vec<MechSpec> {
    let mut sling = MechSpec::new(MechKind::Sling, v(0.09, -0.10, 0.0))
        .with_coil(CoilId(2))
        .with_switch(SwitchId(11));
    sling.params.angle_deg = Some(160.0);
    let mut standup =
        MechSpec::new(MechKind::StandupTarget, v(-0.07, 0.16, 0.0)).with_switch(SwitchId(12));
    standup.params.angle_deg = Some(300.0);
    let spinner = MechSpec::new(MechKind::Spinner, v(-0.30, 0.30, 0.0)).with_switch(SwitchId(13));
    vec![
        MechSpec::new(MechKind::Bumper, v(0.02, 0.12, 0.0))
            .with_coil(CoilId(1))
            .with_switch(SwitchId(10)),
        sling,
        standup,
        spinner,
    ]
}

/// Runs the scene with `specs` and returns the ball's digest after 4 s and
/// the number of ticks the bumper ring switch was closed.
fn run(specs: &[MechSpec]) -> (u64, u32) {
    let mut t = Table::new(specs, world(&[]), 6.5);
    let a = 1.1f32;
    t.ball(-0.02, -0.25, v(0.12 * libm::cosf(a), 1.35, 0.0));
    let mut h = FNV_OFFSET;
    let mut ring = 0;
    for _ in 0..4000 {
        t.tick();
        if t.closed(10) {
            ring += 1;
        }
        hash_balls(&mut h, &t.solver);
    }
    (h, ring)
}

/// The digest of the scene without the new mechanisms, recorded before them.
const BASE_DIGEST: u64 = 0x03a9_08c0_eaab_085b;

#[test]
fn lone_steel_ball_path_is_bit_identical() {
    let (digest, ring) = run(&base_specs());
    if std::env::var_os("PRINT_LONE_BALL_HASHES").is_some() {
        println!("BASE_DIGEST = {digest:#018x} (bumper ring closed {ring} ticks)");
        return;
    }
    assert!(ring > 0, "the ball must strike the bumper");
    assert_eq!(
        digest, BASE_DIGEST,
        "lone steel ball path changed: {digest:#018x}"
    );
}

/// A passive gate on the table that the ball never reaches changes
/// nothing either (it is the last body of the set, at rest).
#[test]
fn a_gate_the_ball_never_touches_leaves_its_path_bit_identical() {
    let mut specs = base_specs();
    let mut gate = MechSpec::new(MechKind::Gate, v(0.30, -0.35, 0.0)).with_switch(SwitchId(14));
    gate.params.radius = Some(30.0);
    specs.push(gate);
    let (digest, _) = run(&specs);
    assert_eq!(
        digest, BASE_DIGEST,
        "a gate the ball never touches changed its path: {digest:#018x}"
    );
}

#[test]
fn lone_steel_ball_path_is_deterministic_run_to_run() {
    assert_eq!(run(&base_specs()), run(&base_specs()));
}
