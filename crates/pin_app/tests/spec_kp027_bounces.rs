//! #108 KP-027 Independent Tester spec tests (GPU-free): the bot-game
//! acceptance metrics of "the app draws every part and moves the
//! mechanisms" (SPEC §7.4 REQ-VIS-001, REQ-VIS-002, REQ-VIS-007; SPEC
//! Appendix A.5 dynamic mesh slot convention), brief items 1, 2, 5 and 9.
//!
//! For each shipped table (grey box, Apex Circuit, Sky Deck, Feature Lab)
//! the harness (`spec_kp027_support::games`) plays seeded `Standard` bot
//! games tick by tick and reads every ball and the snapshot after every
//! tick:
//!
//! * **Item 1 (acceptance criterion 1, REQ-VIS-001).** Every bounce (an
//!   impulse `|Δv − g·dt| ≥ 0.1 m/s`) must be off a drawn part: a drawn
//!   triangle (non-collider `visual:*`, `mech:<id>.<part>` posed by its
//!   slot, imported `model:*` surfaces at their published pose, flipper
//!   bat nodes posed by the flipper state, the deck)
//!   touches the ball within 1 mm at the contact. 0 % undrawn bounces.
//!   Exclusions (not bounces): flipper contacts (item 2), magnets, bumper
//!   kicks at a distance (kick reach), VUK capture footprints, ball–ball
//!   contacts, nudges, teleports and layer changes, the glass, the backbox
//!   layer (docs/DECISIONS.md "#108 KP-027 (tester) — Bounce detector").
//! * **Item 2 (acceptance criterion 1, REQ-VIS-002).** Every flipper
//!   contact must lie within 1 mm of the drawn bat (the `flipper:<id>` bat
//!   nodes rotated about the pivot about `surface_normal` by the published
//!   `angle_rad` and moved by `zipper_offset_m` along the zipper axis).
//!   0 % over 1 mm. The rendered bat is checked in `spec_kp027_slots_gpu`.
//! * **Item 5 (acceptance criterion 2, REQ-VIS-007).** No tick between a
//!   capture (a ball at rest inside a VUK / scoop capture footprint) and
//!   its eject moves the ball farther than one tick of travel out of the
//!   footprint except to the declared exit and layer. The hidden
//!   ball pixels are checked in `spec_kp027_balls_gpu`.
//! * **Minimum counts:** at least [`MIN_BOUNCES_PER_GAME`] bounces and
//!   [`MIN_FLIPPER_CONTACTS_PER_GAME`] flipper contacts per game on every
//!   table (a harness that sees nothing is a failed harness).
//! * **Detector sensitivity:** the same harness with a deliberately wrong
//!   drawing (bats moved 2 mm; the wall visuals hidden) must
//!   report the error.
//! * **Item 9 (cost):** [`games::DEFAULT_GAMES`] games per table by
//!   default; `KP027_GAMES=<n>` selects another count (`KP027_GAMES=30` is
//!   the acceptance run). The four tables are four tests, so the test
//!   harness runs them in parallel.

mod spec_kp027_support;

use spec_kp027_support::games::{self, Metrics, Perturb};
use spec_kp027_support::scene::TableGeom;
use spec_kp027_support::{Shipped, on_big_stack};

/// Smallest bounce count per game (pilot: 235 to 345 per game over the
/// four tables; docs/DECISIONS.md "#108 KP-027 (tester) — Minimum counts").
const MIN_BOUNCES_PER_GAME: u64 = 100;
/// Smallest flipper-contact count per game (pilot: 34 to 135 per game).
const MIN_FLIPPER_CONTACTS_PER_GAME: u64 = 20;

fn play(t: Shipped, games: u32, perturb: Perturb) -> Metrics {
    on_big_stack(move || games::play_games(t, games, &perturb))
}

