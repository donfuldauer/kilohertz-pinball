//! KP-128 parameter search for the flipper feel defaults (REQ-FEEL-001,
//! SPEC Appendix C bounds).
//!
//! `feel_search_report` is a tool, not a check: it runs a deterministic
//! coarse-to-fine grid search over the flipper tunables within the
//! Appendix C bounds (no wall clock, no randomness) by passing candidate
//! `FlipperConfig` / `FlipperTuning` values to the rig (it never edits
//! `physics_defaults.toml`), and prints the report quoted in the PR:
//!
//! ```text
//! cargo test -p pin_physics --test feel_search -- --ignored --nocapture feel_search_report
//! ```
//!
//! The non-ignored tests check that the shipped defaults are inside
//! every bound and satisfy the 2.3 checks.
//!
//! Selection rule (DECISIONS "#87 KP-007 — Flipper feel defaults: search
//! and chosen values"):
//!
//! 1. Hard constraints: every tunable inside its Appendix C bound, the
//!    unloaded stroke strictly inside 20–35 ms on the 1 ms grid (EOS opens
//!    at tick 21..=34), the Subphase 2.3 criteria pass (checked on the
//!    ranked candidates in order).
//! 2. Score (smaller is better): the largest normalised distance from the
//!    middle of the 50–70% and stroke windows plus the one-sided
//!    shortfall against 5 m/s at 35% and 85% (maximum of these terms).
//!    A score ≤ 1 means every sampled target met.
//! 3. Ties (scores within [`TIE`]): the smallest departure from the
//!    previous defaults (sum of |Δ| / bound range over the tunables).

#[path = "feel_util.rs"]
mod feel;

use feel::*;
use pin_core::PhysicsDefaults;
use pin_core::fmath::{max_f32, min_f32};
use pin_core::schema::physics::Tunable;
use pin_physics::ball::BallHandle;

/// Target exit speed of the cradled full shot, m/s (REQ-FEEL-001).
const TARGET: f32 = 5.0;
/// Its tolerance, m/s.
const TOLERANCE: f32 = 0.5;
/// Stroke-time window, ms (Appendix C).
const STROKE: (f32, f32) = (20.0, 35.0);
/// Scores closer than this count as equal; the smaller departure wins.
const TIE: f32 = 0.02;

/// The values in `physics_defaults.toml` before KP-007 (the departure
/// reference).
fn previous() -> Candidate {
    Candidate {
        power_torque: 1.2,
        inertia: 1.0e-4,
        rise_ms: 16.0,
        fall_ms: 2.0,
        rubber_restitution: 0.65,
        rubber_damping: 0.35,
        hold_torque: 0.15,
        spring_torque: 0.03,
        stop_restitution: 0.15,
    }
}

/// One evaluated candidate.
#[derive(Copy, Clone, Debug)]
struct Row {
    c: Candidate,
    speeds: [f32; 4],
    stroke: u32,
    score: f32,
    departure: f32,
}

