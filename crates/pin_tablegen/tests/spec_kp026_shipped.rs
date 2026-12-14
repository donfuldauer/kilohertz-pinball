//! REQ-VIS-001 sim neutrality and R3 determinism (SPEC §7.4, issue #107
//! brief requirements 7 and 8), Independent Tester, black box:
//!
//! * On the four shipped tables and the #106 synthetic fixture (the cases
//!   of the read-only golden `fixtures/mech_kit/main_nodes.digests`, taken
//!   from the main-branch generator), every node that is neither a kit II
//!   drawing (`mech:*`, `visual:mech:*`, `visual:magnet:*`) nor a kit III
//!   drawing (contract names) equals the golden (name, order, positions,
//!   normals, uvs, indices, transform, material content, extras) and comes
//!   before every drawing; `table.toml` is byte-identical to main's.
//! * The kit III nodes come after every other node, in the contract's
//!   order (wireform splines in `[[splines]]` order, lamps in `[[lamps]]`
//!   order, `[[parts]]` in order, the apron, the trough cover); the
//!   materials only they use come after every material of an existing
//!   node.
//! * `generate` twice gives byte-identical glb and `table.toml`.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_assets::GltfScene;
use pin_core::schema::TableManifest;
use pin_tablegen::layout::GeneratedTable;
use std::collections::BTreeSet;

fn golden_case(case: &str) -> GeneratedTable {
    if case == "mech_kit" {
        let l = read_layout(&mech_kit_dir().join("layout.toml"));
        let t = read_table(&mech_kit_dir().join("table.toml"));
        gen_ok(&l, &t)
    } else {
        shipped_generated(case)
    }
}

fn is_drawing(name: &str, t: &TableManifest) -> bool {
    is_mech_drawing(name) || kit3_class(name, t).is_some()
}

/// REQ-VIS-001 (brief requirement 7): pre-existing nodes and `table.toml`
/// are unchanged and come first.
#[test]
fn req_vis_001_existing_nodes_and_table_toml_are_unchanged() {
    let golden = golden();
    assert_eq!(golden.len(), 1 + SHIPPED.len(), "golden cases");
    let mut bad = Vec::new();
    let mut with_material = 0usize;
    for (case, ((len, hash), want)) in &golden {
        let g = golden_case(case);
        let mut h = FNV0;
        fnv(&mut h, g.table_toml.as_bytes());
        if (g.table_toml.len(), h) != (*len, *hash) {
            bad.push(format!("{case}: table.toml differs from main"));
        }
        let scene = scene_of(&g.glb, case);
        for m in &scene.meshes {
            match check_material_extra(&scene, m) {
                Ok(some) => with_material += usize::from(some),
                Err(e) => bad.push(format!("{case}: {e}")),
            }
        }
        let kept: Vec<(usize, String, u64)> = scene
            .meshes
            .iter()
            .enumerate()
            .filter(|(_, m)| !is_drawing(&m.name, &g.table))
            .map(|(i, m)| (i, m.name.clone(), node_digest(&scene, m)))
            .collect();
        if kept.len() != want.len() {
            bad.push(format!(
                "{case}: {} pre-existing nodes, main had {}",
                kept.len(),
                want.len()
            ));
        }
        for (k, ((i, n, d), (wn, wd))) in kept.iter().zip(want).enumerate() {
            if *i != k {
                bad.push(format!("{case}: `{n}` at #{i}, main had it at #{k}"));
            }
            if n != wn || d != wd {
                bad.push(format!(
                    "{case} #{k}: `{n}` {d:016x}, main `{wn}` {wd:016x}"
                ));
            }
        }
    }
    assert!(bad.is_empty(), "sim-neutrality:\n{}", bad.join("\n"));
    eprintln!("material extras checked: {with_material}");
    assert!(with_material > 0, "material extra coverage is vacuous");
}

/// The order problems of a scene's kit III nodes.
fn order_problems(tag: &str, scene: &GltfScene, t: &TableManifest) -> Vec<String> {
    let mut bad = Vec::new();
    let classes: Vec<Option<(Group, usize)>> = scene
        .meshes
        .iter()
        .map(|m| kit3_class(&m.name, t))
        .collect();
    let first = classes.iter().position(Option::is_some);
    if let Some(first) = first {
        if let Some(j) = classes[first..].iter().position(Option::is_none) {
            bad.push(format!(
                "{tag}: `{}` (not kit III) comes after kit III node `{}`",
                scene.meshes[first + j].name,
                scene.meshes[first].name
            ));
        }
        let seq: Vec<(Group, usize)> = classes.iter().flatten().copied().collect();
        for (k, w) in seq.windows(2).enumerate() {
            if w[1] < w[0] {
                bad.push(format!(
                    "{tag}: `{}` ({:?}) comes after `{}` ({:?})",
                    scene.meshes[first + k + 1].name,
                    w[1],
                    scene.meshes[first + k].name,
                    w[0]
                ));
            }
        }
        // Materials only kit III nodes use come after every material of a
        // pre-existing node.
        let old: BTreeSet<usize> = scene
            .meshes
            .iter()
            .zip(&classes)
            .filter(|(_, c)| c.is_none())
            .filter_map(|(m, _)| m.material)
            .collect();
        let max_old = old.iter().max().copied();
        for (m, _) in scene
            .meshes
            .iter()
            .zip(&classes)
            .filter(|(_, c)| c.is_some())
        {
            if let (Some(k), Some(mo)) = (m.material, max_old)
                && !old.contains(&k)
                && k < mo
            {
                bad.push(format!(
                    "{tag}: `{}` adds material #{k} before the existing material #{mo}",
                    m.name
                ));
            }
        }
    }
    bad
}

