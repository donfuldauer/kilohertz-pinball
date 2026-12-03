//! REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007 (SPEC §7.4, issue #106),
//! Independent Tester, black box: the generator draws every `MechKind`
//! (VUK scoops and saucers included) and every magnet under the naming
//! contract of the brief (`mech:<id>.<part>` moving pieces on the mech's
//! layer, `visual:mech:<id>#<detail>` static pieces, `visual_of` extras, no
//! collider), appended after every pre-existing node in `[[mechs]]` order
//! then magnets; the dynamic mesh slots follow `[[mechs]]` order; a VUK cup
//! sinks below the playfield; VUKs, magnets and the Newton rail stay flush.

#[path = "mech_kit_common.rs"]
mod common;

use common::*;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::table::{MechDef, MechKind};
use std::collections::{BTreeMap, BTreeSet};

/// The fixture's node table: name → raw glb nodes with that name.
fn raw_by_name(glb: &[u8]) -> BTreeMap<String, Vec<RawNode>> {
    let mut m: BTreeMap<String, Vec<RawNode>> = BTreeMap::new();
    for n in raw_nodes(glb) {
        m.entry(n.name.clone()).or_default().push(n);
    }
    m
}

/// Checks the naming contract of one mech; returns the problems found.
fn check_mech_nodes(
    def: &MechDef,
    scene: &pin_assets::GltfScene,
    raw: &BTreeMap<String, Vec<RawNode>>,
) -> Vec<String> {
    let mut bad = Vec::new();
    let parts = kind_parts(def.kind);
    let layer = def.layer.unwrap_or(0);
    let want_owner = owner(&def.id);
    for (name, moving) in parts
        .moving
        .iter()
        .map(|p| (moving_node(&def.id, p), true))
        .chain(parts.fixed.iter().map(|d| (static_node(&def.id, d), false)))
    {
        let prims = nodes(scene, &name);
        if prims.is_empty() {
            bad.push(format!(
                "{} ({:?}): node `{name}` missing",
                def.id, def.kind
            ));
            continue;
        }
        for m in &prims {
            if m.extras.collider {
                bad.push(format!("`{name}`: collider must be false"));
            }
            if moving && m.extras.collision_layer != Some(layer) {
                bad.push(format!(
                    "`{name}`: collision layer {:?}, want Some({layer})",
                    m.extras.collision_layer
                ));
            }
            if m.positions.is_empty() || m.indices.len() < 3 {
                bad.push(format!("`{name}`: no triangles"));
            }
        }
        for r in raw.get(&name).map(Vec::as_slice).unwrap_or(&[]) {
            if r.extra_str("visual_of") != Some(want_owner.as_str()) {
                bad.push(format!(
                    "`{name}`: visual_of {:?}, want {want_owner:?}",
                    r.extras.get("visual_of")
                ));
            }
        }
    }
    // The moving pieces carry no `visual:` prefix.
    for p in parts.moving {
        let wrong = format!("visual:mech:{}.{p}", def.id);
        if has(scene, &wrong) {
            bad.push(format!(
                "`{wrong}`: a moving piece must not carry `visual:`"
            ));
        }
    }
    bad
}

