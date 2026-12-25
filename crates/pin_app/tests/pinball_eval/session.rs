//! One simulated trial with telemetry on every 1 ms tick (#648 req 4).
//!
//! The simulation is only read between ticks, so observing cannot change a
//! run. README.md defines each metric.
use crate::json::{Json, obj, unavailable};
use crate::stats::{Fold, energy, length};
use crate::tables::{R_MM, Table, bat_reach_mm, inside, mech_reach_mm};
use pin_app::orchestrator::DisplayCommand;
use pin_core::snapshot::BallState;
use pin_core::{CabinetInput, FrameStateSnapshot, InputEvent, SimStep, TICK_NS};
use pin_sim::{BallHandle, Simulation};
use std::collections::BTreeMap;

/// `MAX_BODY_SOLVES_PER_BALL` of the ball solver.
pub const BODY_SOLVE_CAP: u32 = 2048;
const R: f32 = R_MM * 1e-3;
const INCIDENTS: usize = 12;
/// Energy gains at or below this are integration and f32 rounding, J/kg.
pub const ENERGY_NOISE: f64 = 1e-4;

/// A ball placed at the start of tick `tick`.
#[derive(Clone, Debug)]
pub struct Spawn {
    pub tick: u64,
    pub profile: &'static str,
    pub layer: u8,
    /// Ball centre, mm.
    pub at: [f32; 3],
    pub velocity: [f32; 3],
    /// Start with the spin of pure rolling along the playfield plane.
    pub rolling: bool,
}

/// Fixed inputs, fixed length. Its `Debug` text is the scenario definition.
#[derive(Clone, Debug)]
pub struct Trial {
    pub name: String,
    /// Sweep speed, m/s (the band of a high-speed trial).
    pub speed: Option<f32>,
    pub ticks: u64,
    pub spawns: Vec<Spawn>,
    /// `(tick, input, pressed)`, ascending.
    pub events: Vec<(u64, CabinetInput, bool)>,
    /// Every 250 ticks after the first spawn, add one ball of `spawns[k]`
    /// (cycling, first clear spot) while fewer than this many are free.
    pub keep_balls: usize,
}

#[derive(Clone, Copy)]
struct Ball {
    handle: BallHandle,
    state: BallState,
    in_vuk: bool,
    near_flipper: bool,
    magnetised: bool,
}

/// One stroke of a flipper, from the press to its release.
#[derive(Clone, Debug)]
pub struct Stroke {
    pub flipper: usize,
    /// Start of the tick that energised the coil.
    start_tick: u64,
    pub eos_ms: Option<f64>,
    pub stroke_ms: Option<f64>,
    pub peak_rad_s: f64,
    pub loaded: bool,
}

/// Counts and extremes summed over the trials of a scenario.
#[derive(Default)]
pub struct Totals {
    pub ticks: u64,
    pub solver_steps: u64,
    pub ball_ticks: u64,
    pub min_balls: Option<usize>,
    pub max_balls: usize,
    pub ticks_with_3_balls: u64,
    pub max_speed: f64,
    pub escapes_engine: u64,
    pub escapes_independent: u64,
    pub drained: u64,
    pub unaccounted_removals: u64,
    pub non_finite: u64,
    pub layer_errors: u64,
    /// Ball ticks left out of the crossing test: carried by a VUK, changed
    /// layer, or moved a ball diameter or more.
    pub crossing_untested: u64,
    pub incidents: Vec<Json>,
    pub penetration: f64,
    pub penetration_at: Json,
    pub penetration_untested: u64,
    pub energy: [EnergyGain; 2],
    pub body_solves_max: u32,
    pub body_solve_cap_ticks: u64,
    pub assembly_events_max: u32,
    pub assembly_saturated_ticks: u64,
    pub drops: BTreeMap<&'static str, u64>,
    pub script_faulted_trials: u64,
    pub strikes: BTreeMap<String, u64>,
    pub transitions: BTreeMap<String, u64>,
    pub switch_hits: BTreeMap<String, u64>,
    pub layer_ticks: [u64; 8],
    pub strokes: Vec<Stroke>,
}

