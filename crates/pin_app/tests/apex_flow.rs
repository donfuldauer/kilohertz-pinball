//! #118 KP-037: SPEC Appendix F.1 on the Apex Circuit v2, judged by the
//! expert autoplay bot over a 100-game soak (seed 1).
//!
//! * `expert_soak_is_clean_and_makes_every_shot` (REQ-TBL-001, F.1 items
//!   2 and 6): `pin_sim::autoplay::run_soak`, 100 Expert games: no stuck,
//!   endless, escaped or non-finite ball, no script error or queue
//!   overflow, every switch hit, every shot made and both modes started.
//! * `expert_games_observed` replays the same 100 games tick by tick
//!   (`apex_support::play_observed`, checked against the soak's final state
//!   hashes) and checks what the soak report cannot see:
//!   - F.1 item 2: every declared shot is made from a flipper at least once
//!     (a flipper touched the ball within `FROM_FLIPPER_MS` before the
//!     shot's first switch closed);
//!   - F.1 item 2: of the ramp, orbit and right-orbit exits (`orbit_top`,
//!     `magnet_opto` after `right_orbit_entry`, `ramp_made`, the deck's
//!     `deck_exit`) none goes down the centre, and every one (100 %, an
//!     equality, REQ-TBL-001 / F.1 item 2: "every ramp and orbit returns the
//!     ball to an inlane or a flipper") is followed by a flipper touch or an
//!     inlane rollover before the ball drains: none reaches an outlane, the
//!     drain or "other" (the counts per outcome are printed; a failure lists
//!     each offending exit with its game, tick and outcome);
//!   - REQ-TBL-002: the magnet is energised only while its insert
//!     (`magnet_lamp`) is lit, and never while a ball is on the plunge path
//!     (the shooter lane);
//!   - REQ-VIS-006: no playfield (layer-0) ball is ever under the wire ramp
//!     or the upper deck with its top above them (never drawn through them).

mod apex_support;

use apex_support::{apex_bundle, on_big_stack, play_observed};
use pin_core::ids::FlipperId;
use pin_sim::Simulation;
use pin_sim::autoplay::{FindingKind, SkillLevel, SoakConfig, SoakReport, run_soak};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const GAMES: u32 = 100;
/// A shot counts as made from a flipper when a flipper touched the ball at
/// most this long before the shot's first switch closed.
const FROM_FLIPPER_MS: u64 = 3000;
/// An exit not resolved (flipper, inlane or drain) within this time is
/// reported as "other" (the ball is still being kept up elsewhere).
const EXIT_TIMEOUT_MS: u64 = 20_000;
/// Ball radius, m.
const R: f32 = 0.0135;

fn cfg() -> SoakConfig {
    SoakConfig {
        games: GAMES,
        seed: 1,
        skill: SkillLevel::Expert,
        threads: 2,
        max_game_ticks: 600_000,
        measure_timing: false,
        check_tick_budget: false,
        ..SoakConfig::default()
    }
}

/// The soak, run once per test binary.
fn soak() -> &'static SoakReport {
    static R: OnceLock<SoakReport> = OnceLock::new();
    R.get_or_init(|| {
        let dir = apex_bundle().to_path_buf();
        on_big_stack(move || run_soak(&dir, &cfg()).expect("soak runs"))
    })
}

/// REQ-TBL-001, SPEC Appendix F.1 items 2 and 6 (Gate A2 stuck-ball check):
/// the 100-game Expert soak has no finding of any kind and covers every
/// switch, shot and mode.
#[test]
fn expert_soak_is_clean_and_makes_every_shot() {
    let r = soak();
    for f in &r.findings {
        eprintln!("finding: {:?} {} {}", f.kind, f.subject, f.detail);
    }
    let count = |k: FindingKind| r.findings.iter().filter(|f| f.kind == k).count();
    for k in [
        FindingKind::StuckBall,
        FindingKind::EndlessBall,
        FindingKind::EscapedBall,
        FindingKind::NonFinite,
        FindingKind::ScriptError,
        FindingKind::QueueOverflow,
        FindingKind::UnreachableSwitch,
        FindingKind::ShotCoverage,
        FindingKind::ModeCoverage,
    ] {
        assert_eq!(count(k), 0, "{k:?}");
    }
    assert!(r.findings.is_empty());
    assert_eq!(r.game_list.len(), GAMES as usize);
    for s in &r.switches {
        assert!(s.hits > 0, "switch {} never hit", s.name);
    }
    let shots: Vec<&str> = r.shots.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        shots,
        [
            "left_orbit",
            "right_orbit",
            "cross_ramp",
            "drop_bank",
            "lock_scoop"
        ]
    );
    for s in &r.shots {
        eprintln!("shot {}: {}", s.name, s.count);
        assert!(s.count > 0, "shot {} never made", s.name);
    }
    for m in &r.modes {
        assert!(m.starts > 0, "mode {} never started", m.name);
    }
    assert_eq!(r.counters.balls_escaped, 0);
    eprintln!(
        "ball time median {} ms, p90 {} ms",
        r.ball_time_ms.median, r.ball_time_ms.p90
    );
}

