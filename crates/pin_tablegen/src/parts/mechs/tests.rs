//! Unit tests of the mech kit (SPEC §7.4: REQ-VIS-001, REQ-VIS-002,
//! REQ-VIS-006, REQ-VIS-007): node names, footprint agreement over
//! parameter sweeps, flush pieces, the VUK cup, the default mirror, and
//! property tests of determinism and hostile input.

use super::*;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::physics::PhysicsDefaults;
use proptest::prelude::*;
use std::path::Path;

const ALL: [MechKind; 11] = [
    MechKind::Bumper,
    MechKind::Sling,
    MechKind::DropTarget,
    MechKind::Spinner,
    MechKind::Vuk,
    MechKind::Plunger,
    MechKind::Kickback,
    MechKind::Diverter,
    MechKind::NewtonBall,
    MechKind::Gate,
    MechKind::StandupTarget,
];

/// Footprint tolerance, m.
const FOOT_M: f64 = MECH_FOOTPRINT_TOLERANCE_MM as f64 * 1.0e-3;
/// Vertex tolerance (REQ-VIS-006 expansion), m.
const GROW_M: f64 = 0.5e-3;
/// `f32` slack, m.
const SLACK_M: f64 = 2.0e-6;

fn def(kind: MechKind) -> MechDef {
    MechDef {
        id: "m".into(),
        kind,
        coil: None,
        switch: None,
        position: Some([200.0, 400.0, 0.0]),
        angle_deg: None,
        layer: None,
        radius: None,
        length: None,
        height: None,
        thickness: None,
        kick_speed_m_s: None,
        kick_reach: None,
        mass_g: None,
        force_n: None,
        stroke: None,
        spring_k_n_m: None,
        threshold_speed_m_s: None,
        inertia_kg_m2: None,
        damping_per_s: None,
        friction_rad_s2: None,
        scatter_scale: None,
        eject_speed_m_s: None,
        exit_layer: None,
        exit_offset: None,
        auto_pull: None,
    }
}

/// The apex fixture's `table.toml` with `extra` appended.
fn apex_table(extra: &str) -> TableManifest {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_assets/tests/fixtures/apex/table.toml");
    let text = std::fs::read_to_string(path).unwrap();
    TableManifest::from_toml_str(&format!("{text}\n{extra}")).unwrap_or_else(|e| panic!("{e}"))
}

fn magnet(id: &str, position: [f32; 3]) -> MagnetDef {
    MagnetDef {
        id: id.into(),
        number: 0,
        position,
        k_coil: 2.0e-5,
        d_min: 8.0,
        range: 40.0,
        tau_ms: None,
    }
}

fn nodes(d: &MechDef) -> Vec<MechNode> {
    mech_visual(d, &MechDefaults::default(), &[], &[]).unwrap_or_else(|e| panic!("{e}"))
}

fn bounds_of<'a>(it: impl Iterator<Item = &'a [f32; 3]>) -> Option<([f64; 3], [f64; 3])> {
    let mut b: Option<([f64; 3], [f64; 3])> = None;
    for p in it {
        let p = p.map(f64::from);
        b = Some(match b {
            None => (p, p),
            Some((mut lo, mut hi)) => {
                for k in 0..3 {
                    lo[k] = min_f64(lo[k], p[k]);
                    hi[k] = max_f64(hi[k], p[k]);
                }
                (lo, hi)
            }
        });
    }
    b
}

/// The REQ-VIS-001 footprint rule and the REQ-VIS-006 vertex rule for
/// one generated mech (no bound colliders): contact bounds equal the
/// collider's within 0.1 mm; every vertex inside the collider grown by
/// 0.5 mm or flush.
fn check_footprint(d: &MechDef, ns: &[MechNode]) {
    let r = resolve_mech(d, &MechDefaults::default()).unwrap();
    let collider = mech_collider(&r);
    let owner = format!("mech:{}", d.id);
    let contact: Vec<&MechNode> = contact_parts(d.kind)
        .iter()
        .map(|p| {
            ns.iter()
                .find(|n| n.name == format!("{owner}.{p}"))
                .unwrap_or_else(|| panic!("{:?}: no contact part {p}", d.kind))
        })
        .collect();
    if let Some((clo, chi)) = collider.bounds() {
        let (lo, hi) = bounds_of(contact.iter().flat_map(|n| n.mesh.positions.iter())).unwrap();
        for k in 0..3 {
            assert!(
                (lo[k] - clo[k]).abs() <= FOOT_M && (hi[k] - chi[k]).abs() <= FOOT_M,
                "{:?} axis {k}: {lo:?}..{hi:?} vs {clo:?}..{chi:?}",
                d.kind
            );
        }
    }
    let floor = r.position_m[2];
    for n in ns {
        for p in &n.mesh.positions {
            let p = p.map(f64::from);
            let flush = p[2] <= floor + f64::from(FLUSH_MM) * 1.0e-3 + SLACK_M;
            let inside = collider
                .outside_distance(p)
                .is_some_and(|dist| dist <= GROW_M + SLACK_M);
            assert!(
                flush || inside,
                "{:?} {}: vertex {p:?} protrudes (collider {collider:?})",
                d.kind,
                n.name
            );
        }
    }
}

/// Mesh invariants: finite, indices in range, unit normals, budget.
fn check_mesh(ns: &[MechNode]) {
    let v: usize = ns.iter().map(|n| n.mesh.positions.len()).sum();
    assert!(v <= MAX_MECH_VERTICES, "{v} vertices");
    for n in ns {
        let m = &n.mesh;
        assert!(!m.indices.is_empty(), "{}", n.name);
        assert_eq!(m.indices.len() % 3, 0);
        assert_eq!(m.positions.len(), m.normals.len());
        assert!(m.positions.iter().flatten().all(|v| v.is_finite()));
        assert!(m.indices.iter().all(|&i| (i as usize) < m.positions.len()));
        for nrm in &m.normals {
            let len = nrm.iter().map(|v| v * v).sum::<f32>().sqrt();
            assert!((len - 1.0).abs() < 1.0e-5, "{}: {nrm:?}", n.name);
        }
        assert!(!m.material.is_empty());
    }
}