/// `[0]`: profiles without a Magnus force. `[1]`: `uv_globall`.
#[derive(Clone, Debug)]
pub struct EnergyGain {
    pub qualifying: u64,
    pub excluded: BTreeMap<&'static str, u64>,
    pub worst: f64,
    pub worst_at: Json,
    pub above_noise: u64,
    pub sum_above_noise: f64,
}

impl Default for EnergyGain {
    fn default() -> Self {
        EnergyGain {
            qualifying: 0,
            excluded: BTreeMap::new(),
            worst: f64::NEG_INFINITY,
            worst_at: Json::Null,
            above_noise: 0,
            sum_above_noise: 0.,
        }
    }
}

/// First occurrence of each failure kind within one trial.
#[derive(Default, Clone)]
pub struct Failures {
    pub escape: Option<u64>,
    pub layer: Option<u64>,
    pub non_finite: Option<u64>,
}

/// A recorded render frame.
pub struct Frame {
    pub snap: FrameStateSnapshot,
    pub commands: Vec<(DisplayCommand, u64)>,
}

pub struct Outcome {
    pub hash: u64,
    pub failures: Failures,
    /// The first spawned ball after every tick from its spawn, `None` once
    /// it is gone.
    pub trace: Vec<Option<BallState>>,
    pub frames: Vec<Frame>,
}

pub fn finite(b: &BallState) -> bool {
    b.position_m
        .iter()
        .chain(&b.velocity_m_s)
        .chain(&b.angular_velocity_rad_s)
        .chain(&b.orientation)
        .all(|x| x.is_finite())
}

pub fn ball_json(b: &BallState) -> Json {
    obj! {
        "position_mm" => b.position_m.map(|x| x * 1e3),
        "velocity_m_s" => b.velocity_m_s,
        "spin_rad_s" => b.angular_velocity_rad_s,
        "layer" => b.layer,
        "profile" => pin_core::profiles::BUILTIN_PROFILE_NAMES[usize::from(b.profile.0)],
    }
}

fn plan_distance_mm(b: &BallState, p: [f32; 3]) -> f32 {
    (b.position_m[0] * 1e3 - p[0]).hypot(b.position_m[1] * 1e3 - p[1])
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

struct Observer<'a> {
    table: &'a Table,
    trial: &'a Trial,
    t: &'a mut Totals,
    failures: Failures,
    gravity: [f32; 3],
    before: Vec<Ball>,
    open: Vec<Option<Stroke>>,
    angles: Vec<f32>,
    /// Whether each coil was energised after the previous tick.
    driven: Vec<bool>,
    /// Ticks each bat has spent at rest.
    rested: Vec<u32>,
}