/// REQ-VIS-001 (contract order): on the fixture (every group present) and
/// the shipped tables, kit III nodes come last, in the contract's order;
/// their new materials come after the existing ones. On the fixture each
/// group is non-empty and the lamp and part nodes are those of the lamps
/// with a position (and, for inserts, a part) and of the standalone parts.
#[test]
fn req_vis_001_kit3_nodes_come_last_in_contract_order() {
    let g = generated();
    let scene = scene_of(&g.glb, "order");
    let mut bad = order_problems("fixture", &scene, &g.table);
    let groups: BTreeSet<Group> = scene
        .meshes
        .iter()
        .filter_map(|m| kit3_class(&m.name, &g.table).map(|c| c.0))
        .collect();
    for want in [Group::Wire, Group::Lamp, Group::Part] {
        if !groups.contains(&want) {
            bad.push(format!("fixture: no {want:?} node"));
        }
    }
    let lamps: BTreeSet<String> = scene
        .meshes
        .iter()
        .filter_map(|m| {
            m.name
                .strip_prefix("visual:lamp:")
                .map(|r| r.split('#').next().unwrap().to_owned())
        })
        .collect();
    let want: BTreeSet<String> = [
        "gi_a", "gi_def", "gi_sunk", "fl_a", "fl_def", "ins_a", "ins_b",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    if lamps != want {
        bad.push(format!("fixture lamp nodes {lamps:?}, want {want:?}"));
    }
    let parts: BTreeSet<String> = scene
        .meshes
        .iter()
        .filter_map(|m| {
            m.name
                .strip_prefix("visual:part:")
                .map(|r| r.split('#').next().unwrap().to_owned())
        })
        .collect();
    let want: BTreeSet<String> = g
        .table
        .parts
        .iter()
        .filter(|p| p.bind.is_none())
        .map(|p| p.id.clone())
        .collect();
    if parts != want {
        bad.push(format!("fixture part nodes {parts:?}, want {want:?}"));
    }
    for name in SHIPPED {
        let sg = shipped_generated(name);
        bad.extend(order_problems(name, &scene_of(&sg.glb, name), &sg.table));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The ordering oracle can fail: the fixture's scene with a kit III node
/// moved before a pre-existing node, or two lamp nodes swapped, is
/// rejected.
#[test]
fn req_vis_001_order_oracle_rejects_a_misplaced_node() {
    let g = generated();
    let scene = scene_of(&g.glb, "order_neg");
    assert!(
        order_problems("ok", &scene, &g.table).is_empty(),
        "the generated order must pass first"
    );
    let k = scene
        .meshes
        .iter()
        .position(|m| kit3_class(&m.name, &g.table).is_some())
        .unwrap();
    let mut s = scene.clone();
    let m = s.meshes.remove(k);
    s.meshes.insert(0, m);
    assert!(!order_problems("moved", &s, &g.table).is_empty());
    let mut s = scene.clone();
    let a = s
        .meshes
        .iter()
        .position(|m| m.name == "visual:lamp:gi_a")
        .unwrap();
    let b = s
        .meshes
        .iter()
        .position(|m| m.name == "visual:lamp:fl_a")
        .unwrap();
    s.meshes.swap(a, b);
    assert!(!order_problems("swapped", &s, &g.table).is_empty());
}

/// R3 (brief requirement 8): `generate` twice gives byte-identical glb and
/// `table.toml` on the fixture, the #106 fixture and every shipped table.
#[test]
fn req_vis_001_generation_is_deterministic() {
    let a = generated();
    let b = generated();
    assert!(a.glb == b.glb, "fixture glb differs between runs");
    assert_eq!(a.table_toml, b.table_toml, "fixture table.toml");
    for case in std::iter::once("mech_kit").chain(SHIPPED) {
        let a = golden_case(case);
        let b = golden_case(case);
        assert!(a.glb == b.glb, "{case}: glb differs between runs");
        assert_eq!(a.table_toml, b.table_toml, "{case}: table.toml");
    }
}

/// R3 across processes: the command line run twice into fresh folders
/// writes the fixture's `playfield.glb` and `table.toml` byte-identical to
/// each other and to the in-process `generate`.
#[test]
fn req_vis_001_generation_is_deterministic_across_processes() {
    let g = generated();
    let mut outs = Vec::new();
    for k in 0..2 {
        let out = scratch(&format!("cli_{k}"));
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_pin_tablegen"))
            .arg(fixture_dir().join("layout.toml"))
            .arg("--table")
            .arg(fixture_dir().join("table.toml"))
            .arg("--out")
            .arg(&out.0)
            .output()
            .expect("the pin_tablegen binary runs");
        assert!(
            o.status.success(),
            "run {k}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let glb = std::fs::read(out.0.join("playfield.glb")).unwrap();
        let toml = std::fs::read_to_string(out.0.join("table.toml")).unwrap();
        outs.push((glb, toml));
    }
    assert!(
        outs[0].0 == outs[1].0,
        "playfield.glb differs between processes"
    );
    assert_eq!(outs[0].1, outs[1].1, "table.toml differs between processes");
    assert!(
        outs[0].0 == g.glb,
        "CLI playfield.glb differs from generate()"
    );
    assert_eq!(
        outs[0].1, g.table_toml,
        "CLI table.toml differs from generate()"
    );
}