/// REQ-VIS-002: every kind gets exactly the contract's moving nodes
/// `mech:<id>.<part>` and static details `visual:mech:<id>#<detail>`,
/// owner `mech:<id>`, the mech's layer; moving parts first.
#[test]
fn req_vis_002_node_names_follow_the_contract() {
    type Want = (MechKind, &'static [&'static str], &'static [&'static str]);
    let want: [Want; 11] = [
        (
            MechKind::Bumper,
            &["ring", "skirt"],
            &["base", "body", "cap"],
        ),
        (MechKind::Sling, &["rubber", "arm"], &["cover", "base"]),
        (MechKind::Kickback, &["rubber", "arm"], &["base"]),
        (MechKind::DropTarget, &["face"], &["base", "frame"]),
        (MechKind::Spinner, &["flap"], &["bracket", "pivot"]),
        (MechKind::Plunger, &["rod", "tip"], &["housing", "spring"]),
        (MechKind::Gate, &["flap"], &["bracket"]),
        (MechKind::Diverter, &["blade"], &["hinge", "base"]),
        (MechKind::NewtonBall, &["cradle"], &["rail", "post"]),
        (MechKind::Vuk, &[], &["rim", "cup"]),
        (MechKind::StandupTarget, &["face"], &["base"]),
    ];
    for (kind, moving, details) in want {
        assert_eq!(moving_parts(kind), moving, "{kind:?}");
        assert_eq!(static_details(kind), details, "{kind:?}");
        let mut d = def(kind);
        d.id = "left.sling".into();
        d.layer = Some(3);
        let ns = nodes(&d);
        let names: Vec<&str> = ns.iter().map(|n| n.name.as_str()).collect();
        let expected: Vec<String> = moving
            .iter()
            .map(|p| format!("mech:left.sling.{p}"))
            .chain(
                details
                    .iter()
                    .map(|p| format!("visual:mech:left.sling#{p}")),
            )
            .collect();
        assert_eq!(names, expected, "{kind:?}");
        for n in &ns {
            assert_eq!(n.owner, "mech:left.sling");
            assert_eq!(n.layer, 3);
            assert_eq!(n.moving, !n.name.starts_with(VISUAL_PREFIX));
        }
        for p in contact_parts(kind) {
            assert!(moving.contains(p), "{kind:?}: contact {p} is a moving part");
        }
    }
}

/// The default mirror equals `MechDefaults::default()` (the shipped
/// `physics_defaults.toml`) for every kind, and an mm override wins.
#[test]
fn mech_defaults_mirror_the_solver() {
    let d = MechDefaults::default();
    assert_eq!(PhysicsDefaults::builtin().mechs, d);
    let r = |kind| resolve_mech(&def(kind), &d).unwrap().dims;
    let f = f64::from;
    assert_eq!(
        r(MechKind::Bumper),
        MechDims::Bumper {
            radius: f(d.bumper.radius),
            height: f(d.bumper.height)
        }
    );
    for (kind, k) in [
        (MechKind::Sling, &d.sling),
        (MechKind::Kickback, &d.kickback),
    ] {
        assert_eq!(
            r(kind),
            MechDims::Slider {
                length: f(k.length),
                height: f(k.height),
                thickness: f(k.thickness),
                stroke: f(k.stroke)
            }
        );
    }
    assert_eq!(
        r(MechKind::Plunger),
        MechDims::Slider {
            length: f(d.plunger.length),
            height: f(d.plunger.height),
            thickness: f(d.plunger.thickness),
            stroke: f(d.plunger.stroke)
        }
    );
    assert_eq!(
        r(MechKind::DropTarget),
        MechDims::DropTarget {
            length: f(d.drop_target.length),
            height: f(d.drop_target.height),
            thickness: f(d.drop_target.thickness)
        }
    );
    // #282: a stand-up target takes the drop target's size defaults.
    assert_eq!(r(MechKind::StandupTarget), r(MechKind::DropTarget));
    assert_eq!(
        r(MechKind::Spinner),
        MechDims::Spinner {
            width: f(d.spinner.length),
            flap: f(d.spinner.radius),
            pivot_height: f(d.spinner.height),
            thickness: f(d.spinner.thickness)
        }
    );
    assert_eq!(
        r(MechKind::Vuk),
        MechDims::Vuk {
            radius: f(d.vuk.radius)
        }
    );
    for kind in [MechKind::Gate, MechKind::Diverter] {
        assert_eq!(
            r(kind),
            MechDims::Hinged {
                width: f(HINGED_WIDTH_MM * 1.0e-3)
            }
        );
    }
    assert_eq!(
        r(MechKind::NewtonBall),
        MechDims::NewtonBall {
            path: f(NEWTON_PATH_MM * 1.0e-3),
            ball_radius: f(STANDARD_BALL_RADIUS_MM) * 1.0e-3
        }
    );
    // The brief's table of defaults, m.
    assert_eq!((d.bumper.radius, d.bumper.height), (0.030, 0.032));
    assert_eq!(
        (
            d.sling.length,
            d.sling.height,
            d.sling.thickness,
            d.sling.stroke
        ),
        (0.10, 0.025, 0.010, 0.012)
    );
    assert_eq!(
        (
            d.spinner.length,
            d.spinner.radius,
            d.spinner.height,
            d.spinner.thickness
        ),
        (0.040, 0.028, 0.042, 0.002)
    );
    assert_eq!(d.vuk.radius, 0.012);
    // An override (mm) wins, scaled as the solver scales it (f32).
    let mut o = def(MechKind::Spinner);
    o.length = Some(34.0);
    o.radius = Some(20.0);
    let MechDims::Spinner { width, flap, .. } = resolve_mech(&o, &d).unwrap().dims else {
        panic!("not a spinner")
    };
    assert_eq!((width, flap), (f(34.0f32 * 1.0e-3), f(20.0f32 * 1.0e-3)));
    // No position: the origin; angle default 90° (+y); layer 0.
    let mut o = def(MechKind::Bumper);
    o.position = None;
    let m = resolve_mech(&o, &d).unwrap();
    assert_eq!(m.position_m, [0.0; 3]);
    assert!(m.dir[0].abs() < 1e-7 && (m.dir[1] - 1.0).abs() < 1e-12);
    assert_eq!(m.layer, 0);
}

