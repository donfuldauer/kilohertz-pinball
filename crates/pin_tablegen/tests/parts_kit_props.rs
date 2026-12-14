//! REQ-VIS-001 (SPEC §7.4, issue #104) and R11, Independent Tester, black
//! box, property tests (fixed seeds, bounded case counts):
//!
//! * random posts, walls, guides and flippers: `generate` + `validate_visuals`
//!   is clean and every visual agrees with its collider within 0.5 mm;
//! * dropping any one `visual:` node names exactly that part;
//! * random flipper shapes, angles within the sweep and slides: the flipper
//!   visual stays on the physics bat;
//! * random bytes as `playfield.glb`: `parts::validate_bundle` returns an
//!   error or a report and never panics.

#[path = "parts_kit_common.rs"]
mod common;

use common::*;
use glam::Vec3;
use pin_assets::{GltfScene, LoadedTable, Vfs};
use pin_core::Material;
use pin_core::fmath::{max_f32, max_f64};
use pin_core::schema::LayoutManifest;
use pin_core::schema::layout::{Playfield, Post, Wall};
use pin_core::schema::table::{FlipperDef, FlipperShapeDef, SplineDef, SplineKind};
use pin_core::{FlipperConfig, FlipperShape};
use pin_tablegen::layout::generate;
use pin_tablegen::parts::{
    VISUAL_PREFIX, VisualRule, flipper_visual, validate_bundle, validate_visuals,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};

fn config(cases: u32, seed: u64) -> ProptestConfig {
    ProptestConfig {
        cases,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        max_shrink_iters: 64,
        ..ProptestConfig::default()
    }
}

// ------------------------------------------------------------------ strategies

/// A random mounting-plane normal: +Z, near +Z, or tilted up to ~25°.
fn normal() -> impl Strategy<Value = [f32; 3]> {
    prop_oneof![
        Just([0.0f32, 0.0, 1.0]),
        (-0.45f32..0.45, -0.45f32..0.45)
            .prop_map(|(x, y)| { Vec3::new(x, y, 1.0).normalize().to_array() }),
    ]
}

/// A valid flipper shape: straight capsule or banana in their valid ranges.
fn shape() -> impl Strategy<Value = FlipperShape> {
    prop_oneof![
        (25.0f32..120.0, 4.0f32..16.0, 2.5f32..12.0).prop_map(|(l, b, t)| straight(l, b, t)),
        (30.0f32..100.0, 0.505f32..60.0, -40.0f32..40.0, 4.0f32..12.0).prop_map(
            |(l, k, sweep, tube)| {
                // arc radius from just above length/2 to many lengths.
                let arc = max_f32(max_f32(l * k, l * 0.505), tube + 1.0);
                banana(l, arc, sweep, tube)
            }
        ),
    ]
}

/// A random flipper config (left or mirrored, optional zipper).
fn flipper_config() -> impl Strategy<Value = FlipperConfig> {
    (
        shape(),
        normal(),
        any::<bool>(),
        25.0f32..70.0,
        prop::option::of((-20.0f32..20.0, -20.0f32..20.0)),
    )
        .prop_map(|(shape, n, mirror, sweep, zip)| {
            let (rest, sweep) = if mirror {
                (210.0, -sweep)
            } else {
                (-30.0, sweep)
            };
            let zipper = zip
                .filter(|(x, y)| x.abs() + y.abs() > 1.0)
                .map(|(x, y)| [x, y, 0.0]);
            flipper(shape, [250.0, 300.0, 0.0], n, rest, sweep, zipper)
        })
}

#[derive(Clone, Debug)]
struct Table {
    layout: LayoutManifest,
    guides: Vec<Vec<[f32; 3]>>,
    flippers: Vec<(FlipperShape, [f32; 3], [f32; 2], bool)>,
}

/// A random walk of `n` points with roughly even spacing (the spline
/// parameter is uniform per point), inside the playfield.
fn walk(w: f32, l: f32) -> impl Strategy<Value = Vec<[f32; 3]>> {
    (
        60.0f32..(w - 60.0),
        60.0f32..(l - 60.0),
        0.0f32..std::f32::consts::TAU,
        prop::collection::vec((-0.6f32..0.6, 30.0f32..60.0), 1..5),
    )
        .prop_map(move |(x0, y0, h0, steps)| {
            let mut pts = vec![[x0, y0, 0.0]];
            let mut h = h0;
            for (turn, len) in steps {
                h += turn;
                let last = pts[pts.len() - 1];
                let x = (last[0] + len * libm::cosf(h)).clamp(10.0, w - 10.0);
                let y = (last[1] + len * libm::sinf(h)).clamp(10.0, l - 10.0);
                if libm::hypotf(x - last[0], y - last[1]) > 10.0 {
                    pts.push([x, y, 0.0]);
                }
            }
            pts
        })
}