impl Observer<'_> {
    fn balls(&self, sim: &Simulation) -> Vec<Ball> {
        let mechs = sim.mech_set();
        let bats = sim.flipper_set();
        sim.ball_handles()
            .into_iter()
            .map(|handle| {
                let state = sim.ball(handle).unwrap();
                Ball {
                    handle,
                    state,
                    in_vuk: (0..mechs.len())
                        .any(|i| mechs.vuk_ball(i).is_some_and(|h| h.0 == handle.slot())),
                    near_flipper: self.table.manifest.flippers.iter().any(|f| {
                        let id = sim.ids().flipper(&f.id).unwrap();
                        let driven = bats.is_energised(id)
                            || bats.coil_torque_nm(id) > 0.
                            || bats.angular_velocity(id) != 0.;
                        // 15 mm: the 12 mm zipper slide and a margin.
                        driven
                            && plan_distance_mm(&state, f.base_position)
                                < bat_reach_mm(f) + R_MM + 15. + length(state.velocity_m_s) as f32
                    }),
                    magnetised: sim.magnetisation(handle) != 0.
                        || sim.solver().magnets().iter().any(|m| {
                            m.power > 0. && m.in_range(state.position_m.into(), state.layer)
                        }),
                }
            })
            .collect()
    }

    fn incident(&mut self, kind: &str, tick: u64, before: &BallState, after: Option<&BallState>) {
        if self.t.incidents.len() < INCIDENTS {
            self.t.incidents.push(obj! {
                "kind" => kind,
                "trial" => self.trial.name.as_str(),
                "speed_m_s" => self.trial.speed,
                "tick" => tick,
                "before" => ball_json(before),
                "after" => after.map(ball_json),
            });
        }
    }

    /// `dropped`: engine counters `(drained, escaped)` of this tick.
    fn after_tick(&mut self, sim: &Simulation, dropped: (u32, u32)) {
        let tick = sim.tick();
        let before = std::mem::take(&mut self.before);
        let after = self.balls(sim);
        let t = &mut *self.t;
        t.ticks += 1;
        t.ball_ticks += after.len() as u64;
        t.max_balls = t.max_balls.max(after.len());
        t.ticks_with_3_balls += u64::from(after.len() >= 3);
        t.drained += u64::from(dropped.0);
        t.escapes_engine += u64::from(dropped.1);
        let solves = sim.solver().body_solves_last_step();
        let most = solves.iter().copied().max().unwrap_or(0);
        t.body_solves_max = t.body_solves_max.max(most);
        t.body_solve_cap_ticks += u64::from(most >= BODY_SOLVE_CAP);
        let (events, saturated) = sim.solver().assembly_events_last_step();
        t.assembly_events_max = t.assembly_events_max.max(events);
        t.assembly_saturated_ticks += u64::from(saturated);
        let mut mech_hits = Vec::new();
        for s in sim.strikes() {
            let what = match s.mech {
                Some(kind) => {
                    mech_hits.push(s.x);
                    format!("mech {kind:?}")
                }
                None => format!("surface or ball {:?}", s.material),
            };
            *t.strikes.entry(what).or_default() += 1;
        }

        let gone: Vec<_> = before
            .iter()
            .filter(|b| !after.iter().any(|a| a.handle == b.handle))
            .collect();
        self.t.unaccounted_removals +=
            (gone.len() as u64).abs_diff(u64::from(dropped.0) + u64::from(dropped.1));
        if dropped.1 > 0 {
            self.failures.escape.get_or_insert(tick);
            for b in &gone {
                self.incident("engine escape", tick, &b.state, None);
            }
        }

        for a in &after {
            let s = &a.state;
            self.t.layer_ticks[usize::from(s.layer.min(7))] += 1;
            let prior = before.iter().find(|b| b.handle == a.handle);
            if !finite(s) {
                self.t.non_finite += 1;
                self.failures.non_finite.get_or_insert(tick);
                self.incident("non-finite", tick, &prior.unwrap_or(a).state, Some(s));
                continue;
            }
            self.t.max_speed = self.t.max_speed.max(length(s.velocity_m_s));
            let field = &self.table.layout.playfield;
            let hi = [field.width, field.length, self.table.glass_mm];
            if (0..3).any(|i| !(0. ..=hi[i]).contains(&(s.position_m[i] * 1e3))) {
                self.t.escapes_independent += 1;
                self.failures.escape.get_or_insert(tick);
                self.incident("outside the box", tick, &prior.unwrap_or(a).state, Some(s));
            }
            let Some(prior) = prior else { continue };
            self.layers(sim, prior, a);
            self.penetration(sim, prior, a);
            let near = |b: &Ball| b.near_flipper;
            let hit = mech_hits.contains(&s.position_m[0]);
            let flags = (near(prior) || near(a), hit);
            self.energy(sim, prior, a, &after, flags);
        }
        self.strokes(sim, &after);
        self.before = after;
    }

    fn layers(&mut self, sim: &Simulation, prior: &Ball, a: &Ball) {
        let (p, s) = (&prior.state, &a.state);
        let tick = sim.tick();
        if p.layer != s.layer {
            let mm = |b: &BallState| b.position_m.map(|x| x * 1e3);
            let holds = |z: &pin_core::schema::table::AabbDef, q: [f32; 3]| {
                (0..3).all(|i| (z.min[i]..=z.max[i]).contains(&q[i]))
            };
            let zone = self.table.manifest.layer_transitions.iter().find(|z| {
                z.from_layer == p.layer && z.to_layer == s.layer && holds(&z.zone, mm(s))
            });
            let name = match zone {
                Some(z) => z.id.clone(),
                None if prior.in_vuk || a.in_vuk => "vuk".into(),
                None => format!("generated {}->{}", p.layer, s.layer),
            };
            *self.t.transitions.entry(name).or_default() += 1;
        }
        let carried = prior.in_vuk || a.in_vuk;
        let step = sub(s.position_m, p.position_m);
        if carried || p.layer != s.layer || length(step) >= f64::from(2. * R) {
            self.t.crossing_untested += 1;
        } else {
            // The centre keeps a radius from every surface it bounces off,
            // so within a diameter of travel the chord between the ends of
            // the tick meets a surface only if the ball went through it.
            let hit = sim.static_world().cast_sphere(
                p.position_m.into(),
                0.,
                step.into(),
                1.,
                1 << s.layer,
            );
            if hit.is_some() {
                self.t.layer_errors += 1;
                self.failures.layer.get_or_insert(tick);
                self.incident("crossed a static surface", tick, p, Some(s));
            }
        }
        // Guides are not in the static world. The centre also stays a radius
        // off them, so a chord over their line went through the wall.
        if !carried
            && p.layer == s.layer
            && let Some(id) = self
                .table
                .guide_crossed(p.position_m, s.position_m, s.layer)
        {
            self.t.layer_errors += 1;
            self.failures.layer.get_or_insert(tick);
            self.incident(&format!("crossed guide {id}"), tick, p, Some(s));
        }
        let [x, y, z] = s.position_m.map(|v| v * 1e3);
        let below = self
            .table
            .floors()
            .any(|d| d.layer == s.layer && z < d.z && inside(&d.outline, [x, y]));
        if below && !carried {
            self.t.layer_errors += 1;
            self.failures.layer.get_or_insert(tick);
            self.incident("below its deck", tick, p, Some(s));
        }
    }

    fn penetration(&mut self, sim: &Simulation, prior: &Ball, a: &Ball) {
        if prior.in_vuk || a.in_vuk {
            self.t.penetration_untested += 1;
            return;
        }
        let mut contacts = arrayvec::ArrayVec::new();
        let s = &a.state;
        sim.static_world()
            .sphere_contacts(s.position_m.into(), R, 1 << s.layer, &mut contacts);
        for c in &contacts {
            let depth = f64::from(c.depth) * 1e3;
            if depth > self.t.penetration {
                self.t.penetration = depth;
                self.t.penetration_at = obj! {
                    "trial" => self.trial.name.as_str(),
                    "speed_m_s" => self.trial.speed,
                    "tick" => sim.tick(),
                    "collider" => c.collider.index(),
                    "material" => format!("{:?}", sim.solver().collider_material(c.collider)),
                    "normal" => c.normal.to_array(),
                    "ball" => ball_json(s),
                };
            }
        }
    }

    fn energy(
        &mut self,
        sim: &Simulation,
        prior: &Ball,
        a: &Ball,
        balls: &[Ball],
        (bat, mech_hit): (bool, bool),
    ) {
        let (p, s) = (&prior.state, &a.state);
        let profile = &sim.solver().profiles()[usize::from(s.profile.0)];
        let gain = &mut self.t.energy[usize::from(profile.magnus_coeff != 0.)];
        // A ball travels at most this far in the tick, plus 2 mm.
        let reach = R_MM + 2. + (length(p.velocity_m_s).max(length(s.velocity_m_s)) as f32);
        let moved = |b: &Ball| length(b.state.velocity_m_s) as f32;
        let reason = if prior.in_vuk || a.in_vuk {
            Some("carried by a VUK")
        } else if bat {
            Some("near an energised or moving flipper")
        } else if mech_hit
            || self.table.manifest.mechs.iter().any(|m| {
                plan_distance_mm(s, m.position.unwrap_or_default()) < mech_reach_mm(m) + reach
            })
        {
            Some("near a mech")
        } else if prior.magnetised || a.magnetised {
            Some("magnetised or in a powered magnet's range")
        } else if balls.iter().any(|o| {
            o.handle != a.handle
                && length(sub(o.state.position_m, s.position_m)) as f32 * 1e3
                    < reach + R_MM + moved(o)
        }) {
            Some("near another ball")
        } else {
            None
        };
        if let Some(reason) = reason {
            *gain.excluded.entry(reason).or_default() += 1;
            return;
        }
        gain.qualifying += 1;
        let e = |b: &BallState| {
            energy(
                b.position_m,
                b.velocity_m_s,
                b.angular_velocity_rad_s,
                R,
                self.gravity,
            )
        };
        let de = e(s) - e(p);
        if de > ENERGY_NOISE {
            gain.above_noise += 1;
            gain.sum_above_noise += de;
        }
        if de > gain.worst {
            gain.worst = de;
            gain.worst_at = obj! {
                "trial" => self.trial.name.as_str(),
                "speed_m_s" => self.trial.speed,
                "tick" => sim.tick(),
                "before" => ball_json(p),
                "after" => ball_json(s),
            };
        }
    }

    fn strokes(&mut self, sim: &Simulation, balls: &[Ball]) {
        let bats = sim.flipper_set();
        for (i, f) in self.table.manifest.flippers.iter().enumerate() {
            let id = sim.ids().flipper(&f.id).unwrap();
            let angle = bats.relative_angle_rad(id).abs().to_degrees();
            let was = std::mem::replace(&mut self.angles[i], angle);
            let rested = if was <= 0.1 { self.rested[i] + 1 } else { 0 };
            self.rested[i] = rested;
            let held = std::mem::replace(&mut self.driven[i], bats.is_energised(id));
            if !self.driven[i] {
                self.t.strokes.extend(self.open[i].take());
                continue;
            }
            // Only a press at rest starts a stroke: a bat caught on its way
            // back, or bouncing on its rest stop, does not count.
            if self.open[i].is_none() && (held || was > 0.1 || self.rested[i] < 10) {
                continue;
            }
            let tick = sim.tick();
            let stroke = self.open[i].get_or_insert(Stroke {
                flipper: i,
                start_tick: tick - 1,
                eos_ms: None,
                stroke_ms: None,
                peak_rad_s: 0.,
                loaded: false,
            });
            stroke.peak_rad_s = stroke
                .peak_rad_s
                .max(f64::from(bats.angular_velocity(id).abs()));
            let reach = bat_reach_mm(f) + R_MM + 15.;
            stroke.loaded |= stroke.stroke_ms.is_none()
                && balls
                    .iter()
                    .any(|b| plan_distance_mm(&b.state, f.base_position) < reach);
            // Linear within the tick that passes the angle.
            let start = stroke.start_tick;
            let passed = |to: f32| {
                (angle >= to).then(|| {
                    (tick - 1 - start) as f64 + f64::from(((to - was) / (angle - was)).max(0.))
                })
            };
            let sweep = f.sweep_angle_deg.abs();
            if stroke.eos_ms.is_none() {
                stroke.eos_ms = passed(sweep * f.eos_angle_fraction);
            }
            if stroke.stroke_ms.is_none() {
                stroke.stroke_ms = passed(sweep - 0.1);
            }
        }
    }
}

