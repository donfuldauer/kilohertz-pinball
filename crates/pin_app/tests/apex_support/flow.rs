//! The exit and shot measurement of `apex_flow` (#118 KP-037, SPEC
//! Appendix F.1 item 2, REQ-TBL-001; REQ-TBL-002; REQ-VIS-006): replays the
//! games of an Expert soak tick by tick and classifies what every ramp,
//! deck and orbit exit leads to, for any soak seed.
//!
//! * [`observe_games`] plays every game of a [`SoakConfig`] exactly as
//!   `pin_sim::autoplay::run_soak` plays it ([`super::play_observed`]) and
//!   returns the [`Stats`].
//! * [`Stats::exit_table`] gives the exit table (outcomes per exit kind);
//!   [`Stats::print`] prints it with the shots and every offending exit
//!   (kind, game, exit tick, outcome, outcome tick).

use super::play_observed;
use pin_core::ids::FlipperId;
use pin_sim::Simulation;
use pin_sim::autoplay::SoakConfig;
use std::collections::BTreeMap;
use std::path::Path;

/// A shot counts as made from a flipper when a flipper touched the ball at
/// most this long before the shot's first switch closed, ms.
pub const FROM_FLIPPER_MS: u64 = 3000;
/// An exit not resolved (flipper, inlane or drain) within this time is
/// reported as [`Outcome::Other`] (the ball is still being kept up
/// elsewhere), ms.
pub const EXIT_TIMEOUT_MS: u64 = 20_000;
/// Ball radius, m.
const R: f32 = 0.0135;

/// The exit kinds whose every exit must reach an inlane or a flipper
/// (Appendix F.1 item 2).
pub const EXIT_KINDS: [&str; 4] = ["left_orbit", "right_orbit", "ramp", "deck_exit"];

/// The declared shots, `table.toml` `[[shots]]`: name, switch sequence and
/// window (ms).
pub const SHOTS: [(&str, &[&str], u64); 5] = [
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

/// Whether a ball at `p` (m) touches flipper `f` (plan distance from its
/// centre to the bat's capsule axis within the bat's radius there plus the
/// ball's radius plus 1.5 mm).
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
pub enum Outcome {
    /// A lower flipper touched the ball first.
    Flipper,
    /// The upper-left flipper touched the ball first.
    UpperFlipper,
    /// An inlane rollover closed first.
    Inlane,
    /// The ball drained, last seen between the flipper pivots.
    DrainCentre,
    /// The ball drained elsewhere (an outlane).
    DrainOutlane,
    /// None of the above within [`EXIT_TIMEOUT_MS`].
    Other,
}

impl Outcome {
    /// Whether the outcome meets Appendix F.1 item 2 (a flipper or an
    /// inlane).
    pub fn is_good(self) -> bool {
        matches!(self, Self::Flipper | Self::UpperFlipper | Self::Inlane)
    }
}

/// One exit that did not reach a flipper or an inlane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadExit {
    /// Exit kind ([`EXIT_KINDS`]).
    pub kind: &'static str,
    /// Game index in the soak.
    pub game: u32,
    /// Tick of the exit event.
    pub exit_tick: u64,
    /// Tick of the outcome.
    pub outcome_tick: u64,
    /// The outcome.
    pub outcome: Outcome,
}

/// What the observed games showed.
#[derive(Default, Debug)]
pub struct Stats {
    /// Shots made, by shot name.
    pub made: BTreeMap<&'static str, u32>,
    /// Shots made from a flipper ([`FROM_FLIPPER_MS`]), by shot name.
    pub from_flipper: BTreeMap<&'static str, u32>,
    /// Exits by (kind, outcome).
    pub exits: BTreeMap<(&'static str, Outcome), u32>,
    /// Exits that did not reach a flipper or an inlane, in game order.
    pub bad_exits: Vec<BadExit>,
    /// Ticks with the magnet energised.
    pub magnet_energised: u32,
    /// Of those, ticks with its insert dark.
    pub magnet_unlit: u32,
    /// Of those, ticks with a ball in the shooter lane.
    pub magnet_on_plunge_path: u32,
    /// Ball-ticks of a layer-0 ball under the ramp or deck with its top
    /// above their underside.
    pub under_ramp_ticks: u32,
    /// Final state hash of every game, in game order.
    pub hashes: Vec<u64>,
}

impl Stats {
    /// Outcome counts per exit kind.
    pub fn exit_table(&self) -> BTreeMap<&'static str, BTreeMap<Outcome, u32>> {
        let mut per_kind: BTreeMap<&'static str, BTreeMap<Outcome, u32>> = BTreeMap::new();
        for (&(kind, o), &n) in &self.exits {
            *per_kind.entry(kind).or_default().entry(o).or_default() += n;
        }
        per_kind
    }