/// R11: values the solver refuses are refused naming the field.
#[test]
fn invalid_mech_values_name_the_field() {
    let d = MechDefaults::default();
    let field = |m: MechDef| match resolve_mech(&m, &d).unwrap_err() {
        PartsError::InvalidMech { field, id, message } => {
            assert_eq!(id, "m");
            assert!(!message.is_empty());
            field
        }
        e => panic!("{e}"),
    };
    let with = |kind, f: &dyn Fn(&mut MechDef)| {
        let mut m = def(kind);
        f(&mut m);
        m
    };
    type Case<'a> = (MechKind, &'a dyn Fn(&mut MechDef), &'a str);
    let cases: [Case<'_>; 16] = [
        (
            MechKind::StandupTarget,
            &|m| m.length = Some(f32::NAN),
            "length",
        ),
        (
            MechKind::StandupTarget,
            &|m| m.height = Some(1.0e4),
            "height",
        ),
        (
            MechKind::StandupTarget,
            &|m| m.thickness = Some(0.0),
            "thickness",
        ),
        (MechKind::Bumper, &|m| m.radius = Some(f32::NAN), "radius"),
        (MechKind::Bumper, &|m| m.height = Some(-1.0), "height"),
        (MechKind::Sling, &|m| m.length = Some(600.0), "length"),
        (MechKind::Kickback, &|m| m.stroke = Some(0.0), "stroke"),
        (
            MechKind::Plunger,
            &|m| m.thickness = Some(f32::INFINITY),
            "thickness",
        ),
        (MechKind::DropTarget, &|m| m.height = Some(-0.1), "height"),
        (MechKind::Spinner, &|m| m.radius = Some(1.0e9), "radius"),
        (MechKind::Vuk, &|m| m.radius = Some(0.0), "radius"),
        (MechKind::Gate, &|m| m.length = Some(-3.0), "length"),
        (MechKind::NewtonBall, &|m| m.length = Some(1.0e7), "length"),
        (
            MechKind::Bumper,
            &|m| m.position = Some([f32::NAN, 0.0, 0.0]),
            "position",
        ),
        (
            MechKind::Bumper,
            &|m| m.angle_deg = Some(f32::INFINITY),
            "angle_deg",
        ),
        (MechKind::Bumper, &|m| m.layer = Some(8), "layer"),
    ];
    for (kind, f, want) in cases {
        assert_eq!(field(with(kind, f)), want, "{kind:?}");
    }
    let e = mech_visual(
        &with(MechKind::Bumper, &|m| m.radius = Some(-1.0)),
        &d,
        &[],
        &[],
    )
    .unwrap_err();
    assert!(e.to_string().contains("mech `m`: `radius`"), "{e}");
    assert!(magnet_visual(&magnet("mag", [f32::NAN, 0.0, 0.0])).is_err());
    assert!(magnet_visual(&magnet("mag", [10.0, 20.0, 0.0])).is_ok());
}

/// REQ-VIS-001 / REQ-VIS-006 sweep (R7): contact bounds equal the
/// collider's within 0.1 mm and nothing protrudes, over positions,
/// angles 0..360°, layers and size overrides, for every kind.
#[test]
fn req_vis_001_mech_footprints_match_their_colliders_over_a_sweep() {
    type Sizes = (Option<f32>, Option<f32>, Option<f32>, Option<f32>);
    let sizes: [Sizes; 4] = [
        (None, None, None, None),
        (Some(8.0), Some(12.0), Some(6.0), Some(1.0)),
        (Some(45.0), Some(120.0), Some(60.0), Some(30.0)),
        (Some(0.5), Some(0.5), Some(0.5), Some(0.5)),
    ];
    let mut count = 0;
    for kind in ALL {
        for (si, (radius, length, height, thickness)) in sizes.into_iter().enumerate() {
            for step in 0..24 {
                let angle = step as f32 * 15.0;
                let mut d = def(kind);
                d.position = Some([
                    37.0 + 19.0 * step as f32,
                    1000.0 - 31.0 * si as f32,
                    [0.0, 65.0, -3.0][step % 3],
                ]);
                d.angle_deg = (step != 6).then_some(angle);
                d.layer = Some((step % 8) as u8);
                (d.radius, d.length, d.height, d.thickness) = (radius, length, height, thickness);
                d.stroke = thickness;
                let ns = nodes(&d);
                check_mesh(&ns);
                check_footprint(&d, &ns);
                count += 1;
            }
        }
    }
    assert_eq!(count, 11 * 4 * 24);
}

/// REQ-VIS-006 for kinds without a collider: a VUK, a Newton ball, a
/// gate or diverter with nothing bound and a magnet are flush (at most
/// 0.5 mm above their playfield).
#[test]
fn req_vis_006_no_collider_kinds_are_flush() {
    for kind in [
        MechKind::Vuk,
        MechKind::NewtonBall,
        MechKind::Gate,
        MechKind::Diverter,
    ] {
        let mut d = def(kind);
        d.position = Some([100.0, 200.0, 65.0]);
        let r = resolve_mech(&d, &MechDefaults::default()).unwrap();
        let c = mech_collider(&r);
        assert!(c.bounds().is_none());
        for n in nodes(&d) {
            for p in &n.mesh.positions {
                assert!(
                    f64::from(p[2]) <= 0.065 + 0.5e-3 + SLACK_M,
                    "{kind:?} {}: {p:?}",
                    n.name
                );
            }
        }
    }
    let n = magnet_visual(&magnet("hold", [370.0, 420.0, 0.0])).unwrap();
    assert_eq!(n.name, "visual:magnet:hold#cap");
    assert_eq!(n.owner, "magnet:hold");
    assert_eq!(n.layer, 0);
    assert!(!n.moving);
    check_mesh(core::slice::from_ref(&n));
    let (lo, hi) = bounds_of(n.mesh.positions.iter()).unwrap();
    assert!(hi[2] <= 0.5e-3 && lo[2] > 0.0, "{lo:?} {hi:?}");
    let r = f64::from(MAGNET_CAP_RADIUS_MM) * 1.0e-3;
    assert!((hi[0] - lo[0] - 2.0 * r).abs() < 1.0e-6);
}

