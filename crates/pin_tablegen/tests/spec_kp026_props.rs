//! Properties (SPEC §7.4 REQ-VIS-001 / REQ-VIS-004, issue #107 brief
//! requirement 9; R3, R11), Independent Tester, black box, `proptest` with
//! fixed seeds and bounded cases:
//!
//! * random valid wireform splines (2 to 30 points 15 to 40 mm apart,
//!   gauge 14 to 40 mm, rolled up to ±30°, no rail bend tighter than
//!   20 mm, tube radius and sides from a bound part) and random plastic
//!   placements (every plate shape, any rotation, z 0 to 100 mm) give
//!   finite positions and unit normals, in-range indices, at most 3000
//!   vertices per owner part, contract names and extras, deterministic
//!   output; the tubes pass checks i-iii and the plates lie in their
//!   rotated slab `[z, z + thickness]`;
//! * hostile values (NaN, infinity, negative or zero, 1e9-sized
//!   dimensions, 1025-point outlines, 70 tube sides, duplicated or 2-point
//!   splines, NaN lamp positions) give a generator error or are skipped,
//!   never a panic or a non-finite drawing;
//! * bounded random bytes fed as `table.toml` `[[parts]]` sections and as
//!   the playfield glb to `validate_visuals` / `validate_bundle` never
//!   panic.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_core::schema::parts::{PartDef, PartKind, Shape, StyleFields};
use pin_core::schema::table::{LampDef, LampKind, LampResponse, SplineDef, SplineKind};
use pin_core::schema::{LayoutManifest, TableManifest};
use pin_tablegen::layout::{GeneratedTable, generate};
use pin_tablegen::parts::{validate_bundle, validate_visuals};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn runner(cases: u32, seed: u64) -> TestRunner {
    TestRunner::new(Config {
        cases,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    })
}

/// The fixture layout without its ramps.
fn bare_layout() -> LayoutManifest {
    let mut l = layout();
    l.ramps.clear();
    l
}

/// The fixture table with `splines` and `parts` only.
fn table_with(splines: Vec<SplineDef>, parts: Vec<PartDef>) -> TableManifest {
    let mut t = base_table();
    t.splines = splines;
    t.parts = parts;
    t
}

/// The generic per-owner checks of every kit III node of `g`: mesh
/// sanity, contract extras, at most 3000 vertices per owner, names.
fn kit3_problems(g: &GeneratedTable, layout: &LayoutManifest) -> Vec<String> {
    let scene = scene_of(&g.glb, "prop");
    let raw = raw_nodes(&g.glb);
    let mut bad = Vec::new();
    let mut per_owner: BTreeMap<String, usize> = BTreeMap::new();
    for m in &scene.meshes {
        let Some((group, _)) = kit3_class(&m.name, &g.table) else {
            continue;
        };
        let owner = kit3_owner(&m.name);
        *per_owner.entry(owner.clone()).or_default() += m.positions.len();
        let layer = match group {
            Group::Wire => g
                .table
                .splines
                .iter()
                .find(|s| s.id == owner)
                .map_or(255, |s| s.layer),
            _ => 0,
        };
        bad.extend(node_contract(&scene, &raw, &m.name, &owner, layer));
        if group == Group::Wire {
            let ramp = wire_style(layout, &g.table, &owner).ramp.is_some();
            if !allowed_wire_name(&m.name, &owner, ramp) {
                bad.push(format!("`{}` is not a contract name", m.name));
            }
        }
    }
    for (o, n) in per_owner {
        if n > MAX_OWNER_VERTICES {
            bad.push(format!(
                "owner `{o}` has {n} vertices (at most {MAX_OWNER_VERTICES})"
            ));
        }
    }
    bad
}

// ------------------------------------------------------------------ wireforms

