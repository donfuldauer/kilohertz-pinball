//! #108 KP-027 Independent Tester spec tests (GPU-free), item 6:
//! REQ-VIS-001 (SPEC §7.4) "every collider and mechanism the simulation
//! uses has a visual mesh … a bundle with a collider that has no visual is
//! a validation error", on the four shipped tables.
//!
//! * `TableVisuals::of` of each shipped bundle reports no "missing",
//!   "undrawn" or "unbound" part warning (no undrawn collider reaches the
//!   screen as nothing).
//! * Every `[[mechs]]` entry of the bundle's `table.toml` (cross-checked
//!   against the source `tables/<name>/table.toml`) has at least one node
//!   `mech:<id>.<part>`, `visual:mech:<id>` or `visual:mech:<id>#<detail>`
//!   in the generated `playfield.glb`, read through `pin_assets::load_gltf`.
//!   Include the backbox entrance VUK, which captures on layer zero.
//!   Hardware inside the backbox belongs to its own scene.
//! * Every flipper (not `tablegen:backbox.*`) has its bat node, and every
//!   moving part is bound to a mech (a `mech:<id>.<part>` node whose `<id>`
//!   is no `[[mechs]]` id would be drawn nowhere).

mod spec_kp027_support;

use pin_app::orchestrator::TableVisuals;
use pin_core::schema::table::TableManifest;
use spec_kp027_support::scene::{Role, TableGeom};
use spec_kp027_support::{ALL, Shipped, on_big_stack};

const BACKBOX_PREFIX: &str = "tablegen:backbox.";

fn names(t: Shipped) -> Vec<String> {
    TableGeom::of(t)
        .nodes
        .iter()
        .map(|n| n.name.clone())
        .collect()
}

/// REQ-VIS-001: no part warning from `TableVisuals::of` on any shipped
/// table.
#[test]
fn req_vis_001_visuals_have_no_missing_part_warnings() {
    for t in ALL {
        let warnings = on_big_stack(move || {
            let g = TableGeom::of(t);
            TableVisuals::of(&g.checked).warnings
        });
        let bad: Vec<&String> = warnings
            .iter()
            .filter(|w| {
                let l = w.to_lowercase();
                l.contains("missing") || l.contains("undrawn") || l.contains("unbound")
            })
            .collect();
        assert!(
            bad.is_empty(),
            "{}: TableVisuals::of warns about parts: {bad:?}",
            t.dir_name()
        );
    }
}

/// REQ-VIS-001: every `[[mechs]]` entry is drawn by a node of the generated
/// glTF, and the bundle's mechs are the source table's mechs (same ids, same
/// order) plus generated `tablegen:` entries.
#[test]
fn req_vis_001_every_mech_has_a_drawn_node() {
    for t in ALL {
        let g = TableGeom::of(t);
        let names = names(t);
        let src = std::fs::read_to_string(t.src().join("table.toml")).expect("source table.toml");
        let src = TableManifest::from_toml_str(&src).expect("source table.toml parses");
        let bundle_ids: Vec<&str> = g.manifest.mechs.iter().map(|m| m.id.as_str()).collect();
        let src_ids: Vec<&str> = src.mechs.iter().map(|m| m.id.as_str()).collect();
        let bundle_own: Vec<&str> = bundle_ids
            .iter()
            .copied()
            .filter(|id| !id.starts_with("tablegen:"))
            .collect();
        assert_eq!(
            bundle_own,
            src_ids,
            "{}: the bundle's [[mechs]] differ from tables/{}/table.toml",
            t.dir_name(),
            t.dir_name()
        );
        assert!(!bundle_ids.is_empty(), "{}: no mechs", t.dir_name());
        let mut undrawn = Vec::new();
        for id in &bundle_ids {
            if id.starts_with(BACKBOX_PREFIX) && *id != "tablegen:backbox.vuk" {
                continue;
            }
            let moving = format!("mech:{id}.");
            let whole = format!("visual:mech:{id}");
            let detail = format!("visual:mech:{id}#");
            let drawn = names.iter().any(|n| {
                (n.starts_with(&moving) && !n[moving.len()..].contains('.'))
                    || *n == whole
                    || n.starts_with(&detail)
            });
            if !drawn {
                undrawn.push(*id);
            }
        }
        assert!(
            undrawn.is_empty(),
            "{}: [[mechs]] without a drawn node in playfield.glb: {undrawn:?}",
            t.dir_name()
        );
    }
}