/// REQ-VIS-007: the VUK cup lies below the playfield, at least one ball
/// diameter (27 mm) deep, and its hole radius is the capture radius
/// within 0.1 mm; the rim's inner edge is the hole's.
#[test]
fn req_vis_007_vuk_cup_hides_the_sinking_ball() {
    for (radius, z) in [
        (None, 0.0),
        (Some(14.0), 0.0),
        (Some(18.0), 65.0),
        (Some(4.0), -2.0),
        (Some(40.0), 0.0),
    ] {
        let mut d = def(MechKind::Vuk);
        d.radius = radius;
        d.position = Some([257.0, 692.0, z]);
        let want = f64::from(radius.unwrap_or(12.0)) * 1.0e-3;
        let ns = nodes(&d);
        let cup = ns.iter().find(|n| n.name == "visual:mech:m#cup").unwrap();
        let floor = f64::from(z) * 1.0e-3;
        let (lo, hi) = bounds_of(cup.mesh.positions.iter()).unwrap();
        assert!(hi[2] <= floor + SLACK_M, "{hi:?}");
        assert!(floor - lo[2] >= 0.027, "depth {}", floor - lo[2]);
        let c = [0.257, 0.692];
        let radial = |p: &[f32; 3]| libm::hypot(f64::from(p[0]) - c[0], f64::from(p[1]) - c[1]);
        let rmax = cup.mesh.positions.iter().map(radial).fold(0.0, max_f64);
        assert!((rmax - want).abs() <= FOOT_M, "{rmax} vs {want}");
        // Every wall vertex is on the hole's circle.
        for (p, n) in cup.mesh.positions.iter().zip(&cup.mesh.normals) {
            if n[2] == 0.0 {
                assert!((radial(p) - want).abs() <= FOOT_M);
                // The wall faces the hole's axis (seen from inside).
                let out = (f64::from(p[0]) - c[0]) * f64::from(n[0])
                    + (f64::from(p[1]) - c[1]) * f64::from(n[1]);
                assert!(out < 0.0);
            }
        }
        let rim = ns.iter().find(|n| n.name == "visual:mech:m#rim").unwrap();
        let rmin = rim
            .mesh
            .positions
            .iter()
            .map(radial)
            .fold(f64::INFINITY, min_f64);
        assert!((rmin - want).abs() <= FOOT_M);
    }
}

/// Gates and diverters copy the colliders bound to them by name: the
/// moving node's bounds are theirs exactly; other colliders are ignored.
#[test]
fn req_vis_001_gate_copies_its_bound_colliders() {
    let wall = [
        [0.47f32, 0.93, 0.0],
        [0.47, 1.0, 0.0],
        [0.47, 1.0, 0.035],
        [0.47, 0.93, 0.035],
    ];
    let normals = [[1.0f32, 0.0, 0.0]; 4];
    let idx = [0u32, 1, 2, 0, 2, 3, 0, 1, 99];
    let other = [[0.0f32, 0.0, 0.0], [0.1, 0.0, 0.0], [0.1, 0.1, 0.0]];
    // `bound`: pin_sim binds it; `drawn`: enabled at rest, so copied
    // (#281: a diverter draws only its `.off` colliders at rest).
    for (kind, name, part, bound, drawn) in [
        (MechKind::Gate, "walls[16]", "flap", true, true),
        (MechKind::Gate, "walls[16].on", "flap", true, true),
        (MechKind::Gate, "walls[16].off", "flap", false, false),
        (MechKind::Diverter, "walls[16].off", "blade", true, true),
        (MechKind::Diverter, "walls[16]", "blade", true, false),
        (MechKind::Diverter, "walls[16].on", "blade", true, false),
        (MechKind::Diverter, "walls[16]x", "blade", false, false),
    ] {
        assert_eq!(binds_collider(kind, "walls[16]", name), bound, "{name}");
        assert_eq!(rest_collider(kind, "walls[16]", name), drawn, "{name}");
        let colliders = [
            BoundCollider {
                name,
                positions: &wall,
                normals: &normals,
                indices: &idx,
            },
            BoundCollider {
                name: "walls[2]",
                positions: &other,
                normals: &[],
                indices: &[0, 1, 2],
            },
        ];
        let mut d = def(kind);
        d.id = "walls[16]".into();
        d.position = Some([470.0, 965.0, 0.0]);
        let ns = mech_visual(&d, &MechDefaults::default(), &[], &colliders).unwrap();
        check_mesh(&ns);
        let m = ns
            .iter()
            .find(|n| n.name == format!("mech:walls[16].{part}"))
            .unwrap();
        let (lo, hi) = bounds_of(m.mesh.positions.iter()).unwrap();
        if drawn {
            // The two valid triangles; the bad one is skipped.
            assert_eq!(m.mesh.indices.len(), 6);
            assert_eq!(lo, [0.47f32, 0.93, 0.0].map(f64::from));
            assert_eq!(hi, [0.47f32, 1.0, 0.035].map(f64::from));
            assert_eq!(m.mesh.normals[0], [1.0, 0.0, 0.0]);
        } else {
            assert!(hi[2] <= 0.5e-3, "{kind:?} {name}: flush without colliders");
        }
    }
    assert!(!binds_collider(MechKind::Bumper, "b", "b"));
    // Normals default to +z when the collider has none.
    let lone = [BoundCollider {
        name: "g",
        positions: &other,
        normals: &[],
        indices: &[0, 1, 2],
    }];
    let mut d = def(MechKind::Gate);
    d.id = "g".into();
    let ns = mech_visual(&d, &MechDefaults::default(), &[], &lone).unwrap();
    assert_eq!(ns[0].mesh.normals, vec![[0.0, 0.0, 1.0]; 3]);
    // A bound collider too big to draw is refused, naming the mech.
    let many: Vec<[f32; 3]> = (0..3100).map(|i| [i as f32 * 1e-4, 0.0, 0.0]).collect();
    let tris: Vec<u32> = (0..1100u32).flat_map(|i| [i, i + 1, 0]).collect();
    let big = [BoundCollider {
        name: "g",
        positions: &many,
        normals: &[],
        indices: &tris,
    }];
    let e = mech_visual(&d, &MechDefaults::default(), &[], &big).unwrap_err();
    assert!(e.to_string().contains("3000"), "{e}");
}