/// Runs `trial` on a fresh load of `table`. `frame_ms`: record a render
/// frame at every multiple of 1/60 s.
pub fn run(table: &Table, trial: &Trial, seed: u64, t: &mut Totals, record: bool) -> Outcome {
    let mut sim = table.load(seed);
    let flippers = table.manifest.flippers.len();
    let gravity = sim.solver().config().gravity.to_array();
    let mut watch = Observer {
        table,
        trial,
        t,
        failures: Failures::default(),
        gravity,
        before: Vec::new(),
        open: vec![None; flippers],
        angles: vec![0.; flippers],
        driven: vec![false; flippers],
        rested: vec![10; flippers],
    };
    let mut snap = *sim.snapshot();
    let mut hash = Fold::NEW;
    let mut inputs = Vec::new();
    let mut events = trial.events.iter().peekable();
    let mut trace = Vec::new();
    let mut first = None;
    let mut added = 0;
    let mut frames = Vec::new();
    let mut commands = Vec::new();
    let mut scenario_min: Option<usize> = None;
    for tick in 1..=trial.ticks {
        let mut placed = Vec::new();
        let mut place = |sim: &mut Simulation, s: &Spawn| {
            let h = sim
                .spawn_ball_on_layer(s.profile, s.layer, s.at.map(|x| x * 1e-3), s.velocity)
                .unwrap();
            if s.rolling {
                let mut b = sim.ball(h).unwrap();
                let [vx, vy, _] = s.velocity;
                b.angular_velocity_rad_s = [-vy / R, vx / R, 0.];
                assert!(sim.set_ball_state(h, &b));
            }
            first.get_or_insert(h);
            placed.push((h, sim.ball(h).unwrap().position_m, length(s.velocity)));
        };
        for s in trial.spawns.iter().filter(|s| s.tick == tick) {
            place(&mut sim, s);
        }
        if tick % 250 == 0
            && trial.spawns.first().is_some_and(|s| tick > s.tick)
            && sim.balls_in_play() < trial.keep_balls
        {
            // The next listed spot that is clear of every ball.
            let clear = |s: &&Spawn| {
                sim.ball_handles().iter().all(|h| {
                    let p = sim.ball(*h).unwrap().position_m;
                    length(sub(p, s.at.map(|x| x * 1e-3))) > f64::from(3. * R)
                })
            };
            let n = trial.spawns.len();
            let next = (added..added + n)
                .map(|i| &trial.spawns[i % n])
                .find(clear)
                .cloned();
            if let Some(s) = next {
                place(&mut sim, &s);
            }
            added += 1;
        }
        inputs.clear();
        while let Some(&&(at, input, down)) = events.peek()
            && at <= tick
        {
            inputs.push(InputEvent::button(at * TICK_NS, input, down));
            events.next();
        }
        watch.before = watch.balls(&sim);
        let c0 = sim.counters();
        sim.step_1ms(tick, &inputs, &mut snap);
        let c1 = sim.counters();
        watch.after_tick(
            &sim,
            (
                c1.balls_drained - c0.balls_drained,
                c1.balls_escaped - c0.balls_escaped,
            ),
        );
        // A spawn inside a solid would be pushed out and read as a fault.
        for (h, from, speed) in placed {
            let moved = sim.ball(h).map_or(0., |b| length(sub(b.position_m, from)));
            assert!(
                moved <= speed * 1e-3 + 2e-4,
                "{}: the ball placed at {from:?} jumped {moved} m",
                trial.name
            );
        }
        if let Some(h) = first {
            trace.push(sim.ball(h));
        }
        if tick >= 1000 {
            let n = sim.balls_in_play();
            scenario_min = Some(scenario_min.map_or(n, |m| m.min(n)));
        }
        if tick.is_multiple_of(50) || tick == trial.ticks {
            hash.add(sim.state_hash());
        }
        if record {
            for &(player, score) in sim.score_reports() {
                commands.push((DisplayCommand::Score { player, score }, tick));
            }
            for &(key, value) in &sim.last_commands().persist_writes {
                commands.push((DisplayCommand::Persist { key, value }, tick));
            }
            for &id in sim.display_scenes() {
                commands.push((DisplayCommand::SceneAt { id, tick }, tick));
            }
            if tick * 60 / 1000 != (tick - 1) * 60 / 1000 {
                frames.push(Frame {
                    snap,
                    commands: std::mem::take(&mut commands),
                });
            }
        }
    }
    let Observer { failures, open, .. } = watch;
    t.strokes.extend(open.into_iter().flatten());
    if let Some(n) = scenario_min {
        t.min_balls = Some(t.min_balls.map_or(n, |m| m.min(n)));
    }
    t.solver_steps += sim.solver().step_count();
    let c = sim.counters();
    for (k, n) in [
        ("ball_events_dropped", c.ball_events_dropped),
        ("switch_edges_dropped", c.edges_dropped),
        ("haptics_dropped", c.haptics_dropped),
        ("inputs_dropped", c.inputs_dropped),
        ("script_spawns_failed", c.spawns_failed),
        ("captive_balls_unpublished", c.captive_balls_unpublished),
        ("script_queue_overflows", sim.script_queue_overflows()),
    ] {
        *t.drops.entry(k).or_default() += u64::from(n);
    }
    t.script_faulted_trials += u64::from(sim.script_faulted());
    for s in &table.manifest.switches {
        if let Some(n) = sim.switch_hits(&s.id).filter(|n| *n > 0) {
            *t.switch_hits.entry(s.id.clone()).or_default() += u64::from(n);
        }
    }
    Outcome {
        hash: hash.0,
        failures,
        trace,
        frames,
    }
}