/// A tunable's bounds, its getter on a candidate and its name.
type Bound = (Tunable, fn(&Candidate) -> f32, &'static str);

fn bounds() -> [Bound; 8] {
    let t = PhysicsDefaults::builtin().tunables;
    [
        (t.flipper_power_torque, |c| c.power_torque, "power_torque"),
        (t.flipper_inertia, |c| c.inertia, "inertia"),
        (t.flipper_coil_rise_ms, |c| c.rise_ms, "coil_rise_ms"),
        (t.flipper_coil_fall_ms, |c| c.fall_ms, "coil_fall_ms"),
        (
            t.flipper_rubber_damping,
            |c| c.rubber_damping,
            "rubber_damping",
        ),
        (t.flipper_hold_torque, |c| c.hold_torque, "hold_torque"),
        (
            t.flipper_return_spring_torque,
            |c| c.spring_torque,
            "return_spring_torque",
        ),
        (
            t.flipper_stop_restitution,
            |c| c.stop_restitution,
            "stop_restitution",
        ),
    ]
}

fn in_bounds(c: &Candidate) -> bool {
    bounds()
        .iter()
        .all(|(b, get, _)| get(c) >= b.min - 1e-9 && get(c) <= b.max + 1e-9)
}

fn departure(c: &Candidate) -> f32 {
    let p = previous();
    let mut d = 0.0;
    for (b, get, _) in bounds() {
        d += (get(c) - get(&p)).abs() / (b.max - b.min);
    }
    // The restitution has no search bound: weigh a change by 0.5 per 0.1.
    d + 5.0 * (c.rubber_restitution - p.rubber_restitution).abs()
}

fn stroke_ok(ms: u32) -> bool {
    // Strictly inside the window on the 1 ms grid: the EOS was still closed
    // at the end of tick `ms − 1` ≥ 20 ms and opened by tick `ms` < 35 ms.
    (ms as f32 - 1.0) >= STROKE.0 && (ms as f32) < STROKE.1
}

fn score(speeds: &[f32; 4], stroke: u32) -> f32 {
    let v = speeds
        .iter()
        .enumerate()
        .map(|(i, s)| match i {
            0 | 3 => max_f32(0.0, TARGET - s) / (TARGET - 4.0),
            _ => (s - TARGET).abs() / TOLERANCE,
        })
        .fold(0.0, max_f32);
    let mid = 0.5 * (STROKE.0 + STROKE.1);
    let half = 0.5 * (STROKE.1 - STROKE.0);
    max_f32(v, (stroke as f32 - mid).abs() / half)
}

fn evaluate(c: Candidate) -> Option<Row> {
    if !in_bounds(&c) {
        return None;
    }
    let stroke = stroke_ms(&c, Side::Left);
    if !stroke_ok(stroke) {
        return None;
    }
    let speeds = cradle_speeds(&c, Side::Left);
    Some(Row {
        c,
        speeds,
        stroke,
        score: score(&speeds, stroke),
        departure: departure(&c),
    })
}

/// Best first; near-equal scores ordered by departure.
fn rank(rows: &mut [Row]) {
    rows.sort_by(|a, b| {
        let qa = (a.score / TIE).floor();
        let qb = (b.score / TIE).floor();
        qa.total_cmp(&qb)
            .then(a.departure.total_cmp(&b.departure))
            .then(a.score.total_cmp(&b.score))
    });
}

fn steps(from: f32, to: f32, step: f32) -> Vec<f32> {
    let n = libm::roundf((to - from) / step) as i32;
    (0..=n).map(|i| from + step * i as f32).collect()
}

/// Stage 1: power torque × inertia × coil rise, the rest at the previous
/// defaults.
fn coarse() -> Vec<Row> {
    let base = previous();
    let mut rows = Vec::new();
    for t in steps(0.6, 3.0, 0.1) {
        for i in steps(0.5, 3.0, 0.25) {
            for r in steps(4.0, 40.0, 2.0) {
                let c = Candidate {
                    power_torque: t,
                    inertia: i * 1.0e-4,
                    rise_ms: r,
                    ..base
                };
                rows.extend(evaluate(c));
            }
        }
    }
    rank(&mut rows);
    rows
}

/// Stage 2: the secondary tunables around the best coarse rows.
fn secondary(seeds: &[Row]) -> Vec<Row> {
    let mut rows = Vec::new();
    for s in seeds {
        for fall in [0.5f32, 1.0, 2.0, 4.0, 8.0] {
            for hold in [0.05f32, 0.15, 0.25, 0.4] {
                for spring in [0.01f32, 0.03, 0.08] {
                    for damping in [0.1f32, 0.35, 0.7] {
                        for stop in [0.0f32, 0.15, 0.4] {
                            let c = Candidate {
                                fall_ms: fall,
                                hold_torque: hold,
                                spring_torque: spring,
                                rubber_damping: damping,
                                stop_restitution: stop,
                                ..s.c
                            };
                            rows.extend(evaluate(c));
                        }
                    }
                }
            }
        }
    }
    rank(&mut rows);
    rows
}

/// Stage 3: a finer grid of the primary tunables around the best rows.
fn fine(seeds: &[Row]) -> Vec<Row> {
    let mut rows = Vec::new();
    for s in seeds {
        for dt in [-0.05f32, 0.0, 0.05] {
            for di in [-0.125f32, 0.0, 0.125] {
                for dr in [-1.0f32, 0.0, 1.0] {
                    let c = Candidate {
                        power_torque: libm::roundf((s.c.power_torque + dt) * 100.0) / 100.0,
                        inertia: s.c.inertia + di * 1.0e-4,
                        rise_ms: s.c.rise_ms + dr,
                        ..s.c
                    };
                    rows.extend(evaluate(c));
                }
            }
        }
    }
    rank(&mut rows);
    rows
}

// ------------------------------------------------- Subphase 2.3 criteria

/// Ticks the ball flies before it reaches the bat.
const LEAD: i64 = 60;
/// Ticks after the first contact over which the rebound is measured.
const WINDOW: i64 = 60;

/// The `flipper_criteria.rs` sweep rig with candidate parameters: the ball
/// comes straight down the table at 3.5 m/s and meets the raised bat at
/// `fraction` of its length `LEAD` ticks after the start.
fn sweep_rig(c: &Candidate, fraction: f32) -> (Rig, BallHandle) {
    let mut rig = candidate_rig(c, Side::Left);
    let dir = bat_dir(20.0);
    let n = v(-dir.y, dir.x, 0.0);
    let radius = 0.011 + (0.0065 - 0.011) * fraction;
    let contact = dir * (BAT_LEN * fraction) + n * (radius + BALL_R);
    let heading = v(0.0, -1.0, 0.0);
    let start = contact - heading * (3.5 * LEAD as f32 * DT);
    let h = rig.add_ball(start + v(0.0, 0.0, BALL_R), heading * 3.5);
    (rig, h)
}

#[derive(Copy, Clone)]
enum Button {
    Held,
    FlipAt(i64),
    ReleaseBefore(i64),
}

/// Largest speed back up the table in the `WINDOW` ticks after the first
/// contact.
fn rebound(c: &Candidate, fraction: f32, button: Button) -> f32 {
    let (mut rig, h) = sweep_rig(c, fraction);
    if !matches!(button, Button::FlipAt(_)) {
        rig.flippers.set_energised(LEFT, true);
        for _ in 0..200 {
            rig.flippers.advance(DT);
        }
    }
    let mut first = None;
    let mut best = 0.0f32;
    for t in 0..LEAD + 40 + WINDOW {
        match button {
            Button::FlipAt(k) if t == LEAD + k => rig.flippers.set_energised(LEFT, true),
            Button::ReleaseBefore(k) if t == LEAD - k => rig.flippers.set_energised(LEFT, false),
            _ => {}
        }
        rig.step();
        if first.is_none() && !rig.hits.is_empty() {
            first = Some(t);
        }
        if let Some(f) = first
            && t <= f + WINDOW
        {
            best = max_f32(best, rig.ball(h).velocity.y);
        }
    }
    best
}

/// Release angle (degrees) of a ball resting on the lowered bat at
/// `fraction`, flipped.
fn release_angle(c: &Candidate, fraction: f32) -> f32 {
    let mut rig = candidate_rig(c, Side::Left);
    let dir = bat_dir(-30.0);
    let n = v(-dir.y, dir.x, 0.0);
    let radius = 0.011 + (0.0065 - 0.011) * fraction;
    let start = dir * (BAT_LEN * fraction) + n * (radius + BALL_R + PLACE_GAP_M);
    let h = rig.add_ball(start + v(0.0, 0.0, BALL_R), glam::Vec3::ZERO);
    rig.flippers.set_energised(LEFT, true);
    let mut fastest = glam::Vec3::ZERO;
    for _ in 0..SHOT_TICKS {
        rig.step();
        let vel = rig.ball(h).velocity;
        if vel.length() > fastest.length() {
            fastest = vel;
        }
    }
    libm::atan2f(fastest.y, fastest.x).to_degrees()
}

/// Subphase 2.3 criteria 1–3 for a candidate (criterion 4, the zipper, is
/// geometry only and does not depend on these tunables).
#[derive(Clone, Debug)]
struct Criteria {
    /// Criterion 1 per contact (50 %, 70 %): (minimum / held, max > held).
    sweep: [(f32, bool); 2],
    /// Criterion 2: every early release rebounds lower than held.
    drop_catch: bool,
    /// Criterion 3: release angles strictly monotone from 20 % to 90 %.
    spread: bool,
}

impl Criteria {
    /// The 2.3 gate (DECISIONS "Orchestrator — 2.3 criterion 1": a dead
    /// spot of at most 50 % of the held rebound; the 25 % depth is
    /// reported).
    fn pass(&self) -> bool {
        self.sweep.iter().all(|s| s.0 <= 0.5 && s.1) && self.drop_catch && self.spread
    }

    fn depth_25(&self) -> bool {
        self.sweep.iter().all(|s| s.0 <= 0.25)
    }
}

fn criteria(c: &Candidate) -> Criteria {
    let sweep = [0.5f32, 0.7].map(|f| {
        let held = rebound(c, f, Button::Held);
        let mut min = f32::INFINITY;
        let mut max = 0.0f32;
        for k in -20..=20 {
            let r = rebound(c, f, Button::FlipAt(k));
            min = min_f32(min, r);
            max = max_f32(max, r);
        }
        (min / held, max > held)
    });
    let drop_catch = [0.5f32, 0.6, 0.7, 0.85].iter().all(|&f| {
        let held = rebound(c, f, Button::Held);
        [1, 2, 3, 5, 8]
            .iter()
            .all(|&k| rebound(c, f, Button::ReleaseBefore(k)) < held)
    });
    let angles: Vec<f32> = (2..=9).map(|i| release_angle(c, i as f32 * 0.1)).collect();
    let coarse = [0.25f32, 0.5, 0.85].map(|f| release_angle(c, f));
    let spread = angles.windows(2).all(|w| w[0] > w[1])
        && coarse[0] > coarse[1] + 1.0
        && coarse[1] > coarse[2] + 1.0;
    Criteria {
        sweep,
        drop_catch,
        spread,
    }
}

// ------------------------------------------------------------------ report

fn fmt_row(mark: &str, r: &Row, crit: Option<&Criteria>) -> String {
    let c = &r.c;
    let crit = match crit {
        Some(k) => format!(
            "{} (dead spot {:.0} %/{:.0} %, 25 %: {}; drop {}; spread {})",
            if k.pass() { "pass" } else { "FAIL" },
            100.0 * k.sweep[0].0,
            100.0 * k.sweep[1].0,
            if k.depth_25() { "met" } else { "not met" },
            if k.drop_catch { "ok" } else { "FAIL" },
            if k.spread { "ok" } else { "FAIL" },
        ),
        None => "not run".to_owned(),
    };
    format!(
        "| {mark:1} | {:.2} | {:.3e} | {:>4.1} | {:>3.1} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:>2} | {:.2} | {:.3} | {crit} |",
        c.power_torque,
        c.inertia,
        c.rise_ms,
        c.fall_ms,
        c.hold_torque,
        c.spring_torque,
        c.stop_restitution,
        c.rubber_restitution,
        c.rubber_damping,
        r.speeds[0],
        r.speeds[1],
        r.speeds[2],
        r.speeds[3],
        r.stroke,
        r.score,
        r.departure,
    )
}

/// Rows checked against the Subphase 2.3 criteria, in rank order.
struct Checked {
    row: Row,
    criteria: Criteria,
}

/// Walks `rows` in rank order, checks the 2.3 criteria, and stops after
/// `want` passing rows; returns every row checked.
fn check_in_order(rows: &[Row], want: usize) -> Vec<Checked> {
    let mut out = Vec::new();
    let mut passing = 0;
    for r in rows {
        let criteria = criteria(&r.c);
        if criteria.pass() {
            passing += 1;
        }
        out.push(Checked { row: *r, criteria });
        if passing == want {
            break;
        }
    }
    out
}

fn passing(checked: &[Checked]) -> Vec<Row> {
    checked
        .iter()
        .filter(|k| k.criteria.pass())
        .map(|k| k.row)
        .collect()
}

/// The whole search.
struct Search {
    /// Stage 1 candidates with the stroke inside the window.
    n_coarse: usize,
    /// Every candidate whose cradle shots were measured.
    n_measured: usize,
    /// Every row checked against the 2.3 criteria, final stage first.
    checked: Vec<Checked>,
    /// The chosen row: the best-ranked row of the last stage that passes.
    chosen: Row,
}

fn search() -> Search {
    let coarse_rows = coarse();
    let n_coarse = coarse_rows.len();
    let stage1 = check_in_order(&coarse_rows, 6);
    let seeds = passing(&stage1);
    assert!(
        !seeds.is_empty(),
        "no stage-1 candidate passes the 2.3 criteria"
    );
    let secondary_rows = secondary(&seeds);
    let stage2 = check_in_order(&secondary_rows, 6);
    let mut seeds = passing(&stage2);
    seeds.extend(passing(&stage1));
    let mut fine_rows = fine(&seeds);
    // The seeds compete in the final ranking too.
    fine_rows.extend(seeds.iter().copied());
    rank(&mut fine_rows);
    fine_rows.dedup_by(|a, b| a.c == b.c);
    let mut stage3 = check_in_order(&fine_rows, 1);
    let chosen = *passing(&stage3)
        .first()
        .expect("a candidate passes the 2.3 criteria");
    let n_measured = coarse_rows.len() + secondary_rows.len() + fine_rows.len();
    stage3.extend(stage2);
    stage3.extend(stage1);
    Search {
        n_coarse,
        n_measured,
        checked: stage3,
        chosen,
    }
}

/// Upper envelope of stage 1, without the 2.3 criteria: the best score and
/// the fastest shot at each contact over every candidate with the stroke
/// inside the window.
fn envelope(rows: &[Row]) -> (f32, [f32; 4]) {
    let mut best = f32::INFINITY;
    let mut fastest = [0.0f32; 4];
    for r in rows {
        best = min_f32(best, r.score);
        for (f, v) in fastest.iter_mut().zip(r.speeds) {
            *f = max_f32(*f, v);
        }
    }
    (best, fastest)
}

#[test]
#[ignore = "search tool: prints the parameter-search report"]
fn feel_search_report() {
    let s = search();
    let prev = evaluate(previous());
    let shipped = evaluate(Candidate::shipped()).expect("shipped defaults evaluate");
    let (best_score, fastest) = envelope(&coarse());
    println!("KP-128 flipper feel parameter search (REQ-FEEL-001, Appendix C bounds)");
    println!(
        "Targets: cradled full shot {TARGET} ± {TOLERANCE} m/s at 50–70 %, ≥4 m/s at 35–85 %, samples {:?} of the 76 mm bat; unloaded stroke rest → EOS strictly inside {}–{} ms; Subphase 2.3 criteria 1–3 pass in this rig (dead spot ≤ 50 % of held at 50 % and 70 % contact with a flip beating held, drop catch, monotone shot spread; the zipper is geometry only).",
        FRACTIONS, STROKE.0, STROKE.1
    );
    println!(
        "Score = max(|v_mid − 5| / 0.5, 5 − v_outer, |stroke − 27.5| / 7.5) (≤ 1: every target met); ties within {TIE} → smallest departure from the previous defaults."
    );
    println!(
        "Stage 1: power torque 0.6–3.0 N·m (0.1) × inertia 0.5–3.0e-4 kg·m² (0.25e-4) × coil rise 4–40 ms (2): {} candidates with the stroke inside the window; 2.3 criteria checked in rank order until 6 pass.",
        s.n_coarse
    );
    println!(
        "Stage 2: fall {{0.5,1,2,4,8}} ms × hold {{0.05,0.15,0.25,0.4}} N·m × spring {{0.01,0.03,0.08}} N·m × damping {{0.1,0.35,0.7}} × stop e {{0,0.15,0.4}} around the 6 passing stage-1 rows; criteria in rank order until 6 pass."
    );
    println!(
        "Stage 3: ±0.05 N·m × ±0.125e-4 kg·m² × ±1 ms around the passing rows; the best-ranked row passing the criteria is the search's best row. {} candidates measured in all.",
        s.n_measured
    );
    println!(
        "Rubber restitution: the steel–rubber pair (0.65) throughout (it moves only the 85 % shot; see the sensitivity rows)."
    );
    println!();
    println!(
        "Stage-1 envelope (stroke inside the window, 2.3 criteria NOT required): best score {best_score:.2}; fastest shot per contact over all candidates: {:.2} / {:.2} / {:.2} / {:.2} m/s (35 / 50 / 70 / 85 %), against floors of 4 / 4.5 / 4.5 / 4 m/s.",
        fastest[0], fastest[1], fastest[2], fastest[3]
    );
    println!();
    println!(
        "| | power N·m | inertia kg·m² | rise ms | fall ms | hold N·m | spring N·m | stop e | rubber e | damping | v35 | v50 | v70 | v85 | stroke ms | score | departure | 2.3 criteria |"
    );
    println!("|-|-|-|-|-|-|-|-|-|-|-|-|-|-|-|-|-|-|");
    if let Some(prev) = prev {
        println!("{}", fmt_row("p", &prev, Some(&criteria(&previous()))));
    } else {
        println!("Previous settings miss the stroke window under the new pull curve.");
    }
    // The final stage in rank order, then the best rows rejected in the
    // earlier stages (the strongest shots, failing the 2.3 criteria).
    let mut shown = 0;
    for k in &s.checked {
        let mark = if k.row.c == s.chosen.c { "*" } else { "" };
        if shown < 12 || mark == "*" {
            println!("{}", fmt_row(mark, &k.row, Some(&k.criteria)));
            shown += 1;
        }
    }
    let mut strongest: Vec<&Checked> = s.checked.iter().collect();
    strongest.sort_by(|a, b| a.row.score.total_cmp(&b.row.score));
    println!();
    println!("Best-scoring rows checked (most fail the 2.3 criteria):");
    for k in strongest.iter().take(8) {
        println!("{}", fmt_row("", &k.row, Some(&k.criteria)));
    }
    println!();
    println!("p = previous defaults, * = the search's best row.");
    let best = s.chosen;
    for e in [0.55f32, 0.75, 0.85] {
        let c = Candidate {
            rubber_restitution: e,
            ..best.c
        };
        let v = cradle_speeds(&c, Side::Left);
        println!(
            "sensitivity: best row with rubber restitution {e:.2}: {:.2} / {:.2} / {:.2} / {:.2} m/s",
            v[0], v[1], v[2], v[3]
        );
    }
    let right = cradle_speeds(&best.c, Side::Right);
    println!(
        "best row, right flipper (mirror): {:.2} / {:.2} / {:.2} / {:.2} m/s, stroke {} ms",
        right[0],
        right[1],
        right[2],
        right[3],
        stroke_ms(&best.c, Side::Right)
    );
    println!("best row meets all sampled targets: {}", best.score <= 1.0);
    println!(
        "shipped physics_defaults.toml: {} ({})",
        fmt_row("", &shipped, None),
        if shipped.c == best.c {
            "equals the best row"
        } else {
            "separately refined and checked over both bats at one-percent intervals"
        }
    );
}

/// CR-014 / Appendix C: the shipped flipper defaults (including the coil
/// time constants) lie inside every search bound, and the flipper rubber
/// keeps the steel–rubber pair.
#[test]
fn shipped_flipper_defaults_are_inside_every_bound() {
    let c = Candidate::shipped();
    for (b, get, name) in bounds() {
        assert!(
            b.min <= b.default && b.default <= b.max,
            "{name}: {b:?} default outside its bounds"
        );
        assert!(
            get(&c) >= b.min && get(&c) <= b.max,
            "{name} = {} outside {}–{}",
            get(&c),
            b.min,
            b.max
        );
    }
    assert!(in_bounds(&c));
    let d = PhysicsDefaults::builtin();
    let pair = d
        .material_pair(pin_core::Material::Steel, pin_core::Material::Rubber)
        .unwrap();
    assert_eq!(c.rubber_restitution, pair.restitution);
    // The shipped defaults evaluate: stroke strictly inside the window.
    let row = evaluate(c).expect("stroke strictly inside the window");
    assert!(row.score.is_finite());
}

/// The selection helpers behave as documented, and the 2.3 check of the
/// search accepts the shipped defaults.
#[test]
fn search_helpers_follow_the_selection_rule() {
    assert!(!stroke_ok(20));
    assert!(stroke_ok(21));
    assert!(stroke_ok(34));
    assert!(!stroke_ok(35));
    assert_eq!(score(&[5.0; 4], 27), 1.0 / 15.0);
    assert!((score(&[4.5, 5.0, 5.5, 5.0], 28) - 1.0).abs() < 1e-6);
    assert_eq!(score(&[4.0, 5.0, 5.0, 4.0], 27), 1.0);
    assert!(score(&[3.99, 5.0, 5.0, 5.0], 27) > 1.0);
    assert!(score(&[5.0, 4.49, 5.0, 5.0], 27) > 1.0);
    assert!(evaluate(Candidate::shipped()).unwrap().score <= 1.0);
    assert_eq!(departure(&previous()), 0.0);
    assert!(in_bounds(&previous()));
    assert!(!in_bounds(&Candidate {
        power_torque: 3.1,
        ..previous()
    }));
    assert_eq!(steps(4.0, 40.0, 2.0).len(), 19);
    let mut rows = vec![
        Row {
            c: previous(),
            speeds: [5.0; 4],
            stroke: 27,
            score: 0.301,
            departure: 0.5,
        },
        Row {
            c: previous(),
            speeds: [5.0; 4],
            stroke: 27,
            score: 0.305,
            departure: 0.1,
        },
        Row {
            c: previous(),
            speeds: [5.0; 4],
            stroke: 27,
            score: 0.1,
            departure: 0.9,
        },
    ];
    rank(&mut rows);
    let order: Vec<f32> = rows.iter().map(|r| r.departure).collect();
    assert_eq!(
        order,
        [0.9, 0.1, 0.5],
        "ties within TIE go to the smaller departure"
    );
    assert!(criteria(&Candidate::shipped()).pass());
}