/// The pivot of a hanging gate can be well above the playfield, which
/// itself may be on a raised deck. Ignore unreferenced and invalid faces.
#[test]
fn req_vis_002_gate_feet_rest_on_the_bound_deck() {
    let mut gate = def(MechKind::Gate);
    gate.position = Some([200.0, 500.0, 124.0]);
    let wall = BoundCollider {
        name: &gate.id,
        positions: &[
            [0.20, 0.48, 0.060],
            [0.20, 0.52, 0.060],
            [0.20, 0.52, 0.095],
            [0.20, 0.48, 0.095],
            [0.20, 0.48, 0.000],
        ],
        normals: &[],
        indices: &[0, 1, 2, 0, 2, 3, 4, 0, 99],
    };
    for (colliders, floor) in [(&[wall][..], 0.060), (&[][..], 0.124)] {
        let parts = mech_visual(&gate, &MechDefaults::default(), &[], colliders).unwrap();
        let feet = parts.iter().find(|p| p.name.ends_with("#bracket")).unwrap();
        assert_eq!(feet.mesh.indices.len(), 12);
        for p in &feet.mesh.positions {
            assert!((f64::from(p[2]) - floor - Z_DECAL).abs() < SLACK_M, "{p:?}");
        }
    }
}

/// A part bound to the mech (`bind = "<id>"` or `"mechs:<id>"`) gives
/// the main piece its material; otherwise the kit's default.
#[test]
fn bound_parts_give_the_material() {
    let t = apex_table(
        r#"
[[parts]]
id = "black_bumper"
kind = "pop_bumper"
bind = "mechs:bumper_1"
material = "plastic_black"
"#,
    );
    let parts = t
        .part_library()
        .and_then(|lib| t.resolve_parts(&lib))
        .unwrap_or_else(|e| panic!("{e}"));
    let d = MechDefaults::default();
    let mut m = def(MechKind::Bumper);
    m.id = "bumper_1".into();
    let ns = mech_visual(&m, &d, &parts, &[]).unwrap();
    let body = ns.iter().find(|n| n.name.ends_with("#body")).unwrap();
    assert_eq!(body.mesh.material, "plastic_black");
    let plain = nodes(&def(MechKind::Bumper));
    let body = plain.iter().find(|n| n.name.ends_with("#body")).unwrap();
    assert_eq!(body.mesh.material, "plastic_white");
}

/// `table_mech_visuals`: mechs in order (backbox skipped), then magnets,
/// then (#107) the kit-III nodes (here the apex table's wireform
/// `return_wireform`); byte-identical on a second run; errors name
/// `mechs[i]` / `magnets[i]`.
#[test]
fn table_mech_visuals_order_and_errors() {
    let mut t = apex_table("");
    let mut a = def(MechKind::Bumper);
    a.id = "a".into();
    let mut bb = def(MechKind::Bumper);
    bb.id = format!("{BACKBOX_PREFIX}x");
    let mut b = def(MechKind::Vuk);
    b.id = "b".into();
    t.mechs = vec![a, bb, b];
    t.magnets = vec![magnet("mag", [1.0, 2.0, 0.0])];
    let d = MechDefaults::default();
    let out = table_mech_visuals(&t, &d, &[], &[]).unwrap();
    let owners: Vec<&str> = out.iter().map(|n| n.owner.as_str()).collect();
    assert_eq!(
        owners,
        [
            "mech:a",
            "mech:a",
            "mech:a",
            "mech:a",
            "mech:a",
            "mech:b",
            "mech:b",
            "magnet:mag",
            "return_wireform"
        ]
    );
    assert_eq!(table_mech_visuals(&t, &d, &[], &[]).unwrap(), out);
    t.mechs[2].radius = Some(f32::NAN);
    let e = table_mech_visuals(&t, &d, &[], &[]).unwrap_err();
    assert_eq!(e.element, "mechs[2]");
    t.mechs[2].radius = None;
    t.magnets[0].position[2] = f32::INFINITY;
    let e = table_mech_visuals(&t, &d, &[], &[]).unwrap_err();
    assert_eq!(e.element, "magnets[0]");
}

/// Collider shapes: the bounds and the outside distance of the analytic
/// colliders; none for the others.
#[test]
fn collider_bounds_and_distance() {
    let c = MechCollider::Cylinder {
        base: [0.0, 0.0, 0.0],
        radius: 1.0,
        height: 2.0,
    };
    assert_eq!(c.bounds(), Some(([-1.0, -1.0, 0.0], [1.0, 1.0, 2.0])));
    assert_eq!(c.outside_distance([0.5, 0.0, 1.0]), Some(0.0));
    assert_eq!(c.outside_distance([0.0, 0.0, -1.0]), Some(1.0));
    assert_eq!(c.outside_distance([0.0, 0.0, 3.0]), Some(1.0));
    assert_eq!(c.outside_distance([4.0, 0.0, 6.0]), Some(5.0));
    let b = MechCollider::Cuboid {
        center: [0.0; 3],
        axes: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        half: [1.0, 2.0, 3.0],
    };
    let (lo, hi) = b.bounds().unwrap();
    assert_eq!((lo, hi), ([-2.0, -1.0, -3.0], [2.0, 1.0, 3.0]));
    assert_eq!(b.outside_distance([0.0, 4.0, 0.0]), Some(3.0));
    assert_eq!(b.outside_distance([0.5, 0.5, 0.5]), Some(0.0));
    for c in [MechCollider::Bound, MechCollider::None] {
        assert!(c.bounds().is_none() && c.outside_distance([0.0; 3]).is_none());
    }
}

fn kind_strategy() -> impl Strategy<Value = MechKind> {
    (0usize..ALL.len()).prop_map(|i| ALL[i])
}

fn opt_size() -> impl Strategy<Value = Option<f32>> {
    prop_oneof![Just(None), (0.2f32..400.0).prop_map(Some)]
}