fn report(t: Shipped, m: &Metrics) {
    println!("{}", m.line(t));
    println!(
        "[kp027] {}: bounce touch gap p50 {:.3} p99 {:.3} mm; flipper gap p50 {:.3} p99 {:.3} mm; \
         undrawn by node {:?}",
        t.dir_name(),
        games::pct_mm(&m.bounce_d, 0.5),
        games::pct_mm(&m.bounce_d, 0.99),
        games::pct_mm(&m.flipper_d, 0.5),
        games::pct_mm(&m.flipper_d, 0.99),
        m.undrawn_by_node
    );
    for e in m
        .undrawn_examples
        .iter()
        .chain(&m.flipper_examples)
        .chain(&m.jump_examples)
    {
        println!("[kp027] {}:   {e}", t.dir_name());
    }
}

/// REQ-VIS-007: the grey-box scoop exits on the upper deck. The same
/// transition to an arbitrary point or the wrong layer must fail.
#[test]
fn req_vis_007_held_departure_controls() {
    use pin_core::snapshot::BallState;
    use pin_sim::{SimConfig, Simulation};
    on_big_stack(|| {
        let t = Shipped::Greybox;
        let g = TableGeom::of(t);
        let mut sim = Simulation::load(t.bundle(), SimConfig::default()).unwrap();
        let held = BallState {
            position_m: [0.110, 0.800, 0.0135],
            ..BallState::default()
        };
        let h = sim
            .spawn_ball("standard_steel", held.position_m, [0.0; 3])
            .unwrap();
        let exit = BallState {
            position_m: [0.377, 0.960, 0.065], // 2 mm lateral scatter
            velocity_m_s: [0.0, -0.1, 0.2],
            layer: 1,
            ..held
        };
        let teleport = BallState {
            position_m: [0.300, 0.250, 0.0135],
            ..exit
        };
        for (departure, expected) in [
            (exit, 0),
            (BallState { layer: 0, ..exit }, 1),
            (teleport, 1),
        ] {
            let mut m = Metrics::default();
            let mut captured = Vec::new();
            let mut snap = *sim.snapshot();
            for (a, b) in [
                (&held, &held),
                (&held, &departure),
                (
                    &departure,
                    &BallState {
                        position_m: [0.170, 0.340, 0.0135],
                        ..exit
                    },
                ),
            ] {
                snap.tick += 1;
                games::held_check(
                    g,
                    h,
                    a,
                    b,
                    &snap,
                    &Default::default(),
                    &mut captured,
                    &mut m,
                    &mut games::Keep::default(),
                );
            }
            assert_eq!(m.ejects, 1);
            assert_eq!(m.held_jumps, expected);
            assert_eq!(m.visible_jumps, 1);
            assert_eq!(m.captures, 1);
            assert!(captured.is_empty());
        }
    });
}

/// Items 1, 2 and 5 on one table.
fn bot_games(t: Shipped) {
    let n = games::games_from_env();
    let m = play(t, n, Perturb::default());
    report(t, &m);
    let g = TableGeom::of(t);
    let name = t.dir_name();
    assert_eq!(m.games, n, "{name}: games played");
    // Minimum counts (a harness that finds nothing fails).
    assert!(
        m.bounces >= MIN_BOUNCES_PER_GAME * u64::from(n),
        "{name}: only {} bounces in {n} games (harness minimum {} per game)",
        m.bounces,
        MIN_BOUNCES_PER_GAME
    );
    if !g.bats.is_empty() {
        assert!(
            m.flipper_contacts >= MIN_FLIPPER_CONTACTS_PER_GAME * u64::from(n),
            "{name}: only {} flipper contacts in {n} games (harness minimum {} per game)",
            m.flipper_contacts,
            MIN_FLIPPER_CONTACTS_PER_GAME
        );
    }
    // Item 1: 0 % of bounces off undrawn colliders.
    assert_eq!(
        m.undrawn,
        0,
        "{name}: {} of {} bounces ({:.2} %) are off no drawn part within 1 mm (REQ-VIS-001); \
         by nearest node {:?}; e.g. {:?}",
        m.undrawn,
        m.bounces,
        100.0 * m.undrawn as f64 / m.bounces.max(1) as f64,
        m.undrawn_by_node,
        m.undrawn_examples
    );
    // Item 2: 0 % of flipper contacts more than 1 mm from the drawn bat.
    assert_eq!(
        m.flipper_over,
        0,
        "{name}: {} of {} flipper contacts ({:.2} %) are more than 1 mm from the drawn bat \
         (REQ-VIS-002; max {:.3} mm); e.g. {:?}",
        m.flipper_over,
        m.flipper_contacts,
        100.0 * m.flipper_over as f64 / m.flipper_contacts.max(1) as f64,
        m.flipper_max_m * 1e3,
        m.flipper_examples
    );
    // Item 5: no held ball drawn jumping across the table.
    assert_eq!(
        m.held_jumps, 0,
        "{name}: {} jumps of a held ball between its capture and its eject (REQ-VIS-007); \
         e.g. {:?}",
        m.held_jumps, m.jump_examples
    );
    assert!(
        m.ejects <= m.captures && m.captures - m.ejects <= u64::from(n),
        "{name}: {} captures but {} ejects",
        m.captures,
        m.ejects
    );
}

/// REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007 on the grey box.
#[test]
fn req_vis_001_002_007_greybox_bot_games() {
    bot_games(Shipped::Greybox);
}

/// REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007 on Apex Circuit.
#[test]
fn req_vis_001_002_007_apex_circuit_bot_games() {
    bot_games(Shipped::Apex);
}

/// REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007 on Sky Deck.
#[test]
fn req_vis_001_002_007_sky_deck_bot_games() {
    bot_games(Shipped::SkyDeck);
}

/// REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007 on Feature Lab.
#[test]
fn req_vis_001_002_007_feature_lab_bot_games() {
    bot_games(Shipped::FeatureLab);
}

/// The detectors see a wrong drawing (so a 0 above is evidence): with
/// every drawn bat moved 2 mm up the table, most flipper contacts are more
/// than 1 mm off; with the wall visuals hidden, many bounces are undrawn.
/// One game of Apex Circuit and of Sky Deck.
#[test]
fn req_vis_001_002_detectors_see_a_wrong_drawing() {
    for t in [Shipped::Apex, Shipped::SkyDeck] {
        let base = play(t, 1, Perturb::default());
        println!("[kp027] {} base: {}", t.dir_name(), base.line(t));
        if t == Shipped::SkyDeck {
            let hidden = play(
                t,
                1,
                Perturb {
                    hide_prefix: Some("model:falcon#"),
                    ..Perturb::default()
                },
            );
            assert_eq!(hidden.bounces, base.bounces);
            assert!(
                hidden.undrawn > base.undrawn,
                "hiding the Falcon must leave its bounces undrawn"
            );
        }
        let bats = play(
            t,
            1,
            Perturb {
                bat_shift_m: [0.0, 0.002, 0.0],
                hide_prefix: None,
            },
        );
        assert!(
            bats.flipper_contacts >= MIN_FLIPPER_CONTACTS_PER_GAME,
            "{}: {} flipper contacts",
            t.dir_name(),
            bats.flipper_contacts
        );
        assert!(
            bats.flipper_over * 2 >= bats.flipper_contacts,
            "{}: a bat drawn 2 mm off gave only {} of {} contacts over 1 mm",
            t.dir_name(),
            bats.flipper_over,
            bats.flipper_contacts
        );
        let walls = play(
            t,
            1,
            Perturb {
                bat_shift_m: [0.0; 3],
                hide_prefix: Some("visual:walls["),
            },
        );
        assert!(
            walls.undrawn * 10 >= walls.bounces,
            "{}: hiding the wall visuals left only {} of {} bounces undrawn",
            t.dir_name(),
            walls.undrawn,
            walls.bounces
        );
        println!(
            "[kp027] {} sensitivity: bats +2 mm -> {}/{} contacts over 1 mm; walls hidden \
             -> {}/{} bounces undrawn",
            t.dir_name(),
            bats.flipper_over,
            bats.flipper_contacts,
            walls.undrawn,
            walls.bounces
        );
    }
}