#[derive(Clone, Debug)]
struct WireCase {
    n: usize,
    start: [f32; 3],
    heading: f32,
    turns: Vec<f32>,
    step: f32,
    climb: f32,
    gauge: f32,
    roll: Option<Vec<f32>>,
    radius: Option<f32>,
    sides: Option<u32>,
}

fn wire_case() -> impl Strategy<Value = WireCase> {
    (2usize..=30)
        .prop_flat_map(|n| {
            (
                Just(n),
                (120.0f32..380.0, 250.0f32..400.0, 0.0f32..40.0),
                60.0f32..120.0,
                proptest::collection::vec(-15.0f32..15.0, n),
                15.0f32..40.0,
                0.0f32..2.0,
                14.0f32..=40.0,
                proptest::option::of(proptest::collection::vec(-8.0f32..8.0, n)),
                proptest::option::of(0.5f32..3.0),
                proptest::option::of(3u32..=12),
            )
        })
        .prop_map(
            |(n, s, heading, turns, step, climb, gauge, roll, radius, sides)| {
                // Roll as a walk of steps of at most 8 degrees, within ±30.
                let roll = roll.map(|d| {
                    let mut r = 0.0f32;
                    d.iter()
                        .map(|x| {
                            r = (r + x).clamp(-30.0, 30.0);
                            r
                        })
                        .collect()
                });
                WireCase {
                    n,
                    start: [s.0, s.1, s.2],
                    heading,
                    turns,
                    step,
                    climb,
                    gauge,
                    roll,
                    radius,
                    sides,
                }
            },
        )
}

fn wire_def(c: &WireCase) -> SplineDef {
    let mut p = c.start;
    let mut h = c.heading;
    let mut points = Vec::with_capacity(c.n);
    for k in 0..c.n {
        points.push(p);
        h += c.turns[k];
        let a = h.to_radians();
        p = [
            p[0] + c.step * libm::cosf(a),
            p[1] + c.step * libm::sinf(a),
            p[2] + c.climb,
        ];
    }
    SplineDef {
        id: "prop_wire".into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge: Some(c.gauge),
        points,
        roll_deg: c.roll.clone(),
    }
}

fn wire_part(radius: Option<f32>, sides: Option<u32>) -> PartDef {
    PartDef {
        id: "prop_wire_style".into(),
        kind: PartKind::Wireform,
        style: None,
        bind: Some("splines:prop_wire".into()),
        position: None,
        rotation_deg: [0.0; 3],
        material: None,
        overrides: Some(StyleFields {
            tube_radius: radius,
            tube_sides: sides,
            ..StyleFields::default()
        }),
    }
}

/// REQ-VIS-001 (brief requirement 9): random valid wireforms: generation
/// succeeds (or refuses an over-budget tube with an error naming the
/// spline), the drawing is sane, within budget, named by the contract,
/// deterministic, and its tubes pass checks i-iii.
#[test]
fn req_vis_001_prop_random_wireforms_are_sane_and_on_the_rails() {
    let l = bare_layout();
    runner(32, 0x1070_0001)
        .run(&wire_case(), |c| {
            let def = wire_def(&c);
            // A valid wire: no rail bends tighter than 20 mm (1.5 ball
            // radii; DECISIONS "#107 tester — Tube oracle readings").
            let s = rail_samples(&physics_wireform(&def).unwrap());
            prop_assume!(min_rail_radius(&s) >= 20.0);
            let parts = if c.radius.is_some() || c.sides.is_some() {
                vec![wire_part(c.radius, c.sides)]
            } else {
                Vec::new()
            };
            let t = table_with(vec![def.clone()], parts);
            let g = match generate(&l, &t) {
                Ok(g) => g,
                Err(e) => {
                    prop_assert!(
                        e.element.contains("splines[0]") || e.message.contains("prop_wire"),
                        "a valid wireform may only be refused naming the spline: {e}"
                    );
                    return Ok(());
                }
            };
            let bad = kit3_problems(&g, &l);
            prop_assert!(bad.is_empty(), "{}", bad.join("\n"));
            let again = generate(&l, &t).unwrap();
            prop_assert!(
                g.glb == again.glb && g.table_toml == again.table_toml,
                "not deterministic"
            );
            let scene = scene_of(&g.glb, "prop_wire");
            let radius = c.radius.map_or(WIRE_RADIUS_MM, f64::from);
            let r = tube_check(
                "prop_wire",
                &node_vertices(&scene, "visual:prop_wire"),
                &node_tris(&scene, "visual:prop_wire"),
                &s,
                radius,
            );
            prop_assert!(
                r.problems.is_empty(),
                "axis {:.3}, out {:.3}, cover {:.3}:\n{}",
                r.worst_axis,
                r.max_out,
                r.worst_cover,
                r.problems.join("\n")
            );
            Ok(())
        })
        .unwrap();
}

