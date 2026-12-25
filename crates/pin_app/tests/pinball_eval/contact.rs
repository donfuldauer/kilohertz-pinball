//! Isolated restitution drops (#648 req 4, validity rule a).
//!
//! Targets come from the loaded solver, not from the layout: sphere casts
//! over the whole table find the static colliders, whose material the solver
//! reports, and the manifest's straight guide splines give the steel rails.
//! A target counts once one ball of every profile, at every speed, makes
//! exactly one impact there with the expected material.
use crate::SEED;
use crate::json::{Json, obj};
use crate::scenarios::PROFILES;
use crate::session::{Spawn, Totals, Trial, run};
use crate::stats::{dot, restitution};
use crate::tables::{R_MM, Table};
use pin_core::Material;
use pin_core::profiles::builtin_profile;
use pin_core::schema::table::SplineKind;
use pin_sim::Simulation;
use std::collections::BTreeMap;

/// Impact speeds, m/s. Restitution fades out below 0.1 m/s.
pub const SPEEDS: [f32; 3] = [0.5, 1.5, 4.];
/// Free flight before the contact, s: half a tick.
const LEAD: f32 = 0.0005;
/// The solver's friction for a pair that is not in the table
/// (`FALLBACK_FRICTION` in `pin_physics/src/ball/solver.rs`, private).
const FALLBACK_FRICTION: f64 = 0.2;
const TRIES: usize = 400;

/// Contact point of the surface (mm) and its unit normal toward the ball.
#[derive(Clone, Copy, Debug)]
struct Target {
    layer: u8,
    point: [f32; 3],
    normal: [f32; 3],
}

impl Target {
    fn spawn(&self, profile: &'static str, speed: f32) -> Spawn {
        let off = R_MM + speed * LEAD * 1e3;
        Spawn {
            tick: 5,
            profile,
            layer: self.layer,
            at: std::array::from_fn(|i| self.point[i] + self.normal[i] * off),
            velocity: self.normal.map(|n| -n * speed),
            rolling: false,
        }
    }
}

fn overlaps(sim: &Simulation, centre_mm: [f32; 3], layer: u8) -> bool {
    let mut out = arrayvec::ArrayVec::new();
    let c = centre_mm.map(|x| x * 1e-3);
    sim.static_world()
        .sphere_contacts(c.into(), R_MM * 1e-3, 1 << layer, &mut out);
    !out.is_empty()
}