/// REQ-VIS-001 / REQ-VIS-002 (brief requirement 1): every mech of the
/// fixture (one of each of the ten kinds, a scoop and a saucer) has all its
/// required moving and static nodes, named exactly, with `collider: false`,
/// the mech's layer on moving pieces and `visual_of = mech:<id>`; the
/// magnet has `visual:magnet:<id>#cap` (no collider, `visual_of =
/// magnet:<id>`) and no moving slot node.
#[test]
fn req_vis_001_002_every_mech_kind_is_drawn_with_its_named_parts() {
    let g = generated();
    let base = base_table();
    let kinds: BTreeSet<String> = base.mechs.iter().map(|m| format!("{:?}", m.kind)).collect();
    assert_eq!(
        kinds.len(),
        ALL_KINDS.len(),
        "fixture covers every kind: {kinds:?}"
    );
    let scene = scene_of(&g.glb, "names");
    let raw = raw_by_name(&g.glb);
    let mut bad = Vec::new();
    for def in &base.mechs {
        bad.extend(check_mech_nodes(def, &scene, &raw));
    }
    for m in &base.magnets {
        let name = magnet_node(&m.id);
        let prims = nodes(&scene, &name);
        if prims.is_empty() {
            bad.push(format!("magnet {}: node `{name}` missing", m.id));
        }
        if prims.iter().any(|p| p.extras.collider) {
            bad.push(format!("`{name}`: collider must be false"));
        }
        let want = format!("magnet:{}", m.id);
        for r in raw.get(&name).map(Vec::as_slice).unwrap_or(&[]) {
            if r.extra_str("visual_of") != Some(want.as_str()) {
                bad.push(format!(
                    "`{name}`: visual_of {:?}",
                    r.extras.get("visual_of")
                ));
            }
        }
        if scene
            .meshes
            .iter()
            .any(|s| s.name.starts_with(&format!("magnet:{}", m.id)))
        {
            bad.push(format!("magnet {}: a magnet has no moving slot node", m.id));
        }
    }
    assert!(bad.is_empty(), "naming contract:\n{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 1): the mech and magnet drawings are
/// appended after every pre-existing node, in `[[mechs]]` order then
/// `[[magnets]]` order; every drawing node belongs to exactly one mech or
/// magnet of the table; two mechs never share a node name.
#[test]
fn req_vis_001_mech_nodes_follow_existing_nodes_in_mechs_then_magnets_order() {
    let g = generated();
    let base = base_table();
    let order = raw_nodes(&g.glb);
    let n_mechs = base.mechs.len();
    let mut first_drawing = None;
    let mut last_owner = 0usize;
    let mut owners_of: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    for (i, node) in order.iter().enumerate().filter(|(_, n)| n.has_mesh) {
        if !is_mech_drawing(&node.name) {
            assert!(
                first_drawing.is_none(),
                "pre-existing node `{}` (#{i}) after the first mech drawing (#{})",
                node.name,
                first_drawing.unwrap_or(0)
            );
            continue;
        }
        first_drawing.get_or_insert(i);
        let owners: Vec<usize> = base
            .mechs
            .iter()
            .enumerate()
            .filter(|(_, m)| is_node_of(&node.name, &m.id))
            .map(|(k, _)| k)
            .chain(
                base.magnets
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| is_node_of_magnet(&node.name, &m.id))
                    .map(|(k, _)| n_mechs + k),
            )
            .collect();
        assert_eq!(owners.len(), 1, "node `{}` owners {owners:?}", node.name);
        owners_of
            .entry(node.name.clone())
            .or_default()
            .insert(owners[0]);
        assert!(
            owners[0] >= last_owner,
            "node `{}` (owner {}) after a node of owner {last_owner}",
            node.name,
            owners[0]
        );
        last_owner = owners[0];
    }
    assert!(first_drawing.is_some(), "no mech drawing at all");
    for (name, o) in &owners_of {
        assert_eq!(o.len(), 1, "`{name}` shared by owners {o:?}");
    }
    // Every mech and magnet appears.
    let seen: BTreeSet<usize> = owners_of.values().flatten().copied().collect();
    let all: BTreeSet<usize> = (0..n_mechs + base.magnets.len()).collect();
    assert_eq!(seen, all, "every mech and magnet is drawn");
}

/// REQ-VIS-002 (brief requirement 5, Appendix A slot convention): the
/// generated manifest keeps `[[mechs]]` in base order (slot `i` = the i-th
/// entry, at most 64 slots); every mech with a moving part has all its
/// moving nodes, named after the slot's own id; ids are distinct.
#[test]
fn req_vis_002_dynamic_slots_follow_mechs_order() {
    let g = generated();
    let base = base_table();
    let ids: Vec<&str> = g.table.mechs.iter().map(|m| m.id.as_str()).collect();
    let want: Vec<&str> = base.mechs.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, want, "slot order");
    assert!(ids.len() <= 64);
    let distinct: BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(distinct.len(), ids.len());
    let scene = scene_of(&g.glb, "slots");
    for (slot, def) in g.table.mechs.iter().enumerate() {
        for part in kind_parts(def.kind).moving {
            let name = moving_node(&def.id, part);
            assert!(
                has(&scene, &name),
                "slot {slot} ({}): `{name}` missing",
                def.id
            );
        }
        // No node of this slot is named after another slot's id.
        for (other, o) in g.table.mechs.iter().enumerate() {
            if other != slot {
                for part in kind_parts(def.kind).moving {
                    assert!(
                        !(is_node_of(&moving_node(&def.id, part), &o.id)),
                        "slot {slot} node shared with slot {other}"
                    );
                }
            }
        }
    }
}