/// REQ-VIS-001 / REQ-VIS-002: every flipper has a drawn bat node; every
/// moving-part node is bound to a `[[mechs]]` entry; every mech of a moving
/// kind has at least one moving part (slot `i` has something to move).
#[test]
fn req_vis_002_bats_and_moving_parts_are_bound() {
    use pin_core::schema::table::MechKind;
    for t in ALL {
        let g = TableGeom::of(t);
        for f in &g.manifest.flippers {
            if f.id.starts_with(BACKBOX_PREFIX) {
                continue;
            }
            assert!(
                g.bats.iter().any(|b| b.name == f.id && !b.nodes.is_empty()),
                "{}: flipper {} has no drawn bat node",
                t.dir_name(),
                f.id
            );
        }
        for (k, n) in g.nodes.iter().enumerate() {
            if n.name.starts_with("mech:") && !n.collider {
                assert!(
                    matches!(g.roles[k], Role::MechPart(_)),
                    "{}: moving node {} is bound to no [[mechs]] entry",
                    t.dir_name(),
                    n.name
                );
            }
        }
        for m in &g.mechs {
            if m.id.starts_with(BACKBOX_PREFIX) && m.id != "tablegen:backbox.vuk" {
                continue;
            }
            let moving = matches!(
                m.kind,
                MechKind::Bumper
                    | MechKind::Sling
                    | MechKind::Kickback
                    | MechKind::DropTarget
                    | MechKind::Spinner
                    | MechKind::Plunger
                    | MechKind::Gate
                    | MechKind::Diverter
                    | MechKind::NewtonBall
            );
            if moving {
                assert!(
                    !m.parts.is_empty(),
                    "{}: mech {} ({:?}) has no moving part node",
                    t.dir_name(),
                    m.id,
                    m.kind
                );
            }
        }
    }
}

/// REQ-VIS-007: the floor triangles must stop at the capture opening.
/// A drawn cup below an intact playfield would remain hidden at all angles.
#[test]
fn req_vis_007_generated_floor_exposes_scoop_and_vuk_interiors() {
    for table in [Shipped::Apex, Shipped::SkyDeck, Shipped::FeatureLab] {
        let v = on_big_stack(move || TableVisuals::of(&TableGeom::of(table).checked));
        let floor = v.meshes.iter().find(|m| m.name == "floor").unwrap();
        let mut count = 0;
        for hole in v
            .parts
            .holes
            .iter()
            .filter(|h| h.layer == 0 && h.floor_m[2] == 0.)
        {
            count += 1;
            let [x, y, _] = hole.floor_m;
            let mut nearest = f32::INFINITY;
            for t in floor.indices.chunks_exact(3) {
                let mut outside = false;
                for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                    let [a, b, _] = floor.positions[t[i] as usize];
                    let [c, d, _] = floor.positions[t[j] as usize];
                    let (dx, dy) = (c - a, d - b);
                    outside |= dx * (y - b) - dy * (x - a) < 0.;
                    let f = (((x - a) * dx + (y - b) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
                    nearest = nearest.min((x - a - f * dx).hypot(y - b - f * dy));
                }
                assert!(outside, "{table:?} floor covers {hole:?}");
            }
            assert!(
                (nearest - hole.radius_m).abs() < 0.0005,
                "{table:?} nearest={nearest} {hole:?}"
            );
        }
        assert!(count > 0);
    }
}