fn table() -> impl Strategy<Value = Table> {
    (400.0f32..600.0, 900.0f32..1200.0, 20.0f32..40.0).prop_flat_map(|(w, l, h)| {
        let post = (2.0f32..30.0, 0.0f32..1.0, 0.0f32..1.0, any::<bool>()).prop_map(
            move |(r, fx, fy, rubber)| Post {
                position: [
                    r + 5.0 + fx * (w - 2.0 * r - 10.0),
                    r + 5.0 + fy * (l - 2.0 * r - 10.0),
                ],
                radius: r,
                rubber,
            },
        );
        let wall = (
            prop::collection::vec((5.0f32..(w - 5.0), 5.0f32..(l - 5.0)), 2..=8),
            any::<bool>(),
            prop_oneof![
                Just(Material::Wood),
                Just(Material::Plastic),
                Just(Material::Steel)
            ],
        )
            .prop_map(|(pts, closed, material)| Wall {
                closed: closed && pts.len() >= 3,
                points: pts.into_iter().map(|(x, y)| [x, y]).collect(),
                material,
            });
        let flip = (shape(), normal(), (0.2f32..0.8, 0.1f32..0.4), any::<bool>());
        (
            prop::collection::vec(post, 0..=5),
            prop::collection::vec(wall, 0..=4),
            prop::collection::vec(walk(w, l), 0..=2),
            prop::collection::vec(flip, 0..=2),
        )
            .prop_map(move |(posts, walls, guides, flippers)| Table {
                layout: LayoutManifest {
                    schema_version: 1,
                    playfield: Playfield {
                        width: w,
                        length: l,
                        wall_height: h,
                    },
                    walls,
                    posts,
                    lanes: vec![],
                    ramps: vec![],
                    decks: vec![],
                    inserts: vec![],
                },
                guides,
                flippers: flippers
                    .into_iter()
                    .map(|(s, n, (fx, fy), m)| (s, n, [fx * w, fy * l], m))
                    .collect(),
            })
    })
}

fn shape_def(s: FlipperShape) -> FlipperShapeDef {
    match s {
        FlipperShape::StraightCapsule {
            length_mm,
            base_radius_mm,
            tip_radius_mm,
        } => FlipperShapeDef::StraightCapsule {
            length: length_mm,
            base_radius: base_radius_mm,
            tip_radius: tip_radius_mm,
        },
        FlipperShape::CurvedBanana {
            length_mm,
            arc_radius_mm,
            arc_sweep_deg,
            tube_radius_mm,
        } => FlipperShapeDef::CurvedBanana {
            length: length_mm,
            arc_radius: arc_radius_mm,
            arc_sweep_deg,
            tube_radius: tube_radius_mm,
        },
    }
}

/// The fixture base table with the random guides and flippers in place of
/// its own (and no `[[parts]]`, which bind fixture-layout elements).
fn base_for(t: &Table) -> pin_core::schema::TableManifest {
    let mut base = base_table();
    base.parts.clear();
    base.splines = t
        .guides
        .iter()
        .enumerate()
        .filter(|(_, p)| p.len() >= 2)
        .map(|(i, p)| SplineDef {
            id: format!("guide_{i}"),
            kind: SplineKind::Guide,
            layer: 0,
            gauge: None,
            points: p.clone(),
            roll_deg: None,
        })
        .collect();
    let template: Vec<FlipperDef> = base.flippers.clone();
    base.flippers = t
        .flippers
        .iter()
        .enumerate()
        .map(|(i, (s, n, p, mirror))| {
            let mut d = template[i % template.len()].clone();
            d.id = format!("flip_{i}");
            d.base_position = [p[0], p[1], 0.0];
            d.surface_normal = *n;
            d.shape = shape_def(*s);
            (d.rest_angle_deg, d.sweep_angle_deg) = if *mirror {
                (210.0, -50.0)
            } else {
                (-30.0, 50.0)
            };
            d
        })
        .collect();
    base
}

// ------------------------------------------------------------------ checks