fn hostile_f32() -> impl Strategy<Value = Option<f32>> {
    prop_oneof![
        Just(None),
        Just(Some(f32::NAN)),
        Just(Some(f32::INFINITY)),
        Just(Some(f32::NEG_INFINITY)),
        Just(Some(f32::MAX)),
        Just(Some(-0.0)),
        Just(Some(1.0e-30)),
        any::<f32>().prop_map(Some),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Random valid mechs of every kind: deterministic (two runs equal),
    /// finite, indices in range, unit normals, under the vertex budget,
    /// and the footprint and flush rules hold.
    #[test]
    fn random_valid_mechs_are_drawn_on_their_colliders(
        kind in kind_strategy(),
        x in -100.0f32..900.0,
        y in -100.0f32..1500.0,
        z in -50.0f32..150.0,
        angle in prop_oneof![Just(None), (-720.0f32..720.0).prop_map(Some)],
        layer in prop_oneof![Just(None), (0u8..8).prop_map(Some)],
        radius in opt_size(),
        length in opt_size(),
        height in opt_size(),
        thickness in opt_size(),
        stroke in opt_size(),
    ) {
        let mut d = def(kind);
        d.position = Some([x, y, z]);
        d.angle_deg = angle;
        d.layer = layer;
        (d.radius, d.length, d.height, d.thickness, d.stroke) =
            (radius, length, height, thickness, stroke);
        let a = nodes(&d);
        let b = nodes(&d);
        prop_assert_eq!(&a, &b);
        check_mesh(&a);
        check_footprint(&d, &a);
    }

    /// Hostile values never panic: a mech is drawn (finite, in budget) or
    /// refused with an `InvalidMech` naming it.
    #[test]
    fn hostile_mechs_never_panic(
        kind in kind_strategy(),
        p in proptest::array::uniform3(any::<f32>()),
        angle in hostile_f32(),
        layer in prop_oneof![Just(None), any::<u8>().prop_map(Some)],
        radius in hostile_f32(),
        length in hostile_f32(),
        height in hostile_f32(),
        thickness in hostile_f32(),
        stroke in hostile_f32(),
    ) {
        let mut d = def(kind);
        d.position = Some(p);
        d.angle_deg = angle;
        d.layer = layer;
        (d.radius, d.length, d.height, d.thickness, d.stroke) =
            (radius, length, height, thickness, stroke);
        match mech_visual(&d, &MechDefaults::default(), &[], &[]) {
            Ok(ns) => check_mesh(&ns),
            Err(PartsError::InvalidMech { id, .. }) => prop_assert_eq!(id, "m"),
            Err(e) => prop_assert!(false, "{}", e),
        }
    }
}

// ------------------------------------------------------------ #281 rest set

/// A vertical quad collider from `a` to `b` (plan, m), `h` tall.
fn quad(a: [f32; 2], b: [f32; 2], h: f32) -> Vec<[f32; 3]> {
    vec![
        [a[0], a[1], 0.0],
        [b[0], b[1], 0.0],
        [b[0], b[1], h],
        [a[0], a[1], h],
    ]
}

const QUAD: [u32; 6] = [0, 1, 2, 0, 2, 3];

/// The diverter `m` at (200, 400, 0) mm drawn with the named quads.
fn diverter_with(colliders: &[(&str, &[[f32; 3]])]) -> Vec<MechNode> {
    let bound: Vec<BoundCollider<'_>> = colliders
        .iter()
        .map(|(name, positions)| BoundCollider {
            name,
            positions,
            normals: &[],
            indices: &QUAD,
        })
        .collect();
    mech_visual(
        &def(MechKind::Diverter),
        &MechDefaults::default(),
        &[],
        &bound,
    )
    .unwrap_or_else(|e| panic!("{e}"))
}

/// A diverter case: its name, its bound colliders and its expected rest set.
type RestCase<'a> = (&'a str, Vec<(&'a str, &'a [[f32; 3]])>, Vec<&'a [[f32; 3]]>);

/// Plan bounds (m) of `points`.
fn plan_box(points: &[[f32; 3]]) -> ([f64; 2], [f64; 2]) {
    let (lo, hi) = bounds_of(points.iter()).unwrap();
    ([lo[0], lo[1]], [hi[0], hi[1]])
}

/// REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-006 (#281): a diverter's `blade`
/// is the colliders pin_sim enables at rest, its `.off` set only. With
/// `.off` colliders (alone or with `.on` / bare `<id>`) the blade's bounds
/// are the union of the `.off` colliders' within 0.1 mm; with only `.on`
/// or bare `<id>` colliders (the active state) nothing of the mech rises
/// more than `FLUSH_MM` above its floor inside their plan footprint (the
/// ball passes there at rest), and the moving `blade` node still exists for
/// slot binding.
#[test]
fn req_vis_001_req_vis_006_diverter_blade_is_its_rest_set() {
    let off_a = quad([0.19, 0.42], [0.21, 0.43], 0.03);
    let off_b = quad([0.205, 0.40], [0.215, 0.41], 0.025);
    let on = quad([0.2, 0.38], [0.2, 0.42], 0.035);
    let bare = quad([0.18, 0.39], [0.22, 0.39], 0.035);
    let flush_m = f64::from(FLUSH_MM) * 1.0e-3 + SLACK_M;
    let cases: [RestCase<'_>; 6] = [
        ("off only", vec![("m.off", &off_a[..])], vec![&off_a[..]]),
        (
            "two off",
            vec![("m.off", &off_a[..]), ("m.off", &off_b[..])],
            vec![&off_a[..], &off_b[..]],
        ),
        (
            "on and off",
            vec![("m.on", &on[..]), ("m.off", &off_a[..])],
            vec![&off_a[..]],
        ),
        (
            "bare, on and off",
            vec![("m", &bare[..]), ("m.on", &on[..]), ("m.off", &off_b[..])],
            vec![&off_b[..]],
        ),
        ("on only", vec![("m.on", &on[..])], vec![]),
        ("bare only", vec![("m", &bare[..])], vec![]),
    ];
    for (what, colliders, rest) in cases {
        let ns = diverter_with(&colliders);
        check_mesh(&ns);
        let blade = ns
            .iter()
            .find(|n| n.name == "mech:m.blade")
            .unwrap_or_else(|| panic!("{what}: no moving blade node"));
        assert!(blade.moving, "{what}");
        if rest.is_empty() {
            // Nothing above flush over the active-state colliders' plan
            // footprint (and, the drawing being flush, anywhere).
            for (_, c) in &colliders {
                let (lo, hi) = plan_box(c);
                for n in &ns {
                    for p in &n.mesh.positions {
                        let q = p.map(f64::from);
                        let inside = q[0] >= lo[0] - FOOT_M
                            && q[0] <= hi[0] + FOOT_M
                            && q[1] >= lo[1] - FOOT_M
                            && q[1] <= hi[1] + FOOT_M;
                        assert!(
                            !(inside && q[2] > flush_m),
                            "{what}: {} vertex {q:?} above flush in the ball's path",
                            n.name
                        );
                    }
                }
            }
            for n in &ns {
                for p in &n.mesh.positions {
                    assert!(f64::from(p[2]) <= flush_m, "{what}: {} {p:?}", n.name);
                }
            }
        } else {
            let (lo, hi) = bounds_of(blade.mesh.positions.iter()).unwrap();
            let (wlo, whi) = bounds_of(rest.iter().flat_map(|c| c.iter())).unwrap();
            for k in 0..3 {
                assert!(
                    (lo[k] - wlo[k]).abs() <= FOOT_M && (hi[k] - whi[k]).abs() <= FOOT_M,
                    "{what}: blade {lo:?}..{hi:?}, .off union {wlo:?}..{whi:?}"
                );
            }
            // Exactly the rest-set triangles are copied.
            assert_eq!(blade.mesh.indices.len(), 6 * rest.len(), "{what}");
        }
    }
}

/// #281: a gate's rest set is its whole bound set (`<id>`, `<id>.on`),
/// so its flap is unchanged; `rest_collider` is a subset of
/// `binds_collider` and false for every other kind.
#[test]
fn rest_collider_is_the_bound_subset_enabled_at_rest() {
    for kind in ALL {
        for name in ["m", "m.on", "m.off", "m.x", "mx", "m.on.off", "", "n.off"] {
            let rest = rest_collider(kind, "m", name);
            if rest {
                assert!(binds_collider(kind, "m", name), "{kind:?} {name}");
            }
            let want = match kind {
                MechKind::Gate => name == "m" || name == "m.on",
                MechKind::Diverter => name == "m.off",
                _ => false,
            };
            assert_eq!(rest, want, "{kind:?} {name}");
        }
    }
}

/// #281: `binding_mechs` / `is_mech_bound` find the gates and diverters
/// binding a collider, in manifest order, with no prefix confusion
/// (`walls[1]` does not bind `walls[10]`) and never a backbox mech.
#[test]
fn binding_mechs_find_gates_and_diverters_exactly() {
    let mk = |id: &str, kind| {
        let mut d = def(kind);
        d.id = id.into();
        d
    };
    let mechs = vec![
        mk("walls[1]", MechKind::Gate),
        mk("walls[3]", MechKind::Bumper),
        mk("walls[4]", MechKind::Diverter),
        mk("walls[4]", MechKind::Gate),
        mk("tablegen:backbox.walls[5]", MechKind::Gate),
        mk("walls[6].on", MechKind::Gate),
    ];
    let found =
        |name: &str| -> Vec<usize> { binding_mechs(&mechs, name).map(|(i, _)| i).collect() };
    assert_eq!(found("walls[1]"), vec![0]);
    assert!(found("walls[10]").is_empty());
    assert!(found("walls[3]").is_empty(), "a bumper binds nothing");
    assert_eq!(found("walls[4]"), vec![2, 3], "two mechs, manifest order");
    assert_eq!(found("walls[4].off"), vec![2], "a gate has no .off");
    assert!(found("tablegen:backbox.walls[5]").is_empty());
    assert!(found("walls[6]").is_empty());
    assert!(is_mech_bound(&mechs, "walls[1]"));
    assert!(is_mech_bound(&mechs, "walls[1].on"));
    assert!(!is_mech_bound(&mechs, "walls[10]"));
    assert!(!is_mech_bound(&[], "walls[1]"));
}

fn collider_name() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("m"),
        Just("m.on"),
        Just("m.off"),
        Just("m.offx"),
        Just("mm"),
        Just("other"),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// #281 over random collider-name sets: a gate's flap or a diverter's
    /// blade copies exactly its rest-set colliders (triangle count and
    /// bounds), else it is a flush plate; deterministic; never panics.
    #[test]
    fn hinged_moving_node_is_exactly_the_rest_set(
        gate in any::<bool>(),
        set in proptest::collection::vec(
            (collider_name(), 0.1f32..0.3, 0.3f32..0.5, 0.0f32..0.04, 0.001f32..0.06),
            0..6,
        ),
    ) {
        let kind = if gate { MechKind::Gate } else { MechKind::Diverter };
        let meshes: Vec<(&str, Vec<[f32; 3]>)> = set
            .iter()
            .map(|&(n, x, y, dx, h)| (n, quad([x, y], [x + dx, y + 0.01], h)))
            .collect();
        let bound: Vec<BoundCollider<'_>> = meshes
            .iter()
            .map(|(name, positions)| BoundCollider {
                name,
                positions,
                normals: &[],
                indices: &QUAD,
            })
            .collect();
        let mut d = def(kind);
        d.id = "m".into();
        let a = mech_visual(&d, &MechDefaults::default(), &[], &bound).unwrap();
        let b = mech_visual(&d, &MechDefaults::default(), &[], &bound).unwrap();
        prop_assert_eq!(&a, &b);
        check_mesh(&a);
        let part = if gate { "flap" } else { "blade" };
        let node = a.iter().find(|n| n.name == format!("mech:m.{part}"));
        prop_assert!(node.is_some(), "no moving node");
        let node = node.unwrap();
        let rest: Vec<&Vec<[f32; 3]>> = meshes
            .iter()
            .filter(|(n, _)| rest_collider(kind, "m", n))
            .map(|(_, p)| p)
            .collect();
        if rest.is_empty() {
            for p in &node.mesh.positions {
                prop_assert!(f64::from(p[2]) <= f64::from(FLUSH_MM) * 1.0e-3 + SLACK_M);
            }
        } else {
            prop_assert_eq!(node.mesh.indices.len(), 6 * rest.len());
            let got = bounds_of(node.mesh.positions.iter()).unwrap();
            let want = bounds_of(rest.iter().flat_map(|p| p.iter())).unwrap();
            prop_assert_eq!(got, want);
        }
    }
}