/// The VUK sweep: capture radius and position overrides, layers 0..2.
fn vuk_sweep() -> Vec<MechDef> {
    let mut v = Vec::new();
    for (i, (r, layer)) in [
        (None, 0u8),
        (Some(8.0f32), 0),
        (Some(18.0), 1),
        (Some(25.0), 2),
        (Some(12.0), 0),
        (Some(30.0), 1),
    ]
    .into_iter()
    .enumerate()
    {
        let z = 40.0 * f32::from(layer);
        let mut d = mech(
            &format!("vuk_{i}"),
            MechKind::Vuk,
            [80.0 + 70.0 * i as f32, 300.0 + 90.0 * i as f32, z],
        );
        d.radius = r;
        d.layer = Some(layer);
        d.angle_deg = Some(ANGLES[i]);
        v.push(d);
    }
    v
}

/// REQ-VIS-007 (brief requirement 4): a VUK's `cup` lies below the
/// playfield (top at most 0.1 mm above the mech's playfield z), reaches at
/// least 27 mm below it, and its hole radius (largest plan distance of the
/// cup from the VUK position) is the capture radius (default 12 mm) within
/// 0.1 mm: on the fixture's scoop and saucer and across a radius, position
/// and layer sweep.
#[test]
fn req_vis_007_vuk_cup_sinks_below_the_playfield_at_the_capture_radius() {
    let cases = [(base_table().mechs, generated().glb), {
        let t = table_with(vuk_sweep(), vec![]);
        let g = gen_ok(&sweep_layout(), &t);
        (t.mechs, g.glb)
    }];
    let mut bad = Vec::new();
    let mut n = 0;
    for (mechs, glb) in &cases {
        let scene = scene_of(glb, "vuk");
        for def in mechs.iter().filter(|m| m.kind == MechKind::Vuk) {
            n += 1;
            let geo = analytic(def);
            let cup = node_vertices(&scene, &static_node(&def.id, "cup"));
            if cup.is_empty() {
                bad.push(format!("{}: no cup", def.id));
                continue;
            }
            let pz = geo.pos[2];
            let top = cup.iter().map(|p| p[2]).fold(f64::NEG_INFINITY, max_f64);
            let bottom = cup.iter().map(|p| p[2]).fold(f64::INFINITY, min_f64);
            let r = cup
                .iter()
                .map(|p| libm::hypot(p[0] - geo.pos[0], p[1] - geo.pos[1]))
                .fold(0.0, max_f64);
            if top - pz > FOOT_MM {
                bad.push(format!(
                    "{}: cup top {:.3} mm above the playfield",
                    def.id,
                    top - pz
                ));
            }
            if pz - bottom < 27.0 - FOOT_MM {
                bad.push(format!("{}: cup only {:.3} mm deep", def.id, pz - bottom));
            }
            if (r - geo.vuk_radius).abs() > FOOT_MM {
                bad.push(format!(
                    "{}: hole radius {r:.3} mm, capture radius {}",
                    def.id, geo.vuk_radius
                ));
            }
        }
    }
    assert!(n >= 8, "VUK cases: {n}");
    assert!(bad.is_empty(), "VUK cups:\n{}", bad.join("\n"));
}

/// REQ-VIS-006 as applied (brief requirement 3): VUKs (rim and cup), magnet
/// caps and the Newton ball's rail are never more than 0.5 mm above the
/// playfield z of their mech (nothing a ball could roll into).
#[test]
fn req_vis_006_vuk_magnet_and_newton_rail_stay_flush() {
    let g = generated();
    let base = base_table();
    let scene = scene_of(&g.glb, "flush");
    let mut bad = Vec::new();
    let mut checked = 0;
    let mut check = |name: String, pz: f64| {
        let v = node_vertices(&scene, &name);
        if v.is_empty() {
            bad.push(format!("`{name}` missing"));
            return;
        }
        checked += 1;
        let top = v.iter().map(|p| p[2]).fold(f64::NEG_INFINITY, max_f64);
        if top - pz > TOL_MM {
            bad.push(format!("`{name}`: {:.3} mm above the playfield", top - pz));
        }
    };
    for def in &base.mechs {
        let pz = analytic(def).pos[2];
        match def.kind {
            MechKind::Vuk => {
                let names: BTreeSet<String> = mech_meshes(&scene, &def.id)
                    .iter()
                    .map(|m| m.name.clone())
                    .collect();
                if names.is_empty() {
                    check(static_node(&def.id, "cup"), pz);
                }
                for n in names {
                    check(n, pz);
                }
            }
            MechKind::NewtonBall => check(static_node(&def.id, "rail"), pz),
            _ => {}
        }
    }
    for m in &base.magnets {
        check(magnet_node(&m.id), f64::from(m.position[2]));
    }
    assert!(checked >= 4, "checked {checked} nodes");
    assert!(bad.is_empty(), "flush parts:\n{}", bad.join("\n"));
}