fn counts<K: ToString>(m: &BTreeMap<K, u64>) -> Json {
    Json::Obj(
        m.iter()
            .map(|(k, v)| (k.to_string(), Json::from(*v)))
            .collect(),
    )
}

impl Totals {
    pub fn json(&self) -> Json {
        let energy = |g: &EnergyGain| {
            obj! {
                "qualifying_ball_ticks" => g.qualifying,
                "excluded_ball_ticks" => counts(&g.excluded),
                "largest_gain_j_per_kg" => if g.qualifying > 0 {
                    g.worst.into()
                } else {
                    unavailable("no tick qualified")
                },
                "largest_gain_at" => g.worst_at.clone(),
                "ticks_above_noise" => g.above_noise,
                "sum_above_noise_j_per_kg" => g.sum_above_noise,
                "noise_threshold_j_per_kg" => ENERGY_NOISE,
            }
        };
        obj! {
            "fixed_steps" => self.ticks,
            "solver_steps" => self.solver_steps,
            "ball_ticks" => self.ball_ticks,
            "balls_min_after_1s" => self.min_balls,
            "balls_max" => self.max_balls,
            "ticks_with_3_balls" => self.ticks_with_3_balls,
            "max_speed_m_s" => self.max_speed,
            "escapes_engine" => self.escapes_engine,
            "escapes_independent" => self.escapes_independent,
            "balls_drained" => self.drained,
            "unaccounted_removals" => self.unaccounted_removals,
            "non_finite_states" => self.non_finite,
            "layer_errors" => self.layer_errors,
            "crossing_untested_ball_ticks" => self.crossing_untested,
            "incidents" => self.incidents.clone(),
            "max_penetration_mm" => self.penetration,
            "max_penetration_at" => self.penetration_at.clone(),
            "penetration_untested_ball_ticks" => self.penetration_untested,
            "passive_energy" => energy(&self.energy[0]),
            "passive_energy_uv_globall" => energy(&self.energy[1]),
            "solver_limits" => obj! {
                "body_solves_max" => self.body_solves_max,
                "body_solve_cap" => BODY_SOLVE_CAP,
                "body_solve_cap_ticks" => self.body_solve_cap_ticks,
                "assembly_events_max" => self.assembly_events_max,
                "assembly_saturated_ticks" => self.assembly_saturated_ticks,
                "drops" => counts(&self.drops),
                "script_faulted_trials" => self.script_faulted_trials,
                "impulse_clamps" => unavailable(
                    "the solver has no impulse clamp, so there is no counter"),
            },
            "strikes" => counts(&self.strikes),
            "layer_transitions" => counts(&self.transitions),
            "switch_hits" => counts(&self.switch_hits),
            "ball_ticks_per_layer" => self.layer_ticks,
        }
    }
}