// ------------------------------------------------------------ stand-up targets (#282)

/// The apex table with a stand-up mech `su` and a `standup_target` part
/// bound to it with `part_extra` (TOML lines) as its overrides.
fn standup_parts(part_extra: &str) -> Vec<ResolvedPart> {
    let t = apex_table(&format!(
        r#"
[[mechs]]
id = "su"
kind = "standup_target"
position = [200.0, 400.0, 0.0]

[[parts]]
id = "su_face"
kind = "standup_target"
bind = "mechs:su"
{part_extra}
"#
    ));
    t.part_library()
        .and_then(|lib| t.resolve_parts(&lib))
        .unwrap_or_else(|e| panic!("{e}"))
}

fn standup(id: &str) -> MechDef {
    let mut d = def(MechKind::StandupTarget);
    d.id = id.into();
    d
}

/// REQ-VIS-001 / REQ-VIS-002 (#282): a stand-up target's nodes are
/// `mech:<id>.face` (moving, its contact part) and
/// `visual:mech:<id>#base`; its collider is the drop target's raised box
/// (same parameters, same defaults), and the face is exactly that box.
#[test]
fn req_vis_001_standup_face_is_the_collider_box() {
    assert_eq!(moving_parts(MechKind::StandupTarget), ["face"]);
    assert_eq!(contact_parts(MechKind::StandupTarget), ["face"]);
    assert_eq!(static_details(MechKind::StandupTarget), ["base"]);
    let d = MechDefaults::default();
    for angle in [None, Some(0.0), Some(33.0), Some(180.0), Some(301.5)] {
        for size in [(None, None, None), (Some(40.0), Some(20.0), Some(9.0))] {
            let mut s = standup("su");
            s.angle_deg = angle;
            (s.length, s.height, s.thickness) = size;
            let mut drop = s.clone();
            drop.kind = MechKind::DropTarget;
            let rs = resolve_mech(&s, &d).unwrap();
            let rd = resolve_mech(&drop, &d).unwrap();
            assert_eq!(rs.dims, rd.dims);
            assert_eq!(mech_collider(&rs), mech_collider(&rd));
            let ns = nodes(&s);
            let names: Vec<&str> = ns.iter().map(|n| n.name.as_str()).collect();
            assert_eq!(names, ["mech:su.face", "visual:mech:su#base"]);
            assert!(ns[0].moving && !ns[1].moving);
            assert_eq!(ns[0].mesh.material, "plastic_white");
            let face = bounds_of(ns[0].mesh.positions.iter()).unwrap();
            let (clo, chi) = mech_collider(&rs).bounds().unwrap();
            for k in 0..3 {
                assert!((face.0[k] - clo[k]).abs() <= SLACK_M, "{angle:?} {k}");
                assert!((face.1[k] - chi[k]).abs() <= SLACK_M, "{angle:?} {k}");
            }
            // The face's drawing is the drop target's raised face.
            let dn = nodes(&{
                let mut x = drop.clone();
                x.id = "su".into();
                x
            });
            assert_eq!(dn[0].mesh.positions, ns[0].mesh.positions);
            check_mesh(&ns);
            check_footprint(&s, &ns);
        }
    }
}