// ------------------------------------------------------------------ plastics

fn shape_case() -> impl Strategy<Value = (Shape, Option<Vec<[f32; 2]>>)> {
    prop_oneof![
        Just((Shape::Rectangle, None)),
        Just((Shape::Capsule, None)),
        Just((Shape::Triangle, None)),
        Just((Shape::Arrow, None)),
        (3usize..=12, 5.0f32..80.0).prop_map(|(n, r)| {
            // A convex polygon: n points on a circle of radius r.
            let pts = (0..n)
                .map(|k| {
                    let a = (k as f32) * core::f32::consts::TAU / (n as f32);
                    [r * libm::cosf(a), r * libm::sinf(a)]
                })
                .collect();
            (Shape::Polygon, Some(pts))
        }),
    ]
}

/// Rotation `Rz·Ry·Rx` (row-major), the brief's definition.
fn rotation(deg: [f32; 3]) -> [[f64; 3]; 3] {
    let r = |d: f32| f64::from(d) * core::f64::consts::PI / 180.0;
    let (sx, cx) = (libm::sin(r(deg[0])), libm::cos(r(deg[0])));
    let (sy, cy) = (libm::sin(r(deg[1])), libm::cos(r(deg[1])));
    let (sz, cz) = (libm::sin(r(deg[2])), libm::cos(r(deg[2])));
    [
        [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
        [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
        [-sy, cy * sx, cy * cx],
    ]
}

/// REQ-VIS-001 / REQ-VIS-004 (brief requirement 9): random plastic
/// placements: the node is sane, within budget, named `visual:part:<id>`,
/// deterministic, and every vertex lies in the rotated slab between the
/// bottom face (local z = 0) and the top (local z = thickness), within
/// 0.01 mm; unrotated plates have their bottom at exactly z (1 µm).
#[test]
fn req_vis_001_prop_random_plastics_sit_in_their_rotated_slab() {
    let l = bare_layout();
    let strategy = (
        shape_case(),
        (30.0f32..480.0, 300.0f32..1000.0, 0.0f32..100.0),
        proptest::option::of((-180.0f32..180.0, -180.0f32..180.0, -180.0f32..180.0)),
        (1.0f32..200.0, 1.0f32..200.0, 0.5f32..10.0),
    );
    runner(48, 0x1070_0002)
        .run(&strategy, |((shape, outline), pos, rot, (w, len, thk))| {
            let rot = rot.map_or([0.0; 3], |r| [r.0, r.1, r.2]);
            let p = PartDef {
                id: "prop_plate".into(),
                kind: PartKind::Plastic,
                style: None,
                bind: None,
                position: Some([pos.0, pos.1, pos.2]),
                rotation_deg: rot,
                material: None,
                overrides: Some(StyleFields {
                    shape: Some(shape),
                    outline,
                    width: Some(w),
                    length: Some(len),
                    thickness: Some(thk),
                    ..StyleFields::default()
                }),
            };
            let t = table_with(Vec::new(), vec![p]);
            let g = generate(&l, &t)
                .map_err(|e| TestCaseError::fail(format!("a valid plastic must generate: {e}")))?;
            let bad = kit3_problems(&g, &l);
            prop_assert!(bad.is_empty(), "{}", bad.join("\n"));
            let again = generate(&l, &t).unwrap();
            prop_assert!(g.glb == again.glb, "not deterministic");
            let scene = scene_of(&g.glb, "prop_plate");
            let v = node_vertices(&scene, "visual:part:prop_plate");
            prop_assert!(!v.is_empty(), "no `visual:part:prop_plate`");
            let r = rotation(rot);
            let o = f64v([pos.0, pos.1, pos.2]);
            let mut lo = f64::INFINITY;
            let mut hi = f64::NEG_INFINITY;
            for q in &v {
                let d = sub(*q, o);
                // Local z = third column of R · d (Rᵀ d).
                let z = r[0][2] * d[0] + r[1][2] * d[1] + r[2][2] * d[2];
                lo = pin_core::fmath::min_f64(lo, z);
                hi = pin_core::fmath::max_f64(hi, z);
            }
            let t = f64::from(thk);
            prop_assert!(
                lo.abs() <= 0.01 && (hi - t).abs() <= 0.01,
                "local z {lo:.4}..{hi:.4}, want 0..{t} (rotation {rot:?})"
            );
            if rot == [0.0; 3] {
                let b = Aabb::of(&v);
                prop_assert!(
                    (b.lo[2] - f64::from(pos.2)).abs() <= EXACT_MM,
                    "bottom at {:.6}, want {}",
                    b.lo[2],
                    pos.2
                );
            }
            Ok(())
        })
        .unwrap();
}

// ------------------------------------------------------------------ hostile

/// Runs `generate` on a hostile table, catching a panic; when it succeeds
/// the kit III drawings must still be sane.
fn hostile(tag: &str, l: &LayoutManifest, t: &TableManifest, bad: &mut Vec<String>) {
    match catch_unwind(AssertUnwindSafe(|| generate(l, t))) {
        Err(_) => bad.push(format!("{tag}: generate panicked")),
        Ok(Err(_)) => {}
        Ok(Ok(g)) => {
            for p in kit3_problems(&g, l) {
                bad.push(format!("{tag}: {p}"));
            }
        }
    }
}

fn plate(id: &str, f: StyleFields, pos: [f32; 3], rot: [f32; 3]) -> PartDef {
    PartDef {
        id: id.into(),
        kind: PartKind::Plastic,
        style: None,
        bind: None,
        position: Some(pos),
        rotation_deg: rot,
        material: None,
        overrides: Some(f),
    }
}

/// R11 (brief requirement 9): hostile values never panic and never give a
/// non-finite or over-budget drawing; each returns a generator error or is
/// handled (skipped) as the contract says.
#[test]
fn req_vis_001_hostile_values_error_or_skip_without_panicking() {
    let l = bare_layout();
    let mut bad = Vec::new();
    let nan = f32::NAN;
    let inf = f32::INFINITY;

    // Wireform splines.
    let wire = |points: Vec<[f32; 3]>, gauge: Option<f32>, roll: Option<Vec<f32>>| SplineDef {
        id: "hostile_wire".into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge,
        points,
        roll_deg: roll,
    };
    let straight = vec![
        [100.0, 300.0, 20.0],
        [100.0, 400.0, 25.0],
        [120.0, 500.0, 30.0],
    ];
    let wires: Vec<(&str, SplineDef)> = vec![
        (
            "NaN point",
            wire(
                vec![
                    [100.0, 300.0, 20.0],
                    [nan, 400.0, 25.0],
                    [120.0, 500.0, 30.0],
                ],
                Some(20.0),
                None,
            ),
        ),
        (
            "infinite point",
            wire(
                vec![[100.0, 300.0, 20.0], [100.0, inf, 25.0]],
                Some(20.0),
                None,
            ),
        ),
        ("NaN gauge", wire(straight.clone(), Some(nan), None)),
        ("infinite gauge", wire(straight.clone(), Some(inf), None)),
        ("zero gauge", wire(straight.clone(), Some(0.0), None)),
        ("negative gauge", wire(straight.clone(), Some(-20.0), None)),
        ("1e9 gauge", wire(straight.clone(), Some(1.0e9), None)),
        ("no gauge", wire(straight.clone(), None, None)),
        (
            "NaN roll",
            wire(straight.clone(), Some(20.0), Some(vec![0.0, nan, 0.0])),
        ),
        (
            "roll count",
            wire(straight.clone(), Some(20.0), Some(vec![0.0])),
        ),
        (
            "duplicated points",
            wire(
                vec![
                    [100.0, 300.0, 20.0],
                    [100.0, 300.0, 20.0],
                    [100.0, 400.0, 25.0],
                ],
                Some(20.0),
                None,
            ),
        ),
        (
            "all points equal",
            wire(vec![[100.0, 300.0, 20.0]; 3], Some(20.0), None),
        ),
        (
            "two points",
            wire(
                vec![[100.0, 300.0, 20.0], [100.0, 400.0, 25.0]],
                Some(20.0),
                None,
            ),
        ),
        (
            "one point",
            wire(vec![[100.0, 300.0, 20.0]], Some(20.0), None),
        ),
        ("no points", wire(Vec::new(), Some(20.0), None)),
        (
            "1e9 coordinates",
            wire(
                vec![[0.0, 0.0, 0.0], [1.0e9, 1.0e9, 1.0e9]],
                Some(20.0),
                None,
            ),
        ),
        (
            "1025 points",
            wire(
                (0..1025)
                    .map(|k| [100.0 + (k % 7) as f32, 300.0 + k as f32 * 0.5, 20.0])
                    .collect(),
                Some(20.0),
                None,
            ),
        ),
    ];
    for (tag, w) in wires {
        hostile(
            &format!("wire {tag}"),
            &l,
            &table_with(vec![w], Vec::new()),
            &mut bad,
        );
    }
    // Hostile wireform styles on a valid wire.
    let ok_wire = wire(straight.clone(), Some(20.0), None);
    let styles: Vec<(&str, Option<f32>, Option<u32>)> = vec![
        ("NaN radius", Some(nan), None),
        ("infinite radius", Some(inf), None),
        ("zero radius", Some(0.0), None),
        ("negative radius", Some(-1.0), None),
        ("1e9 radius", Some(1.0e9), None),
        ("70 sides", None, Some(70)),
        ("0 sides", None, Some(0)),
        ("u32::MAX sides", None, Some(u32::MAX)),
    ];
    for (tag, r, s) in styles {
        let mut p = PartDef {
            id: "hostile_style".into(),
            kind: PartKind::Wireform,
            style: None,
            bind: Some("splines:hostile_wire".into()),
            position: None,
            rotation_deg: [0.0; 3],
            material: None,
            overrides: None,
        };
        p.overrides = Some(StyleFields {
            tube_radius: r,
            tube_sides: s,
            ..StyleFields::default()
        });
        hostile(
            &format!("style {tag}"),
            &l,
            &table_with(vec![ok_wire.clone()], vec![p]),
            &mut bad,
        );
    }
    // Plastics.
    let dims = |w: f32, len: f32, t: f32| StyleFields {
        width: Some(w),
        length: Some(len),
        thickness: Some(t),
        ..StyleFields::default()
    };
    let plates: Vec<(&str, PartDef)> = vec![
        (
            "NaN width",
            plate("h", dims(nan, 30.0, 3.0), [100.0, 500.0, 0.0], [0.0; 3]),
        ),
        (
            "infinite length",
            plate("h", dims(50.0, inf, 3.0), [100.0, 500.0, 0.0], [0.0; 3]),
        ),
        (
            "zero thickness",
            plate("h", dims(50.0, 30.0, 0.0), [100.0, 500.0, 0.0], [0.0; 3]),
        ),
        (
            "negative width",
            plate("h", dims(-50.0, 30.0, 3.0), [100.0, 500.0, 0.0], [0.0; 3]),
        ),
        (
            "1e9 dimensions",
            plate(
                "h",
                dims(1.0e9, 1.0e9, 1.0e9),
                [100.0, 500.0, 0.0],
                [0.0; 3],
            ),
        ),
        (
            "NaN position",
            plate("h", dims(50.0, 30.0, 3.0), [nan, 500.0, 0.0], [0.0; 3]),
        ),
        (
            "1e9 position",
            plate("h", dims(50.0, 30.0, 3.0), [1.0e9, 500.0, 0.0], [0.0; 3]),
        ),
        (
            "NaN rotation",
            plate(
                "h",
                dims(50.0, 30.0, 3.0),
                [100.0, 500.0, 0.0],
                [0.0, nan, 0.0],
            ),
        ),
        (
            "1e9 rotation",
            plate(
                "h",
                dims(50.0, 30.0, 3.0),
                [100.0, 500.0, 0.0],
                [1.0e9, 0.0, 0.0],
            ),
        ),
        (
            "1025-point outline",
            plate(
                "h",
                StyleFields {
                    shape: Some(Shape::Polygon),
                    outline: Some(
                        (0..1025)
                            .map(|k| {
                                [
                                    libm::cosf(k as f32 * 0.006) * 40.0,
                                    libm::sinf(k as f32 * 0.006) * 40.0,
                                ]
                            })
                            .collect(),
                    ),
                    ..StyleFields::default()
                },
                [100.0, 500.0, 0.0],
                [0.0; 3],
            ),
        ),
        (
            "2-point outline",
            plate(
                "h",
                StyleFields {
                    shape: Some(Shape::Polygon),
                    outline: Some(vec![[0.0, 0.0], [10.0, 0.0]]),
                    ..StyleFields::default()
                },
                [100.0, 500.0, 0.0],
                [0.0; 3],
            ),
        ),
        (
            "polygon without outline",
            plate(
                "h",
                StyleFields {
                    shape: Some(Shape::Polygon),
                    ..StyleFields::default()
                },
                [100.0, 500.0, 0.0],
                [0.0; 3],
            ),
        ),
        (
            "NaN outline",
            plate(
                "h",
                StyleFields {
                    shape: Some(Shape::Polygon),
                    outline: Some(vec![[0.0, 0.0], [nan, 0.0], [10.0, 10.0]]),
                    ..StyleFields::default()
                },
                [100.0, 500.0, 0.0],
                [0.0; 3],
            ),
        ),
        (
            "self-crossing outline",
            plate(
                "h",
                StyleFields {
                    shape: Some(Shape::Polygon),
                    outline: Some(vec![[0.0, 0.0], [40.0, 40.0], [40.0, 0.0], [0.0, 40.0]]),
                    ..StyleFields::default()
                },
                [100.0, 500.0, 0.0],
                [0.0; 3],
            ),
        ),
        ("no position", {
            let mut p = plate("h", dims(50.0, 30.0, 3.0), [0.0; 3], [0.0; 3]);
            p.position = None;
            p
        }),
    ];
    for (tag, p) in plates {
        hostile(
            &format!("plastic {tag}"),
            &l,
            &table_with(Vec::new(), vec![p]),
            &mut bad,
        );
    }
    // A decoration star with hostile star points and size.
    for (tag, n, size) in [
        ("0 star points", 0u32, 40.0f32),
        ("1e6 star points", 1_000_000, 40.0),
        ("NaN size", 5, nan),
    ] {
        let p = PartDef {
            id: "hstar".into(),
            kind: PartKind::Decoration,
            style: None,
            bind: None,
            position: Some([200.0, 500.0, 0.0]),
            rotation_deg: [0.0; 3],
            material: None,
            overrides: Some(StyleFields {
                shape: Some(Shape::Star),
                star_points: Some(n),
                size: Some(size),
                ..StyleFields::default()
            }),
        };
        hostile(
            &format!("decoration {tag}"),
            &l,
            &table_with(Vec::new(), vec![p]),
            &mut bad,
        );
    }
    // Lamps.
    for (tag, kind, pos) in [
        ("NaN GI position", LampKind::Gi, [nan, 400.0, 0.0]),
        (
            "infinite flasher position",
            LampKind::Flasher,
            [100.0, inf, 0.0],
        ),
        ("1e9 GI position", LampKind::Gi, [1.0e9, 1.0e9, 1.0e9]),
    ] {
        let mut t = table_with(Vec::new(), Vec::new());
        t.lamps.push(LampDef {
            id: "hostile_lamp".into(),
            number: 99,
            kind,
            color: None,
            response: LampResponse::default(),
            position: Some(pos),
            radius: None,
        });
        hostile(&format!("lamp {tag}"), &l, &t, &mut bad);
    }
    for (tag, d, h) in [
        ("NaN bulb", nan, 20.0f32),
        ("zero bulb", 0.0, 0.0),
        ("1e9 bulb", 1.0e9, 1.0e9),
        ("negative bulb", -10.0, -20.0),
    ] {
        let p = PartDef {
            id: "hbulb".into(),
            kind: PartKind::GiBulb,
            style: None,
            bind: Some("lamps:gi_a".into()),
            position: None,
            rotation_deg: [0.0; 3],
            material: None,
            overrides: Some(StyleFields {
                diameter: Some(d),
                height: Some(h),
                ..StyleFields::default()
            }),
        };
        hostile(
            &format!("gi_bulb {tag}"),
            &l,
            &table_with(Vec::new(), vec![p]),
            &mut bad,
        );
    }
    assert!(bad.is_empty(), "hostile inputs:\n{}", bad.join("\n"));
}

// ------------------------------------------------------------------ random bytes

/// A token soup of `[[parts]]` keys and values.
fn parts_soup() -> impl Strategy<Value = String> {
    let key = prop_oneof![
        Just("id"),
        Just("kind"),
        Just("style"),
        Just("bind"),
        Just("position"),
        Just("rotation_deg"),
        Just("material"),
        Just("overrides"),
        Just("shape"),
        Just("outline"),
        Just("width"),
        Just("length"),
        Just("thickness"),
        Just("size"),
        Just("diameter"),
        Just("height"),
        Just("lift"),
        Just("tube_radius"),
        Just("tube_sides"),
        Just("star_points"),
    ];
    let val = prop_oneof![
        Just("\"plastic\"".to_owned()),
        Just("\"decoration\"".to_owned()),
        Just("\"gi_bulb\"".to_owned()),
        Just("\"flasher_dome\"".to_owned()),
        Just("\"insert\"".to_owned()),
        Just("\"wireform\"".to_owned()),
        Just("\"plastic_ramp\"".to_owned()),
        Just("\"polygon\"".to_owned()),
        Just("\"star\"".to_owned()),
        Just("\"lamps:gi_a\"".to_owned()),
        Just("\"splines:wire_a\"".to_owned()),
        Just("\"ramps[0]\"".to_owned()),
        Just("nan".to_owned()),
        Just("inf".to_owned()),
        Just("-inf".to_owned()),
        Just("1e9".to_owned()),
        Just("0".to_owned()),
        Just("-1".to_owned()),
        Just("[1.0, 2.0, 3.0]".to_owned()),
        Just("[[0.0, 0.0], [10.0, 0.0], [5.0, 8.0]]".to_owned()),
        Just("{ width = 1e30 }".to_owned()),
        any::<f32>().prop_map(|f| format!("{f:?}").replace("NaN", "nan")),
        "[a-z_]{1,8}".prop_map(|s| format!("\"{s}\"")),
    ];
    proptest::collection::vec((key, val), 1..10).prop_map(|kv| {
        let mut s = String::from("\n[[parts]]\n");
        for (k, v) in kv {
            s.push_str(&format!("{k} = {v}\n"));
        }
        s
    })
}

/// R11 (brief requirement 9): random `[[parts]]` sections (token soup and
/// raw bytes) appended to the fixture `table.toml`: parsing returns Ok or
/// Err, and whatever parses generates (Ok or Err) without panicking or a
/// non-finite drawing.
#[test]
fn req_vis_001_random_parts_sections_never_panic() {
    let base = std::fs::read_to_string(fixture_dir().join("table.toml")).unwrap();
    let l = layout();
    let bad = std::cell::RefCell::new(Vec::new());
    runner(64, 0x1070_0003)
        .run(&parts_soup(), |soup| {
            let text = format!("{base}{soup}");
            if let Ok(t) = TableManifest::from_toml_str(&text) {
                hostile(&format!("soup {soup:?}"), &l, &t, &mut bad.borrow_mut());
            }
            Ok(())
        })
        .unwrap();
    runner(64, 0x1070_0004)
        .run(&proptest::collection::vec(any::<u8>(), 0..256), |bytes| {
            let text = format!("{base}\n[[parts]]\n{}", String::from_utf8_lossy(&bytes));
            if let Ok(t) = TableManifest::from_toml_str(&text) {
                hostile("bytes", &l, &t, &mut bad.borrow_mut());
            }
            Ok(())
        })
        .unwrap();
    let bad = bad.into_inner();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// R11 (brief requirement 9): the fixture's glb with random bytes flipped
/// (half in the header and JSON chunk), truncated, or replaced by random
/// bytes, through `validate_bundle` and `validate_visuals`: no panic.
#[test]
fn req_vis_001_random_glb_bytes_never_panic_the_validator() {
    let g = generated();
    let b = Bundle::with(&g, "random_glb");
    let glb = g.glb.clone();
    let len = glb.len();
    let table = pin_assets::load_table(&b.vfs()).unwrap();
    let strategy = proptest::collection::vec((0..len, any::<u8>(), any::<bool>()), 1..24);
    runner(48, 0x1070_0005)
        .run(&strategy, |flips| {
            let mut bytes = glb.clone();
            for (at, v, header) in flips {
                let at = if header { at % 4096.min(len) } else { at };
                bytes[at] ^= v | 1;
            }
            std::fs::write(b.0.join("playfield.glb"), &bytes).unwrap();
            let _ = validate_bundle(&b.vfs());
            if let Ok(scene) = try_scene_of(&bytes, "flipped") {
                let _ = validate_visuals(&table, &scene);
            }
            Ok(())
        })
        .unwrap();
    runner(32, 0x1070_0006)
        .run(&proptest::collection::vec(any::<u8>(), 0..2048), |bytes| {
            std::fs::write(b.0.join("playfield.glb"), &bytes).unwrap();
            prop_assert!(
                validate_bundle(&b.vfs()).is_err(),
                "random bytes are not a glb"
            );
            Ok(())
        })
        .unwrap();
    for cut in [0, 12, 19, 20, 100, len / 2, len - 1] {
        std::fs::write(b.0.join("playfield.glb"), &glb[..cut]).unwrap();
        assert!(validate_bundle(&b.vfs()).is_err(), "truncated at {cut}");
    }
    // In memory: kit III nodes with non-finite positions.
    let mut s = scene_of(&glb, "poisoned");
    for m in s
        .meshes
        .iter_mut()
        .filter(|m| kit3_class(&m.name, &g.table).is_some())
    {
        m.positions.iter_mut().for_each(|p| p[0] = f32::NAN);
    }
    let r = catch_unwind(AssertUnwindSafe(|| validate_visuals(&table, &s)));
    assert!(
        r.is_ok(),
        "validate_visuals panicked on NaN kit III positions"
    );
}