/// Surface class and material name of a target.
type Key = (&'static str, String);

fn candidates(table: &Table, sim: &Simulation) -> BTreeMap<Key, Vec<Target>> {
    let mut found: BTreeMap<Key, Vec<Target>> = BTreeMap::new();
    let field = &table.layout.playfield;
    let grid = |to: f32| (1..).map(|i| i as f32 * 11.).take_while(move |x| *x < to);
    let d = std::f32::consts::FRAC_1_SQRT_2;
    let level = [
        [1., 0., 0.],
        [-1., 0., 0.],
        [0., 1., 0.],
        [0., -1., 0.],
        [d, d, 0.],
        [d, -d, 0.],
        [-d, d, 0.],
        [-d, -d, 0.],
    ];
    for layer in 0..3u8 {
        // Heights of a ball centre clear of the floors: 21 mm above the main
        // floor and each deck for walls, higher for drops and lifts.
        let mut casts = Vec::new();
        for floor in std::iter::once(0.).chain(table.floors().map(|f| f.z)) {
            casts.extend(level.map(|dir| (floor + 21., dir)));
            casts.push((floor + 25., [0., 0., -1.]));
        }
        casts.push((table.glass_mm - 25., [0., 0., 1.]));
        for y in grid(field.length) {
            for x in grid(field.width) {
                for &(z, dir) in &casts {
                    let c = [x, y, z];
                    if overlaps(sim, c, layer) {
                        continue;
                    }
                    let v = dir.map(|k: f32| k * 0.040);
                    let Some(hit) = sim.static_world().cast_sphere(
                        c.map(|k| k * 1e-3).into(),
                        R_MM * 1e-3,
                        v.into(),
                        1.,
                        1 << layer,
                    ) else {
                        continue;
                    };
                    let normal = hit.normal.to_array();
                    let point = hit.point.to_array().map(|k| k * 1e3);
                    let class = if normal[2] > 0.9999 {
                        "floor"
                    } else if normal[2] < -0.9999 {
                        if (point[2] - table.glass_mm).abs() < 0.01 {
                            "glass"
                        } else {
                            "underside"
                        }
                    } else if normal[2].abs() < 1e-4 {
                        "wall"
                    } else {
                        continue;
                    };
                    let material = sim.solver().collider_material(hit.collider);
                    let list = found.entry((class, format!("{material:?}"))).or_default();
                    list.push(Target {
                        layer,
                        point,
                        normal,
                    });
                }
            }
        }
    }
    // Guides that run straight in plan stand as vertical walls, so their
    // normal is known. The static world does not hold them.
    let guides = table
        .manifest
        .splines
        .iter()
        .filter(|s| s.kind == SplineKind::Guide)
        .enumerate();
    for (index, s) in guides {
        let material = format!("{:?}", sim.solver().guide_material(index));
        for w in s.points.windows(2) {
            let (a, b, end) = (w[0], w[1], s.points[s.points.len() - 1]);
            let first = s.points[0];
            let (ux, uy) = (end[0] - first[0], end[1] - first[1]);
            let len = ux.hypot(uy);
            let straight = s
                .points
                .iter()
                .all(|p| ((p[0] - first[0]) * uy - (p[1] - first[1]) * ux).abs() < 0.01 * len);
            if !straight {
                continue;
            }
            for side in [1., -1.] {
                let n = [-uy / len * side, ux / len * side, 0.];
                found
                    .entry(("guide", material.clone()))
                    .or_default()
                    .push(Target {
                        layer: s.layer,
                        point: [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2., a[2].max(b[2]) + 21.],
                        normal: n,
                    });
            }
        }
    }
    found
}

/// The solver's own approach speed of the single impact, or why the target
/// is not usable.
fn probe(
    sim: &mut Simulation,
    t: &Target,
    material: &str,
    profile: &'static str,
    speed: f32,
) -> Result<f32, String> {
    let s = t.spawn(profile, speed);
    if overlaps(sim, s.at, s.layer) {
        return Err("no room for the ball".into());
    }
    // A ball beside a ramp but on its layer has no floor and would fall out
    // of the table, which says nothing about the surface.
    let under = sim.static_world().cast_sphere(
        s.at.map(|x| x * 1e-3).into(),
        R_MM * 1e-3,
        [0., 0., -0.2].into(),
        1.,
        1 << s.layer,
    );
    if under.is_none() {
        return Err("no floor below on the layer".into());
    }
    let h = sim
        .spawn_ball_on_layer(profile, s.layer, s.at.map(|x| x * 1e-3), s.velocity)
        .unwrap();
    sim.advance(1);
    let hits: Vec<_> = sim.strikes().collect();
    let after = sim.ball(h);
    sim.remove_ball(h);
    let Some(after) = after else {
        return Err("the ball was removed".into());
    };
    let [hit] = hits[..] else {
        return Err(format!("{} impacts in the tick", hits.len()));
    };
    if hit.mech.is_some() || format!("{:?}", hit.material) != material {
        return Err(format!("struck {:?} {:?}", hit.mech, hit.material));
    }
    // A clean hit leaves along the normal, apart from a tick of gravity.
    let v = after.velocity_m_s;
    let vn = dot(v, t.normal);
    let side: f64 = dot(v, v) - vn * vn;
    if vn <= 0. || side.max(0.).sqrt() > 0.02 || (hit.speed - speed).abs() > 0.02 {
        return Err("not a clean normal impact".into());
    }
    Ok(hit.speed)
}

fn pair(table: &Table, ball: Material, surface: &str, fallback: f32) -> (Json, Json, f64) {
    let surface = Material::ALL
        .into_iter()
        .find(|m| format!("{m:?}") == surface)
        .unwrap();
    match table
        .manifest
        .contact_defaults()
        .material_pair(ball, surface)
    {
        Some(p) => (
            obj! { "restitution" => p.restitution, "friction" => p.friction },
            Json::Null,
            p.restitution.into(),
        ),
        None => (
            "no pair: profile fallback".into(),
            obj! { "restitution" => fallback, "friction" => FALLBACK_FRICTION },
            fallback.into(),
        ),
    }
}

/// The table of measured and expected restitution, and the drop trials with
/// their hashes.
pub fn measure(table: &Table, totals: &mut Totals) -> (Json, Vec<(String, u64)>) {
    let mut sim = table.load(SEED);
    let gravity = sim.solver().config().gravity.to_array();
    let mut rows = Vec::new();
    let mut unreachable = Vec::new();
    let mut trials = Vec::new();
    for ((class, material), targets) in candidates(table, &sim) {
        let mut reason = String::from("no candidate");
        // Spread the tries over the whole list.
        let stride = targets.len().div_ceil(TRIES);
        let usable = targets.iter().step_by(stride).find_map(|t| {
            let mut approach = Vec::new();
            for profile in PROFILES {
                for speed in SPEEDS {
                    match probe(&mut sim, t, &material, profile, speed) {
                        Ok(v) => approach.push(v),
                        Err(e) => {
                            reason = e;
                            return None;
                        }
                    }
                }
            }
            Some((*t, approach))
        });
        let Some((target, approach)) = usable else {
            unreachable.push(obj! {
                "surface" => class,
                "material" => material,
                "value" => Json::Null,
                "reason" => format!(
                    "none of {} candidate spots gave one clean impact, last: {reason}",
                    targets.len().div_ceil(stride)
                ),
            });
            continue;
        };
        let mut approach = approach.into_iter();
        for name in PROFILES {
            let profile = builtin_profile(name).unwrap();
            let (expected, fallback, value) =
                pair(table, profile.material, &material, profile.restitution);
            for speed in SPEEDS {
                let spawn = target.spawn(name, speed);
                let trial = Trial {
                    name: format!("{class} {material}, {name} at {speed} m/s"),
                    speed: None,
                    ticks: 300,
                    spawns: vec![spawn.clone()],
                    events: Vec::new(),
                    keep_balls: 0,
                };
                let o = run(table, &trial, SEED, totals, false);
                let e = o.trace[0].map(|after| {
                    restitution(
                        spawn.velocity,
                        after.velocity_m_s,
                        target.normal,
                        gravity,
                        LEAD.into(),
                    )
                });
                let approach = approach.next().unwrap();
                let after = o.trace[0].map(|b| dot(b.velocity_m_s, target.normal));
                rows.push(obj! {
                    "surface" => class,
                    "material" => material.as_str(),
                    "layer" => target.layer,
                    "point_mm" => target.point,
                    "normal" => target.normal,
                    "profile" => name,
                    "impact_speed_m_s" => speed,
                    "solver_approach_speed_m_s" => approach,
                    "measured" => e,
                    "exit_over_solver_approach" => after.map(|v| v / f64::from(approach)),
                    "expected" => expected.clone(),
                    "fallback" => fallback.clone(),
                    "deviation" => e.map(|e| e - value),
                });
                trials.push((trial.name, o.hash));
            }
        }
    }
    for s in &table.manifest.splines {
        if s.kind == SplineKind::Wireform {
            unreachable.push(obj! {
                "surface" => format!("wireform {}", s.id),
                "material" => format!("{:?}", sim.solver().wireform_material(0)),
                "value" => Json::Null,
                "reason" => "a ball always meets both rails at once, so the impact has no \
                             single normal; the steel guide rows use the same material pair",
            });
        }
    }
    let json = obj! { "rows" => rows, "not_measured" => unreachable };
    (json, trials)
}
