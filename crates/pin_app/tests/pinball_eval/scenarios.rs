//! The five scenarios (#648 req 3). Every position, speed, input edge and
//! length is fixed here. All balls of the measured profiles are 27 mm.
use crate::json::{Json, obj};
use crate::session::{Failures, Frame, Outcome, Spawn, Totals, Trial, run};
use crate::stats::{Fold, length, spread};
use crate::tables::{R_MM, Table, bat_reach_mm};
use crate::{SEED, contact};
use pin_core::CabinetInput;
use pin_core::schema::table::{FlipperDef, FlipperShapeDef};

pub const PROFILES: [&str; 3] = ["standard_steel", "ceramic_powerball", "uv_globall"];
/// The sweep, m/s. Play is at or below 8 m/s, everything above is margin.
pub const SPEEDS: [f32; 13] = [1., 2., 3., 4., 5., 6., 8., 10., 12., 15., 18., 21., 25.];
pub const PLAY_SPEED: f32 = 8.;
const STEEL: &str = "standard_steel";

pub struct Scenario {
    pub name: &'static str,
    pub json: Json,
    pub frames: Vec<Frame>,
}

fn trial(name: String, ticks: u64, spawns: Vec<Spawn>) -> Trial {
    Trial {
        name,
        speed: None,
        ticks,
        spawns,
        events: Vec::new(),
        keep_balls: 0,
    }
}

fn ball(at: [f32; 3], velocity: [f32; 3]) -> Spawn {
    Spawn {
        tick: 5,
        profile: STEEL,
        layer: 0,
        at,
        velocity,
        rolling: false,
    }
}

fn tap(events: &mut Vec<(u64, CabinetInput, bool)>, input: CabinetInput, on: u64, off: u64) {
    events.push((on, input, true));
    events.push((off, input, false));
}

fn in_order(mut events: Vec<(u64, CabinetInput, bool)>) -> Vec<(u64, CabinetInput, bool)> {
    events.sort_by_key(|e| e.0);
    events
}

/// Start, then the autoplunger every 2.5 s.
fn cabinet(ticks: u64) -> Vec<(u64, CabinetInput, bool)> {
    let mut e = Vec::new();
    tap(&mut e, CabinetInput::Start, 10, 40);
    for t in (1600..ticks).step_by(2500) {
        tap(&mut e, CabinetInput::Launch, t, t + 30);
    }
    e
}

fn drain_drop(table: &Table) -> Vec<Trial> {
    let mut plunge = trial("plunger without flips".into(), 15_000, vec![]);
    plunge.events = cabinet(15_000);
    // (name, layer, plan position and surface height mm, velocity m/s)
    type Drop = (&'static str, u8, [f32; 3], [f32; 3]);
    let drops: &[Drop] = if table.id == "apex_circuit" {
        &[
            ("top lane 1", 0, [280., 940., 0.], [0., -0.1, 0.]),
            ("top lane 2", 0, [320., 940., 0.], [0., -0.1, 0.]),
            ("top lane 3", 0, [360., 925., 0.], [0., -0.1, 0.]),
            ("bumper 1", 0, [195., 790., 0.], [0., -0.5, 0.]),
            ("bumper 2", 0, [318., 790., 0.], [0., -0.5, 0.]),
            ("bumper 3", 0, [260., 880., 0.], [0., -0.5, 0.]),
            ("left sling", 0, [170., 380., 0.], [-0.8, -1.0, 0.]),
            ("right sling", 0, [300., 380., 0.], [0.8, -1.0, 0.]),
        ]
    } else {
        &[
            ("loop exit", 0, [90., 610., 0.], [0.3, -0.3, 0.]),
            ("top lane", 0, [210., 1000., 0.], [0.1, -0.1, 0.]),
            ("upper deck left", 1, [300., 1000., 65.], [0.1, -0.2, 0.]),
            ("upper deck right", 1, [420., 930., 65.], [-0.1, -0.2, 0.]),
            ("sky bridge", 1, [215., 960., 65.], [0.3, 0., 0.]),
            ("centre", 0, [250., 520., 0.], [0.1, -0.3, 0.]),
            ("left sling", 0, [170., 380., 0.], [-0.8, -1.0, 0.]),
            ("right sling", 0, [295., 360., 0.], [0.8, -1.0, 0.]),
        ]
    };
    let mut out = vec![plunge];
    for &(name, layer, [x, y, z], velocity) in drops {
        let mut t = trial(
            format!("drop {name}"),
            6000,
            vec![Spawn {
                layer,
                rolling: true,
                ..ball([x, y, z + R_MM], velocity)
            }],
        );
        // A running game, so that every coil and lamp of the table works.
        t.spawns[0].tick = 100;
        tap(&mut t.events, CabinetInput::Start, 10, 40);
        out.push(t);
    }
    out
}

/// One bat in plan, mm.
struct Bat<'a> {
    def: &'a FlipperDef,
    length: f32,
    base_r: f32,
}