/// The declared shots, `table.toml` `[[shots]]`.
const SHOTS: [(&str, &[&str], u64); 5] = [
    ("left_orbit", &["left_spinner", "orbit_top"], 3000),
    ("right_orbit", &["right_orbit_entry", "magnet_opto"], 2000),
    ("cross_ramp", &["ramp_entry", "ramp_made"], 3000),
    ("drop_bank", &["drop_1_sw", "drop_2_sw", "drop_3_sw"], 60000),
    ("lock_scoop", &["lock_lane", "lock_scoop_sw"], 1500),
];

/// Flipper name and capsule (length, base radius, tip radius), mm.
const FLIPPERS: [(&str, f32, f32, f32); 3] = [
    ("left_flipper", 76.0, 11.0, 6.5),
    ("right_flipper", 76.0, 11.0, 6.5),
    ("left_upper", 55.0, 9.0, 5.5),
];

/// The ramp wire's rail heights (`ramp_wire` points: y, z in mm).
const WIRE: [(f32, f32); 8] = [
    (595.0, -6.0),
    (650.0, 0.0),
    (705.0, 5.0),
    (760.0, 12.0),
    (815.0, 21.0),
    (850.0, 27.5),
    (880.0, 31.5),
    (905.0, 31.8),
];

/// Rail height (mm) at `y` (mm), linear between the wire's points.
fn rail_z(y: f32) -> f32 {
    for w in WIRE.windows(2) {
        let ((y0, z0), (y1, z1)) = (w[0], w[1]);
        if y >= y0 && y <= y1 {
            return z0 + (z1 - z0) * (y - y0) / (y1 - y0);
        }
    }
    WIRE[WIRE.len() - 1].1
}

/// Lowest drawn surface (mm) of the ramp or the upper deck above plan point
/// `(x, y)` mm, if any: the wire's tubes (1.5 mm radius) and side guides
/// (their foot 6 mm below the rails) over x 425..465, y 595..905, and the
/// upper deck (z 30) over x 430..460, y 860..940.
fn ramp_underside(x: f32, y: f32) -> Option<f32> {
    let mut low: Option<f32> = None;
    if (425.0..=465.0).contains(&x) && (595.0..=905.0).contains(&y) {
        low = Some(rail_z(y) - 6.0);
    }
    if (430.0..=460.0).contains(&x) && (860.0..=940.0).contains(&y) {
        low = Some(low.map_or(30.0, |l| l.min(30.0)));
    }
    low
}

/// Whether any ball touches flipper `f` (plan distance from its centre to
/// the bat's capsule axis within the bat's radius there plus the ball's
/// radius plus 1.5 mm).
fn touches_flipper(s: &Simulation, f: (&str, f32, f32, f32), p: [f32; 3]) -> bool {
    let id: FlipperId = s.ids().flipper(f.0).unwrap();
    let fs = s.flipper_set();
    let (Some(pivot), Some(dir)) = (fs.pivot_m(id), fs.bat_direction(id)) else {
        return false;
    };
    let len = f.1 * 1.0e-3;
    let (dx, dy) = (p[0] - pivot.x, p[1] - pivot.y);
    let t = ((dx * dir.x + dy * dir.y) / len).clamp(0.0, 1.0);
    let (cx, cy) = (pivot.x + dir.x * len * t, pivot.y + dir.y * len * t);
    let d = ((p[0] - cx).powi(2) + (p[1] - cy).powi(2)).sqrt();
    let radius = (f.2 + (f.3 - f.2) * t) * 1.0e-3;
    d <= radius + R + 1.5e-3
}

/// What happened after one exit event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Flipper,
    UpperFlipper,
    Inlane,
    DrainCentre,
    DrainOutlane,
    Other,
}