/// R3: the harness is deterministic (fixed seeds): one grey-box game played
/// twice gives the same numbers.
#[test]
fn bot_games_are_deterministic() {
    let a = play(Shipped::Greybox, 1, Perturb::default());
    let b = play(Shipped::Greybox, 1, Perturb::default());
    assert_eq!(a.line(Shipped::Greybox), b.line(Shipped::Greybox));
    assert_eq!(a.bounce_d, b.bounce_d);
    assert_eq!(a.flipper_d, b.flipper_d);
}

/// A kick at the tick boundary accelerates the bat before the collision.
/// Check the contact pose using known travel on each side of the impact,
/// in both directions and for a tick ending against a stop.
#[test]
fn contact_pose_respects_drive_impulse_recoil_and_end_stop() {
    use pin_core::snapshot::FlipperState;
    let g = TableGeom::of(Shipped::Greybox);
    for bat in &g.bats {
        let sweep = bat.cfg.sweep_angle_deg.to_radians();
        let side = sweep.signum();
        let start = FlipperState {
            angle_rad: side * 0.5,
            angular_velocity_rad_s: side * 80.0,
            ..FlipperState::default()
        };
        // Drive changes 80 to 100 rad/s. After 0.75 ms the bat hits
        // a ball and recoils at 10 rad/s for the remaining 0.25 ms.
        let contact = start.angle_rad + side * 100.0 * 0.00075;
        let end = FlipperState {
            angle_rad: contact - side * 10.0 * 0.00025,
            angular_velocity_rad_s: -side * 10.0,
            ..start
        };
        let st = games::bat_at(bat, &start, &end, 0.75);
        assert!((st.angle_rad - contact).abs() < 1e-6);

        let arriving = FlipperState {
            angle_rad: sweep - side * 0.08,
            ..start
        };
        let stop = FlipperState {
            angle_rad: sweep,
            ..end
        };
        let st = games::bat_at(bat, &arriving, &stop, 0.75);
        assert!((st.angle_rad - (sweep - side * 0.02)).abs() < 1e-6);
    }
}

/// A probe tangent to the Falcon's tail at rest must cease to touch
/// after an off-centre hit. Its old face must not remain in the static grid.
#[test]
fn mounted_bounce_detector_follows_the_published_falcon() {
    on_big_stack(|| {
        use pin_sim::{SimConfig, Simulation};
        let t = Shipped::SkyDeck;
        let g = TableGeom::of(t);
        let mut sim = Simulation::load(t.bundle(), SimConfig::default()).unwrap();
        // Probe the tail 10 mm to the right of the shot to avoid the trim.
        let c = [0.360, 0.6465, 0.016];
        let n = [0., -1., 0.];
        let r = 0.0135;
        let rest = *sim.snapshot();
        let (gap, node) = g.mounted_touch(c, r, n, &rest, None);
        assert!(g.node_name(node).starts_with("model:falcon#"));
        assert!(gap < 1e-6);
        assert!(g.static_touch(c, r, n, None).0 > games::TOL_M);

        sim.spawn_ball("standard_steel", [0.350, 0.6455, 0.016], [0., 2., 0.])
            .unwrap();
        sim.advance(12);
        let moved = sim.snapshot();
        assert!(g.mounted_touch(c, r, n, moved, None).0 > games::TOL_M);
        // Sky Deck has one suspension, after all other slots.
        let pose = moved.dynamic_meshes().last().unwrap();
        assert!(pose.orientation[2].abs() > 0.01);
        use spec_kp027_support::geom::{add, quat_rotate, v};
        let p = add(quat_rotate(pose.orientation, c), v(pose.position_m));
        let normal = quat_rotate(pose.orientation, n);
        let (moved_gap, moved_node) = g.mounted_touch(p, r, normal, moved, None);
        assert_eq!(node, moved_node);
        assert!(moved_gap < 1e-6);
        assert!(g.mounted_touch(p, r, normal, &rest, None).0 > games::TOL_M);
    });
}