impl Bat<'_> {
    fn of(def: &FlipperDef) -> Bat<'_> {
        let FlipperShapeDef::StraightCapsule {
            length,
            base_radius,
            ..
        } = def.shape
        else {
            panic!("straight bats only")
        };
        Bat {
            def,
            length,
            base_r: base_radius,
        }
    }

    /// The button. Both tables stage each side's upper bat with the lower.
    fn button(&self) -> CabinetInput {
        if self.def.sweep_angle_deg > 0. {
            CabinetInput::LeftFlipper
        } else {
            CabinetInput::RightFlipper
        }
    }

    /// Ball centre `gap` mm off the striking face, `along` of the length
    /// from the pivot, with the bat at rest or raised.
    fn above(&self, raised: bool, along: f32, gap: f32) -> [f32; 3] {
        let f = self.def;
        let turn = if raised { f.sweep_angle_deg } else { 0. };
        let (sin, cos) = (f.rest_angle_deg + turn).to_radians().sin_cos();
        let side = f.sweep_angle_deg.signum();
        let off = self.base_r + R_MM + gap;
        let [x, y, z] = f.base_position;
        [
            x + cos * along * self.length - side * sin * off,
            y + sin * along * self.length + side * cos * off,
            z + R_MM,
        ]
    }

    fn spawn(&self, tick: u64, at: [f32; 3], velocity: [f32; 3]) -> Spawn {
        Spawn {
            tick,
            layer: self.def.collision_layer,
            ..ball(at, velocity)
        }
    }
}

pub const STROKES: u64 = 20;
const HOLD_FROM: u64 = 60;
const HOLD_TO: u64 = 2060;
const SHOT_DELAYS: [u64; 6] = [60, 120, 180, 240, 300, 360];
/// Press time relative to the ball reaching the resting bat, ms.
const CATCH_OFFSETS: [i64; 8] = [-40, -32, -24, -20, -16, -12, -8, 0];
const CATCH_DROP_MM: f32 = 90.;
const CATCH_SPEED: f32 = 1.5;
const CATCH_END: u64 = 700;

#[derive(Clone, Copy)]
enum Shot {
    Strokes,
    Hold(u64),
    Catch(i64),
}

fn flipper_catch_shot(table: &Table) -> Vec<(Trial, usize, Shot)> {
    let mut out = Vec::new();
    let mut strokes = trial(
        format!("{STROKES} strokes of every flipper"),
        STROKES * 250 + 100,
        vec![],
    );
    for i in 0..STROKES {
        for b in [CabinetInput::LeftFlipper, CabinetInput::RightFlipper] {
            tap(&mut strokes.events, b, 50 + i * 250, 150 + i * 250);
        }
    }
    strokes.events = in_order(strokes.events);
    out.push((strokes, 0, Shot::Strokes));
    for (i, f) in table.manifest.flippers.iter().enumerate() {
        let bat = Bat::of(f);
        for delay in SHOT_DELAYS {
            let mut t = trial(
                format!("{}: cradle, then shot {delay} ms after release", f.id),
                HOLD_TO + 1500,
                vec![bat.spawn(HOLD_FROM, bat.above(true, 0.45, 8.), [0.; 3])],
            );
            tap(&mut t.events, bat.button(), 1, HOLD_TO);
            let on = HOLD_TO + delay;
            tap(&mut t.events, bat.button(), on, on + 100);
            out.push((t, i, Shot::Hold(delay)));
        }
        for offset in CATCH_OFFSETS {
            let mut at = bat.above(false, 0.6, 0.);
            at[1] += CATCH_DROP_MM;
            let mut t = trial(
                format!("{}: live catch, press at {offset} ms", f.id),
                CATCH_END,
                vec![Spawn {
                    rolling: true,
                    ..bat.spawn(20, at, [0., -CATCH_SPEED, 0.])
                }],
            );
            let arrival = 20 + (CATCH_DROP_MM / CATCH_SPEED) as i64;
            tap(
                &mut t.events,
                bat.button(),
                (arrival + offset) as u64,
                CATCH_END,
            );
            out.push((t, i, Shot::Catch(offset)));
        }
    }
    out
}