#[derive(Default)]
struct Stats {
    made: BTreeMap<&'static str, u32>,
    from_flipper: BTreeMap<&'static str, u32>,
    exits: BTreeMap<(&'static str, Outcome), u32>,
    /// Exits that did not reach a flipper or an inlane: (kind, game, exit
    /// tick, outcome tick, outcome).
    bad_exits: Vec<(&'static str, u32, u64, u64, Outcome)>,
    magnet_energised: u32,
    magnet_unlit: u32,
    magnet_on_plunge_path: u32,
    under_ramp_ticks: u32,
    hashes: Vec<u64>,
}

/// One game, observed tick by tick.
fn observe_game(game: u32, st: &mut Stats) {
    let dir = apex_bundle();
    let mut last_hits: BTreeMap<&str, u32> = BTreeMap::new();
    let mut last_flipper_tick: Option<u64> = None;
    // Shot progress: (next index, start tick, from a flipper).
    let mut progress: Vec<(usize, u64, bool)> = vec![(0, 0, false); SHOTS.len()];
    let mut ro_entry_tick: Option<u64> = None;
    let mut open_exits: Vec<(&'static str, u64)> = Vec::new();
    let mut last_layer1 = false;
    let mut last_drained = 0u32;
    let mut last_xy = [0.0f32; 2];
    let mut ids: Option<(u16, u16)> = None;
    let hash = play_observed(dir, &cfg(), game, |s| {
        let (mag, lamp) = *ids.get_or_insert_with(|| {
            (
                s.ids()
                    .get(pin_assets::IdKind::Magnet, "apex_magnet")
                    .unwrap(),
                s.ids()
                    .get(pin_assets::IdKind::Lamp, "magnet_lamp")
                    .unwrap(),
            )
        });
        let now = s.tick();
        let balls: Vec<[f32; 3]> = s
            .ball_handles()
            .iter()
            .filter_map(|h| s.ball(*h))
            .filter(|b| b.layer == 0)
            .map(|b| b.position_m)
            .collect();
        // Flipper touches.
        let mut lower = false;
        let mut upper = false;
        for p in &balls {
            for f in FLIPPERS {
                if touches_flipper(s, f, *p) {
                    if f.0 == "left_upper" {
                        upper = true;
                    } else {
                        lower = true;
                    }
                }
            }
        }
        if lower || upper {
            last_flipper_tick = Some(now);
        }
        // Switch rises this tick.
        let mut rose = |name: &'static str| {
            let h = s.switch_hits(name).unwrap();
            let r = h > *last_hits.get(name).unwrap_or(&0);
            last_hits.insert(name, h);
            r
        };
        let names = [
            "left_spinner",
            "orbit_top",
            "right_orbit_entry",
            "magnet_opto",
            "ramp_entry",
            "ramp_made",
            "drop_1_sw",
            "drop_2_sw",
            "drop_3_sw",
            "lock_lane",
            "lock_scoop_sw",
            "left_inlane",
            "right_inlane",
        ];
        let rises: Vec<&str> = names.iter().copied().filter(|n| rose(n)).collect();
        for (i, (shot, seq, window)) in SHOTS.iter().enumerate() {
            for r in &rises {
                let p = &mut progress[i];
                if *r == seq[0] {
                    let from = last_flipper_tick.is_some_and(|t| now - t <= FROM_FLIPPER_MS);
                    *p = (1, now, from);
                } else if p.0 > 0 && p.0 < seq.len() && *r == seq[p.0] {
                    if now - p.1 <= *window {
                        p.0 += 1;
                    } else {
                        *p = (0, 0, false);
                    }
                }
                if p.0 == seq.len() {
                    *st.made.entry(shot).or_default() += 1;
                    if p.2 {
                        *st.from_flipper.entry(shot).or_default() += 1;
                    }
                    *p = (0, 0, false);
                }
            }
        }
        // Exit events.
        for r in &rises {
            match *r {
                "orbit_top" => open_exits.push(("left_orbit", now)),
                "right_orbit_entry" => ro_entry_tick = Some(now),
                "magnet_opto" => {
                    if ro_entry_tick.is_some_and(|t| now - t <= 2000) {
                        open_exits.push(("right_orbit", now));
                        ro_entry_tick = None;
                    }
                }
                "ramp_made" => open_exits.push(("ramp", now)),
                _ => {}
            }
        }
        let layer1 = s
            .ball_handles()
            .iter()
            .filter_map(|h| s.ball(*h))
            .any(|b| b.layer == 1);
        if last_layer1 && !layer1 {
            open_exits.push(("deck_exit", now));
        }
        last_layer1 = layer1;
        let inlane = rises.contains(&"left_inlane") || rises.contains(&"right_inlane");
        let drained = s.counters().balls_drained;
        let drain = drained > last_drained;
        last_drained = drained;
        open_exits.retain(|&(kind, t0)| {
            if now == t0 {
                return true;
            }
            let outcome = if lower {
                Some(Outcome::Flipper)
            } else if upper {
                Some(Outcome::UpperFlipper)
            } else if inlane {
                Some(Outcome::Inlane)
            } else if drain {
                // Down the centre: last seen between the flipper pivots.
                if (160.0..=354.0).contains(&(last_xy[0] * 1.0e3)) {
                    Some(Outcome::DrainCentre)
                } else {
                    Some(Outcome::DrainOutlane)
                }
            } else if now - t0 > EXIT_TIMEOUT_MS {
                Some(Outcome::Other)
            } else {
                None
            };
            match outcome {
                Some(o) => {
                    *st.exits.entry((kind, o)).or_default() += 1;
                    if !matches!(
                        o,
                        Outcome::Flipper | Outcome::UpperFlipper | Outcome::Inlane
                    ) {
                        st.bad_exits.push((kind, game, t0, now, o));
                    }
                    false
                }
                None => true,
            }
        });
        if let Some(p) = balls.first()
            && p[1] > 0.16
        {
            last_xy = [p[0], p[1]];
        }
        // The magnet.
        if s.last_commands()
            .magnets
            .iter()
            .any(|&(m, power)| m.0 == mag && power > 0.0)
        {
            st.magnet_energised += 1;
            if s.snapshot().lamps[usize::from(lamp)] < 0.5 {
                st.magnet_unlit += 1;
            }
            if balls.iter().any(|p| p[0] > 0.470) {
                st.magnet_on_plunge_path += 1;
            }
        }
        // REQ-VIS-006: never under the ramp or the deck with its top above
        // their underside.
        for p in &balls {
            if let Some(low) = ramp_underside(p[0] * 1.0e3, p[1] * 1.0e3)
                && (p[2] + R) * 1.0e3 > low
            {
                st.under_ramp_ticks += 1;
            }
        }
    });
    st.hashes.push(hash);
}

/// SPEC Appendix F.1 item 2 (REQ-TBL-001), REQ-TBL-002 and REQ-VIS-006 on
/// the soak's 100 Expert games (see the module docs).
#[test]
fn expert_games_observed() {
    let report = soak();
    let stats = on_big_stack(|| {
        let mut st = Stats::default();
        for g in 0..GAMES {
            observe_game(g, &mut st);
        }
        st
    });
    // The same games as the soak.
    let soak_hashes: Vec<u64> = report.game_list.iter().map(|g| g.state_hash).collect();
    assert_eq!(stats.hashes, soak_hashes, "observed games are the soak's");
    for (shot, _, _) in SHOTS {
        let made = stats.made.get(shot).copied().unwrap_or(0);
        let ff = stats.from_flipper.get(shot).copied().unwrap_or(0);
        eprintln!("shot {shot}: made {made}, from a flipper {ff}");
        assert!(ff > 0, "shot {shot} never made from a flipper");
    }
    let mut per_kind: BTreeMap<&str, BTreeMap<Outcome, u32>> = BTreeMap::new();
    for (&(kind, o), &n) in &stats.exits {
        *per_kind.entry(kind).or_default().entry(o).or_default() += n;
    }
    for (kind, outcomes) in &per_kind {
        eprintln!("exit {kind}: {outcomes:?}");
    }
    for (kind, game, t0, t1, o) in &stats.bad_exits {
        eprintln!("bad exit: {kind} game {game} tick {t0} -> {o:?} at tick {t1}");
    }
    assert!(
        stats.bad_exits.is_empty(),
        "every ramp and orbit exit must reach an inlane or a flipper (F.1 item 2); \
         offending exits (kind, game, exit tick, outcome tick, outcome): {:?}",
        stats.bad_exits
    );
    for kind in ["left_orbit", "right_orbit", "ramp", "deck_exit"] {
        let o = per_kind
            .get(kind)
            .unwrap_or_else(|| panic!("no {kind} exit"));
        let total: u32 = o.values().sum();
        let good = o.get(&Outcome::Flipper).unwrap_or(&0)
            + o.get(&Outcome::UpperFlipper).unwrap_or(&0)
            + o.get(&Outcome::Inlane).unwrap_or(&0);
        assert_eq!(
            o.get(&Outcome::DrainCentre).copied().unwrap_or(0),
            0,
            "{kind}: an exit went straight down the centre"
        );
        assert_eq!(
            good, total,
            "{kind}: {good} of {total} exits reach a flipper or an inlane"
        );
    }
    eprintln!(
        "magnet: {} energise ticks, {} unlit, {} with a ball in the shooter lane; layer-0 ball under the ramp: {} ticks",
        stats.magnet_energised,
        stats.magnet_unlit,
        stats.magnet_on_plunge_path,
        stats.under_ramp_ticks
    );
    assert!(stats.magnet_energised > 0, "the armed magnet fired in play");
    assert_eq!(
        stats.magnet_unlit, 0,
        "magnet energised with its insert dark"
    );
    assert_eq!(stats.magnet_on_plunge_path, 0);
    assert_eq!(stats.under_ramp_ticks, 0, "a ball drawn through the ramp");
}