    /// (good, total) exits of `kind`: good ones reach a flipper or an
    /// inlane.
    pub fn good_of(&self, kind: &str) -> (u32, u32) {
        let mut good = 0;
        let mut total = 0;
        for (&(k, o), &n) in &self.exits {
            if k == kind {
                total += n;
                if o.is_good() {
                    good += n;
                }
            }
        }
        (good, total)
    }

    /// Adds the stats of other games (`o` played after `self`'s).
    pub fn merge(&mut self, o: Stats) {
        for (k, n) in o.made {
            *self.made.entry(k).or_default() += n;
        }
        for (k, n) in o.from_flipper {
            *self.from_flipper.entry(k).or_default() += n;
        }
        for (k, n) in o.exits {
            *self.exits.entry(k).or_default() += n;
        }
        self.bad_exits.extend(o.bad_exits);
        self.magnet_energised += o.magnet_energised;
        self.magnet_unlit += o.magnet_unlit;
        self.magnet_on_plunge_path += o.magnet_on_plunge_path;
        self.under_ramp_ticks += o.under_ramp_ticks;
        self.hashes.extend(o.hashes);
    }

    /// Prints (stderr) the shots, the exit table and every offending exit,
    /// each line prefixed with `tag`.
    pub fn print(&self, tag: &str) {
        for (shot, _, _) in SHOTS {
            eprintln!(
                "{tag} shot {shot}: made {}, from a flipper {}",
                self.made.get(shot).copied().unwrap_or(0),
                self.from_flipper.get(shot).copied().unwrap_or(0)
            );
        }
        for (kind, outcomes) in self.exit_table() {
            eprintln!("{tag} exit {kind}: {outcomes:?}");
        }
        for b in &self.bad_exits {
            eprintln!(
                "{tag} bad exit: {} game {} tick {} -> {:?} at tick {}",
                b.kind, b.game, b.exit_tick, b.outcome, b.outcome_tick
            );
        }
        eprintln!(
            "{tag} magnet: {} energise ticks, {} unlit, {} with a ball in the shooter lane; \
             layer-0 ball under the ramp: {} ticks",
            self.magnet_energised,
            self.magnet_unlit,
            self.magnet_on_plunge_path,
            self.under_ramp_ticks
        );
    }
}

/// Game `game` of the soak `cfg` on `bundle`, observed tick by tick.
pub fn observe_game(bundle: &Path, cfg: &SoakConfig, game: u32) -> Stats {
    let mut st = Stats::default();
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
    let hash = play_observed(bundle, cfg, game, |s| {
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
                    if !o.is_good() {
                        st.bad_exits.push(BadExit {
                            kind,
                            game,
                            exit_tick: t0,
                            outcome_tick: now,
                            outcome: o,
                        });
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
    st
}

/// Every game of the soak `cfg` on `bundle`, observed ([`observe_game`]) on
/// up to two threads (8 MiB stacks), merged in game order.
pub fn observe_games(bundle: &Path, cfg: &SoakConfig) -> Stats {
    let threads = cfg.threads.clamp(1, 2) as u32;
    let games = cfg.games;
    let parts: Vec<Stats> = std::thread::scope(|sc| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                std::thread::Builder::new()
                    .stack_size(8 << 20)
                    .spawn_scoped(sc, move || {
                        // Contiguous blocks of games, so merging keeps game
                        // order.
                        let lo = games * t / threads;
                        let hi = games * (t + 1) / threads;
                        let mut st = Stats::default();
                        for g in lo..hi {
                            st.merge(observe_game(bundle, cfg, g));
                        }
                        st
                    })
                    .expect("spawn")
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    let mut all = Stats::default();
    for p in parts {
        all.merge(p);
    }
    all
}