fn high_speed_orbit(table: &Table) -> Vec<Trial> {
    // (path, layer, start in plan and surface height mm, heading)
    type Path = (&'static str, u8, [f32; 3], [f32; 2]);
    let paths: &[Path] = if table.id == "apex_circuit" {
        &[
            ("left orbit", 0, [95., 604., 0.], [-0.65, 0.76]),
            ("shooter lane into the orbit", 0, [492., 300., 0.], [0., 1.]),
            ("right orbit", 0, [402.5, 700., 0.], [0., 1.]),
            ("wireform ramp", 0, [445., 500., 0.], [0., 1.]),
            ("open field across", 0, [150., 480., 0.], [0.8, 0.6]),
        ]
    } else {
        &[
            ("loop", 0, [95., 604., 0.], [-0.65, 0.76]),
            ("shooter lane into the loop", 0, [492., 300., 0.], [0., 1.]),
            ("wireform ramp", 0, [175., 500., 0.], [0., 1.]),
            ("bridge seam onto the deck", 1, [185., 965., 65.], [1., 0.]),
            ("deck onto the bridge seam", 1, [440., 950., 65.], [-1., 0.]),
            ("deck up into the bank", 1, [410., 860., 65.], [0., 1.]),
            ("deck diagonal", 1, [310., 870., 65.], [0.6, 0.8]),
            ("deck off the return edge", 1, [380., 900., 65.], [0., -1.]),
        ]
    };
    let mut out = Vec::new();
    for &(name, layer, [x, y, z], [dx, dy]) in paths {
        let n = dx.hypot(dy);
        for v in SPEEDS {
            let start = Spawn {
                layer,
                rolling: true,
                ..ball([x, y, z + R_MM], [v * dx / n, v * dy / n, 0.])
            };
            let mut t = trial(format!("{name} at {v} m/s"), 1500, vec![start]);
            t.speed = Some(v);
            out.push(t);
        }
    }
    out
}

/// Impulse, N s: 2 and 3 m/s for the 80 g steel ball.
const IMPULSES: [f32; 2] = [0.16, 0.24];

fn ball_profile_swap() -> Vec<Trial> {
    let mut out = Vec::new();
    for impulse in IMPULSES {
        for heading in [60f32, 90., 110.] {
            for profile in PROFILES {
                let mass = pin_core::profiles::builtin_profile(profile)
                    .unwrap()
                    .mass_kg;
                let (sin, cos) = heading.to_radians().sin_cos();
                let v = impulse / mass;
                let start = Spawn {
                    profile,
                    ..ball([215., 300., R_MM], [v * cos, v * sin, 0.])
                };
                out.push(trial(
                    format!("{impulse} N s at {heading} degrees, {profile}"),
                    1000,
                    vec![start],
                ));
            }
        }
    }
    out
}

pub const MULTIBALL_TICKS: u64 = 12_000;

fn multiball_stress(table: &Table) -> Vec<Trial> {
    let spawns: Vec<_> = [
        (STEEL, [170., 640.], [0.6, 0.9]),
        (table.second_profile, [235., 560.], [-0.7, 1.2]),
        (STEEL, [300., 600.], [0.3, 1.4]),
        (STEEL, [150., 470.], [0.9, 0.5]),
        (table.second_profile, [350., 560.], [-0.9, 0.7]),
    ]
    .into_iter()
    .map(|(profile, [x, y], [vx, vy])| Spawn {
        tick: 500,
        profile,
        rolling: true,
        ..ball([x, y, R_MM], [vx, vy, 0.])
    })
    .collect();
    let mut t = trial("five balls with play".into(), MULTIBALL_TICKS, spawns);
    t.keep_balls = 5;
    let mut events = cabinet(MULTIBALL_TICKS);
    for start in (0..MULTIBALL_TICKS - 305).step_by(305) {
        for (i, b) in [
            CabinetInput::LeftFlipper,
            CabinetInput::RightFlipper,
            CabinetInput::Action,
        ]
        .into_iter()
        .enumerate()
        {
            let on = start + 39 * (i as u64 + 1);
            tap(&mut events, b, on, on + 60);
        }
    }
    t.events = in_order(events);
    vec![t]
}

/// Lowest sweep speed at which a failure kind occurs, and counts per band.
fn sweep_json(trials: &[Trial], failures: &[Failures]) -> Json {
    type Pick = fn(&Failures) -> Option<u64>;
    let kinds: [(&str, Pick); 3] = [
        ("escape", |f| f.escape),
        ("layer_error", |f| f.layer),
        ("non_finite", |f| f.non_finite),
    ];
    let first = |pick: Pick| {
        let mut hit: Vec<_> = trials
            .iter()
            .zip(failures)
            .filter_map(|(t, f)| Some((t.speed?, pick(f)?, t)))
            .collect();
        hit.sort_by(|a, b| a.0.total_cmp(&b.0));
        hit.first().map(|(v, tick, t)| {
            obj! { "speed_m_s" => *v, "trial" => t.name.as_str(), "tick" => *tick }
        })
    };
    let band = |keep: fn(f32) -> bool| {
        let rows: Vec<_> = trials
            .iter()
            .zip(failures)
            .filter(|(t, _)| t.speed.is_some_and(keep))
            .collect();
        let failed = |pick: Pick| rows.iter().filter(|(_, f)| pick(f).is_some()).count();
        let mut j = vec![("trials".to_string(), rows.len().into())];
        j.extend(
            kinds
                .iter()
                .map(|(k, p)| (format!("trials_with_{k}"), failed(*p).into())),
        );
        Json::Obj(j)
    };
    obj! {
        "speeds_m_s" => SPEEDS,
        "first_escape" => first(kinds[0].1),
        "first_layer_error" => first(kinds[1].1),
        "first_non_finite" => first(kinds[2].1),
        "up_to_8_m_s" => band(|v| v <= PLAY_SPEED),
        "above_8_m_s" => band(|v| v > PLAY_SPEED),
    }
}

fn speed(o: &Outcome, i: usize) -> Option<f64> {
    o.trace.get(i)?.map(|b| length(b.velocity_m_s))
}

fn flipper_json(table: &Table, runs: &[(Trial, usize, Shot, Outcome)], totals: &Totals) -> Json {
    let mut out = Vec::new();
    for (i, f) in table.manifest.flippers.iter().enumerate() {
        let free: Vec<_> = totals
            .strokes
            .iter()
            .filter(|s| s.flipper == i && !s.loaded)
            .collect();
        let pick = |get: fn(&crate::session::Stroke) -> Option<f64>| {
            spread(&free.iter().filter_map(|s| get(s)).collect::<Vec<_>>())
        };
        let mut cradle = Vec::new();
        let mut shots = Vec::new();
        let mut catches = Vec::new();
        for (_, flipper, shot, o) in runs {
            if *flipper != i {
                continue;
            }
            match *shot {
                Shot::Strokes => {}
                Shot::Hold(delay) => {
                    // Trace index 0 is the end of the spawn tick.
                    let at = |tick: u64| (tick - HOLD_FROM) as usize;
                    let end = at(HOLD_TO - 1);
                    if cradle.is_empty() {
                        let last = end - 500..=end;
                        let speeds: Vec<_> = last.clone().filter_map(|k| speed(o, k)).collect();
                        let held = speeds.len() == 501;
                        let drift = o.trace[end - 500].zip(o.trace[end]).map(|(a, b)| {
                            let d = |k: usize| a.position_m[k] - b.position_m[k];
                            length([d(0), d(1), d(2)]) * 1e3
                        });
                        let pivot = o.trace[end].map(|b| {
                            (b.position_m[0] * 1e3 - f.base_position[0])
                                .hypot(b.position_m[1] * 1e3 - f.base_position[1])
                        });
                        cradle.push(obj! {
                            "window_ms" => 500u32,
                            "ball_present" => held,
                            "distance_from_pivot_mm" => pivot,
                            "max_speed_m_s" => speeds.iter().copied().reduce(f64::max),
                            "drift_mm" => drift,
                            "holds_the_ball" => held
                                && pivot.is_some_and(|d| d < bat_reach_mm(f) + 2. * R_MM)
                                && speeds.iter().all(|v| *v < 0.01),
                        });
                    }
                    let press = at(HOLD_TO + delay);
                    let exit = (press..(press + 200).min(o.trace.len()))
                        .filter_map(|k| Some((speed(o, k)?, o.trace[k]?)))
                        .max_by(|a, b| a.0.total_cmp(&b.0));
                    shots.push(obj! {
                        "release_to_press_ms" => delay,
                        "exit_speed_m_s" => exit.map(|e| e.0),
                        "exit_heading_deg" => exit.map(|(_, b)| {
                            b.velocity_m_s[1].atan2(b.velocity_m_s[0]).to_degrees()
                        }),
                    });
                }
                Shot::Catch(offset) => {
                    let end = o.trace.len() - 1;
                    let late: Vec<_> = (end - 100..=end).filter_map(|k| speed(o, k)).collect();
                    let arrival = (CATCH_DROP_MM / CATCH_SPEED) as usize;
                    let after: Vec<_> = (arrival..arrival + 200)
                        .filter_map(|k| Some(o.trace[k]?.velocity_m_s[1]))
                        .collect();
                    catches.push(obj! {
                        "press_offset_ms" => Json::Int(offset),
                        "highest_rebound_up_table_m_s" =>
                            after.iter().copied().reduce(f32::max),
                        "speed_in_last_100_ms" => late.iter().copied().reduce(f64::max),
                    });
                }
            }
        }
        out.push(obj! {
            "flipper" => f.id.as_str(),
            "unloaded_strokes" => obj! {
                "stroke_ms" => pick(|s| s.stroke_ms),
                "rest_to_eos_ms" => pick(|s| s.eos_ms),
                "peak_rad_s" => pick(|s| Some(s.peak_rad_s)),
            },
            "cradle" => cradle.pop().unwrap_or(Json::Null),
            "shots" => shots,
            "live_catch" => catches,
        });
    }
    Json::Arr(out)
}

fn swap_json(trials: &[Trial], outcomes: &[Outcome]) -> Json {
    let rows = trials.iter().zip(outcomes).map(|(t, o)| {
        let seen = o.trace.iter().flatten();
        obj! {
            "trial" => t.name.as_str(),
            "profile" => t.spawns[0].profile,
            "launch_speed_m_s" => length(t.spawns[0].velocity),
            "speed_after_200_ms" => speed(o, 200),
            "highest_y_mm" => seen.map(|b| b.position_m[1] * 1e3).reduce(f32::max),
        }
    });
    Json::Arr(rows.collect())
}

/// Every scenario of one table. `full` is false for the second, independent
/// run, which only has to reproduce the hashes.
pub fn run_one(table: &Table, name: &'static str, full: bool) -> (Scenario, Vec<(String, u64)>) {
    let mut totals = Totals::default();
    let mut definition = Vec::new();
    let mut hashes = Vec::new();
    let mut frames = Vec::new();
    let mut extra = Vec::new();
    let mut go = |t: &Trial, totals: &mut Totals| {
        let o = run(table, t, SEED, totals, name == "multiball_stress" && full);
        definition.push(format!("{t:?}"));
        hashes.push((t.name.clone(), o.hash));
        o
    };
    match name {
        "flipper_catch_shot" => {
            let runs: Vec<_> = flipper_catch_shot(table)
                .into_iter()
                .map(|(t, i, s)| {
                    let o = go(&t, &mut totals);
                    (t, i, s, o)
                })
                .collect();
            extra.push(("flippers", flipper_json(table, &runs, &totals)));
        }
        _ => {
            let trials = match name {
                "drain_drop" => drain_drop(table),
                "high_speed_orbit" => high_speed_orbit(table),
                "ball_profile_swap" => ball_profile_swap(),
                "multiball_stress" => multiball_stress(table),
                _ => unreachable!(),
            };
            let mut outcomes: Vec<_> = trials.iter().map(|t| go(t, &mut totals)).collect();
            match name {
                "high_speed_orbit" => {
                    let failures: Vec<_> = outcomes.iter().map(|o| o.failures.clone()).collect();
                    extra.push(("sweep", sweep_json(&trials, &failures)));
                }
                "ball_profile_swap" => {
                    extra.push(("impulse_shots", swap_json(&trials, &outcomes)));
                    let (rows, drops) = contact::measure(table, &mut totals);
                    extra.push(("restitution", rows));
                    // Their targets are found on the loaded table, so a changed
                    // table may move them: the rows show where they are.
                    definition.push(format!(
                        "restitution of {PROFILES:?} at {:?} m/s",
                        contact::SPEEDS
                    ));
                    hashes.extend(drops);
                }
                "multiball_stress" => frames = std::mem::take(&mut outcomes[0].frames),
                _ => {}
            }
        }
    }
    let mut hash = Fold::NEW;
    hashes.iter().for_each(|(_, h)| hash.add(*h));
    let mut fields = vec![
        ("table".to_string(), table.id.into()),
        ("scenario".to_string(), name.into()),
        ("trials".to_string(), hashes.len().into()),
        ("definition".to_string(), definition.into()),
        ("replay_hash".to_string(), format!("{:016x}", hash.0).into()),
        ("telemetry".to_string(), totals.json()),
    ];
    fields.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
    let scenario = Scenario {
        name,
        json: Json::Obj(fields),
        frames,
    };
    (scenario, hashes)
}

pub const NAMES: [&str; 5] = [
    "drain_drop",
    "flipper_catch_shot",
    "high_speed_orbit",
    "ball_profile_swap",
    "multiball_stress",
];