/// Agreement of every visual with its collider (the static spec's checks in
/// `Result` form).
fn agreement(lay: &LayoutManifest, table: &LoadedTable, scene: &GltfScene) -> Result<(), String> {
    let h = f64::from(lay.playfield.wall_height);
    for (i, post) in lay.posts.iter().enumerate() {
        let c = [f64::from(post.position[0]), f64::from(post.position[1])];
        let r = f64::from(post.radius);
        let name = format!("posts[{i}]");
        let vname = format!("visual:{name}");
        let vis_v = node_vertices(scene, &vname);
        if vis_v.is_empty() {
            return Err(format!("{vname} missing"));
        }
        for p in &vis_v {
            let d = dist_to_cylinder(*p, c, r, h);
            if d > TOL_MM {
                return Err(format!(
                    "{vname}: vertex {p:?} is {d:.3} mm off the cylinder"
                ));
            }
        }
        let (d, p) = one_sided(&node_vertices(scene, &name), &node_tris(scene, &vname));
        if d > TOL_MM {
            return Err(format!(
                "{name}: collider vertex {p:?} is {d:.3} mm from the visual"
            ));
        }
        let prefix = format!("{vname}#");
        for m in scene.meshes.iter().filter(|m| m.name.starts_with(&prefix)) {
            for p in world_mm(m) {
                let rho = libm::hypot(p[0] - c[0], p[1] - c[1]);
                if rho > r + TOL_MM {
                    return Err(format!("{}: detail reaches {rho:.3} mm (r = {r})", m.name));
                }
            }
        }
    }
    for i in 0..lay.walls.len() {
        let name = format!("walls[{i}]");
        let vname = format!("visual:{name}");
        let (d, p) = one_sided(&node_vertices(scene, &vname), &node_tris(scene, &name));
        if d > TOL_MM {
            return Err(format!(
                "{vname}: vertex {p:?} is {d:.3} mm from the collider"
            ));
        }
        let (d, p) = one_sided(&node_vertices(scene, &name), &node_tris(scene, &vname));
        if d > TOL_MM {
            return Err(format!(
                "{name}: collider vertex {p:?} is {d:.3} mm from the visual"
            ));
        }
    }
    for s in &table.manifest.splines {
        if s.kind != SplineKind::Guide {
            continue;
        }
        let line: Vec<V3> = spline_samples_mm(&s.points)
            .into_iter()
            .map(|p| [p[0], p[1], 0.0])
            .collect();
        let vname = format!("visual:{}", s.id);
        let verts = node_vertices(scene, &vname);
        if verts.is_empty() {
            return Err(format!("{vname} missing"));
        }
        for p in verts {
            let d = dist_to_polyline([p[0], p[1], 0.0], &line, false);
            if d > TOL_MM || p[2] < -1e-3 || p[2] > h + 1e-3 {
                return Err(format!("{vname}: vertex {p:?} is {d:.3} mm off in plan"));
            }
        }
    }
    for def in &table.manifest.flippers {
        let cfg = config_of(def);
        let bat = PhysBat::of(&cfg);
        let frame = BatFrame::new(&cfg, cfg.rest_angle_deg, 0.0);
        for suffix in ["", "#rubber", "#shaft"] {
            let name = format!("visual:flipper:{}{suffix}", def.id);
            for p in node_vertices(scene, &name) {
                let d = bat.closest(frame.local(scale(p, 0.001))).distance;
                if d > TOL_M {
                    return Err(format!(
                        "{name}: vertex {p:?} is {:.3} mm outside",
                        d * 1000.0
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The part a `visual:` node draws (`visual:posts[0]` → `posts[0]`).
fn part_of(node: &str) -> &str {
    &node[VISUAL_PREFIX.len()..]
}

// ------------------------------------------------------------------ properties

proptest! {
    #![proptest_config(config(48, 104))]

    /// REQ-VIS-001: random posts, walls, guides and flippers generate clean
    /// bundles whose visuals agree with their colliders, and dropping any one
    /// `visual:` node is an UndrawnCollider naming exactly that part.
    #[test]
    fn req_vis_001_random_tables_are_drawn_where_they_collide(t in table()) {
        let base = base_for(&t);
        let Ok(generated) = generate(&t.layout, &base) else {
            return Ok(()); // a layout `generate` rejects is out of scope
        };
        let b = Bundle::with(&generated, "props");
        let (table, scene) = b.load();
        let r = validate_visuals(&table, &scene);
        let listing: Vec<String> = r
            .errors
            .iter()
            .chain(&r.warnings)
            .map(|e| format!("`{}`: {}", e.part, e.message))
            .collect();
        prop_assert!(r.is_ok() && r.warnings.is_empty(), "{listing:?}");
        if let Err(e) = agreement(&t.layout, &table, &scene) {
            prop_assert!(false, "{}", e);
        }
        let mut names: Vec<&str> = scene
            .meshes
            .iter()
            .map(|m| m.name.as_str())
            .filter(|n| n.starts_with(VISUAL_PREFIX) && !n.contains('#'))
            .collect();
        names.sort_unstable();
        names.dedup();
        for node in names {
            let part = part_of(node);
            let mut s = scene.clone();
            s.meshes.retain(|m| m.name != node);
            let r = validate_visuals(&table, &s);
            prop_assert_eq!(r.errors.len(), 1, "dropping {}", node);
            let e = &r.errors[0];
            prop_assert!(matches!(e.rule, VisualRule::UndrawnCollider), "dropping {}", node);
            prop_assert_eq!(e.part.as_str(), part, "dropping {}", node);
        }
    }
}

proptest! {
    #![proptest_config(config(256, 1041))]

    /// REQ-VIS-001: random flipper shapes, normals, angles within the sweep
    /// and slides: every silhouette vertex is on the physics bat (0.5 mm),
    /// it reaches as far as the bat, and no mesh vertex is outside it.
    #[test]
    fn req_vis_001_random_flipper_visuals_stay_on_the_physics_bat(
        cfg in flipper_config(),
        k in 0.0f32..=1.0,
        f in 0.0f32..=1.0,
    ) {
        let angle = cfg.rest_angle_deg + k * cfg.sweep_angle_deg;
        let slide = f * slide_len_mm(&cfg);
        let v = flipper_visual(&cfg, angle, slide)
            .map_err(|e| TestCaseError::fail(format!("{e}")))?;
        let bat = PhysBat::of(&cfg);
        let frame = BatFrame::new(&cfg, angle, slide);
        let min = if matches!(cfg.shape, FlipperShape::CurvedBanana { .. }) { 48 } else { 32 };
        prop_assert!(v.silhouette_mm.len() >= min, "{} vertices", v.silhouette_mm.len());
        let pivot = scale(frame.pivot, 1000.0);
        let mut far = 0.0f64;
        for p in &v.silhouette_mm {
            let p = f64v(*p);
            let local = frame.local(scale(p, 0.001));
            let d = bat.plan_distance(local);
            prop_assert!(d.abs() <= TOL_M, "silhouette vertex {:?} is {} mm off", p, d * 1000.0);
            prop_assert!(dot(sub(p, pivot), frame.z).abs() <= TOL_MM, "off the plane");
            far = max_f64(far, dist(p, pivot));
        }
        let reach = f64::from(bat.reach()) * 1000.0;
        prop_assert!((far - reach).abs() <= TOL_MM, "reach {} vs {}", far, reach);
        for m in [&v.bat, &v.rubber, &v.shaft] {
            prop_assert!(!m.positions.is_empty());
            for p in &m.positions {
                let d = bat.closest(frame.local(f64v(*p))).distance;
                prop_assert!(d <= TOL_M, "mesh vertex {:?} is {} mm outside", p, d * 1000.0);
            }
        }
    }
}

/// R11: 256 random byte strings (0..4096 bytes) as the bundle's
/// `playfield.glb`, half of them behind a valid GLB header: loading and
/// `parts::validate_bundle` return an error or a report, never panic.
#[test]
fn r11_random_playfield_bytes_never_panic() {
    let b = Bundle::with(&generated(), "props_bytes");
    let path = b.0.join("playfield.glb");
    let mut runner = TestRunner::new(Config {
        cases: 256,
        rng_seed: RngSeed::Fixed(4096),
        failure_persistence: None,
        ..Config::default()
    });
    let bytes = (any::<bool>(), prop::collection::vec(any::<u8>(), 0..4096)).prop_map(
        |(header, mut body)| {
            if header && body.len() >= 20 {
                let len = body.len() as u32;
                body[0..4].copy_from_slice(b"glTF");
                body[4..8].copy_from_slice(&2u32.to_le_bytes());
                body[8..12].copy_from_slice(&len.to_le_bytes());
                let chunk = len.saturating_sub(20).min(u32::from(body[12]) * 16);
                body[12..16].copy_from_slice(&chunk.to_le_bytes());
                body[16..20].copy_from_slice(b"JSON");
            }
            body
        },
    );
    runner
        .run(&bytes, |data| {
            std::fs::write(&path, &data).unwrap();
            let vfs = Vfs::open(&b.0).unwrap();
            let _ = pin_assets::load_gltf(&vfs, "playfield.glb");
            match validate_bundle(&vfs) {
                Ok(report) => {
                    let _ = report.is_ok();
                }
                Err(e) => {
                    let _ = e.to_string();
                }
            }
            Ok(())
        })
        .unwrap();
}