/// #282: a bound `standup_target` part restyles the face's material; a
/// `shape` other than `rectangle` is an error naming the field (never
/// drawn off the collider or clipped).
#[test]
fn standup_style_material_and_shape() {
    let d = MechDefaults::default();
    let parts = standup_parts(r#"material = "plastic_black""#);
    let ns = mech_visual(&standup("su"), &d, &parts, &[]).unwrap();
    assert_eq!(ns[0].mesh.material, "plastic_black");
    // A part bound to another mech does not restyle this one.
    let other = mech_visual(&standup("other"), &d, &parts, &[]).unwrap();
    assert_eq!(other[0].mesh.material, "plastic_white");
    let parts = standup_parts(r#"overrides = { shape = "rectangle" }"#);
    assert!(mech_visual(&standup("su"), &d, &parts, &[]).is_ok());
    for shape in ["round", "capsule", "dome"] {
        let parts = standup_parts(&format!(r#"overrides = {{ shape = "{shape}" }}"#));
        let e = mech_visual(&standup("su"), &d, &parts, &[]).unwrap_err();
        match &e {
            PartsError::InvalidMech { id, field, message } => {
                assert_eq!((id.as_str(), field.as_str()), ("su", "shape"));
                assert!(message.contains("su_face"), "{message}");
            }
            e => panic!("{e}"),
        }
        let mut t = apex_table("");
        t.mechs = vec![standup("su")];
        let e = table_mech_visuals(&t, &d, &parts, &[]).unwrap_err();
        assert_eq!(e.element, "mechs[0]");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ-VIS-001 / REQ-VIS-006 (#282): over random sizes, angles,
    /// positions and layers the face bounds equal the collider's within
    /// 0.1 mm and no vertex is outside the collider (0.5 mm) unless flush.
    #[test]
    fn req_vis_001_standup_footprint_props(
        length in 0.5f32..500.0,
        height in 0.5f32..500.0,
        thickness in 0.5f32..500.0,
        angle in -720.0f32..720.0,
        x in -2000.0f32..2000.0,
        y in -2000.0f32..2000.0,
        z in -200.0f32..200.0,
        layer in 0u8..8,
    ) {
        let mut s = standup("p");
        (s.length, s.height, s.thickness) = (Some(length), Some(height), Some(thickness));
        s.angle_deg = Some(angle);
        s.position = Some([x, y, z]);
        s.layer = Some(layer);
        let ns = nodes(&s);
        prop_assert_eq!(ns.len(), 2);
        prop_assert!(ns.iter().all(|n| n.layer == layer));
        check_mesh(&ns);
        check_footprint(&s, &ns);
    }

    /// R11 (#282): hostile stand-up sizes never panic; a refused one is an
    /// `InvalidMech` naming the field.
    #[test]
    fn standup_hostile_sizes_never_panic(
        length in hostile_f32(),
        height in hostile_f32(),
        thickness in hostile_f32(),
    ) {
        let mut s = standup("h");
        (s.length, s.height, s.thickness) = (length, height, thickness);
        match mech_visual(&s, &MechDefaults::default(), &[], &[]) {
            Ok(ns) => check_footprint(&s, &ns),
            Err(PartsError::InvalidMech { field, .. }) => {
                prop_assert!(["length", "height", "thickness"].contains(&field.as_str()));
            }
            Err(e) => prop_assert!(false, "{}", e),
        }
    }
}
