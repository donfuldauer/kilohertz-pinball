//! Black-box spec tests of issue #649 (KP-269), requirement 2: a ball at the
//! recorded Sky Deck ramp-landing state no longer escapes through the gap
//! beside the landing.
//!
//! Only the public `pin_sim` API is used.

mod sky_deck_support;

use pin_sim::load::BundleSnapshot;
use pin_sim::{SimConfig, Simulation};
use std::sync::OnceLock;

const STEEL: &str = "standard_steel";
const GLOW: &str = "uv_globall";

/// The Sky Deck bundle, captured once; every trial loads from this copy.
fn snapshot() -> &'static BundleSnapshot {
    static SNAP: OnceLock<BundleSnapshot> = OnceLock::new();
    SNAP.get_or_init(|| {
        sky_deck_support::on_big_stack(|| {
            BundleSnapshot::capture(sky_deck_support::sky_deck_bundle()).expect("capture bundle")
        })
    })
}

fn load(seed: u64) -> Simulation {
    let cfg = SimConfig {
        seed,
        ..SimConfig::default()
    };
    Simulation::load_snapshot(snapshot(), cfg).expect("load bundle")
}

const LANDING_TICKS: u64 = 3000;

/// Runs a lone ball from the recorded landing state. Returns the escape
/// count and the first tick (with centre z in m) the ball was below the deck.
fn landing_run(profile: &'static str) -> (u32, Option<(u64, f32)>) {
    sky_deck_support::on_big_stack(move || {
        snapshot();
        let mut sim = load(1);
        let h = sim
            .spawn_ball_on_layer(profile, 1, [0.1381, 0.9604, 0.0751], [-0.03, -0.34, -0.55])
            .expect("spawn");
        let mut below = None;
        for t in 1..=LANDING_TICKS {
            sim.advance(1);
            if let Some(b) = sim.ball(h)
                && b.position_m[2] < 0.0
                && below.is_none()
            {
                below = Some((t, b.position_m[2]));
            }
        }
        (sim.counters().balls_escaped, below)
    })
}

fn check_landing(profile: &'static str) {
    let (escaped, below) = landing_run(profile);
    eprintln!("B {profile}: escaped {escaped}, first below deck {below:?}");
    assert!(
        escaped == 0 && below.is_none(),
        "{profile} from the recorded ramp landing state: balls_escaped {escaped}, \
         first below the main deck (tick, z m) {below:?}"
    );
}

/// Requirement 2: the recorded ramp-landing state no longer escapes (glo
/// ball); it never goes below the main deck.
#[test]
fn glo_ball_from_the_recorded_landing_state_stays_on_the_table() {
    check_landing(GLOW);
}

/// Requirement 2: the same recorded state with a steel ball.
#[test]
fn steel_ball_from_the_recorded_landing_state_stays_on_the_table() {
    check_landing(STEEL);
}
