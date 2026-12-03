//! REQ-VIS-001 (SPEC §7.4, issue #107 brief requirement 6), Independent
//! Tester, black box: `pin_tablegen::parts::validate_visuals` /
//! `validate_bundle` on kit III drawings.
//!
//! (a) The four shipped tables, built whole: no UndrawnCollider and no
//!     ColliderVisualMismatch at all; the DrawnPassThrough findings (issue
//!     #279's) are exactly those of the same scene with the kit III nodes
//!     stripped, so the new nodes add none.
//! (b) A wireform's `visual:<id>` renamed in place (`visual:` →
//!     `visual_`, same length) gives an UndrawnCollider naming the spline,
//!     file `table.toml`, path `splines[<i>]`.
//! (c) `visual:<id>` shifted 1 mm gives a ColliderVisualMismatch naming the
//!     spline (0.05 mm gives none); a plastic lifted 1 mm one naming
//!     `part:<id>`.
//! (d) The unmodified fixture bundle: no finding of those two rules.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, MeshData};
use pin_tablegen::parts::{
    VisualFinding, VisualReport, VisualRule, validate_bundle, validate_visuals,
};
use std::collections::BTreeSet;

fn show(f: &VisualFinding) -> String {
    format!(
        "[{:?}] part `{}` {}: {}: {}",
        f.rule, f.part, f.file, f.path, f.message
    )
}

/// Every UndrawnCollider and ColliderVisualMismatch (errors and warnings).
fn rule_findings(r: &VisualReport) -> Vec<&VisualFinding> {
    r.errors
        .iter()
        .chain(&r.warnings)
        .filter(|f| {
            matches!(
                f.rule,
                VisualRule::UndrawnCollider | VisualRule::ColliderVisualMismatch
            )
        })
        .collect()
}

fn dump(f: &[&VisualFinding]) -> String {
    f.iter().map(|x| format!("  {}\n", show(x))).collect()
}

/// The DrawnPassThrough findings as (part, message) pairs.
fn pass_through(r: &VisualReport) -> BTreeSet<(String, String)> {
    r.errors
        .iter()
        .chain(&r.warnings)
        .filter(|f| matches!(f.rule, VisualRule::DrawnPassThrough))
        .map(|f| (f.part.clone(), f.message.clone()))
        .collect()
}

/// `f` applied to every primitive called `name`.
fn edit(scene: &GltfScene, name: &str, f: impl Fn(&mut MeshData)) -> GltfScene {
    let mut s = scene.clone();
    let mut n = 0;
    for m in s.meshes.iter_mut().filter(|m| m.name == name) {
        f(m);
        n += 1;
    }
    assert!(n > 0, "no node `{name}`");
    s
}

/// Shifts a primitive's positions by `d` mm.
fn shift(m: &mut MeshData, d: [f32; 3]) {
    for p in &mut m.positions {
        for k in 0..3 {
            p[k] += d[k] * 0.001;
        }
    }
}

/// REQ-VIS-001 (brief requirement 6a, acceptance "validator clean on all
/// tables"): each shipped table built whole passes `validate_bundle` with
/// no UndrawnCollider and no ColliderVisualMismatch; its DrawnPassThrough
/// set equals the one with the kit III nodes stripped.
#[test]
fn req_vis_001_shipped_bundles_are_clean_and_add_no_pass_through() {
    let mut bad = Vec::new();
    for name in SHIPPED {
        let dir = scratch(&format!("shipped_{name}"));
        build_shipped(name, &dir.0);
        let vfs = dir.vfs();
        let r = match validate_bundle(&vfs) {
            Ok(r) => r,
            Err(e) => {
                bad.push(format!("{name}: validate_bundle: {e}"));
                continue;
            }
        };
        let f = rule_findings(&r);
        if !f.is_empty() {
            bad.push(format!("{name}:\n{}", dump(&f)));
        }
        let table = pin_assets::load_table(&vfs).unwrap();
        let scene = pin_assets::load_gltf(&vfs, &table.manifest.meta.playfield_mesh).unwrap();
        let mut stripped = scene.clone();
        stripped
            .meshes
            .retain(|m| kit3_class(&m.name, &table.manifest).is_none());
        let with = pass_through(&validate_visuals(&table, &scene));
        let without = pass_through(&validate_visuals(&table, &stripped));
        if with != pass_through(&r) {
            bad.push(format!(
                "{name}: validate_visuals and validate_bundle disagree on DrawnPassThrough"
            ));
        }
        if with != without {
            bad.push(format!(
                "{name}: the kit III nodes change the DrawnPassThrough set: with {with:?}, without {without:?}"
            ));
        }
    }
    assert!(bad.is_empty(), "shipped bundles:\n{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 6d): the unmodified fixture bundle has
/// no UndrawnCollider and no ColliderVisualMismatch, in memory and through
/// `validate_bundle`.
#[test]
fn req_vis_001_fixture_bundle_has_no_undrawn_or_mismatch_finding() {
    let (b, _g, table, scene) = fixture_bundle("clean");
    let f = rule_findings(&validate_visuals(&table, &scene))
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        f.is_empty(),
        "validate_visuals:\n{}",
        dump(&f.iter().collect::<Vec<_>>())
    );
    let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("validate_bundle: {e}"));
    let f = rule_findings(&r);
    assert!(f.is_empty(), "validate_bundle:\n{}", dump(&f));
}

/// REQ-VIS-001 (brief requirement 6b): for each wireform of the fixture,
/// `visual:<id>` renamed in place in the glb gives an UndrawnCollider with
/// part `<id>`, file `table.toml`, path `splines[<i>]` (and no
/// UndrawnCollider or mismatch for another part).
#[test]
fn req_vis_001_renamed_wireform_node_is_an_undrawn_collider() {
    let g = generated();
    let b = Bundle::with(&g, "renamed");
    let mut bad = Vec::new();
    for (i, def) in wire_ids(&g.table) {
        let glb = rename_in_place(&g.glb, &format!("visual:{}", def.id));
        std::fs::write(b.0.join("playfield.glb"), &glb).unwrap();
        let r = match validate_bundle(&b.vfs()) {
            Ok(r) => r,
            Err(e) => {
                bad.push(format!("`{}`: validate_bundle: {e}", def.id));
                continue;
            }
        };
        let f = rule_findings(&r);
        let hit = f.iter().any(|x| {
            matches!(x.rule, VisualRule::UndrawnCollider)
                && x.part == def.id
                && x.file == "table.toml"
                && x.path == format!("splines[{i}]")
        });
        let other = f.iter().any(|x| x.part != def.id);
        if !hit || other || r.is_ok() {
            bad.push(format!(
                "`visual:{}` renamed: want UndrawnCollider `{}` table.toml splines[{i}], got:\n{}",
                def.id,
                def.id,
                dump(&f)
            ));
        }
    }
    std::fs::write(b.0.join("playfield.glb"), &g.glb).unwrap();
    let f = rule_findings(&validate_bundle(&b.vfs()).unwrap()).len();
    assert_eq!(f, 0, "the restored bundle must be clean");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 6c): `visual:<id>` of each fixture
/// wireform shifted 1 mm (along z, and along x) gives a
/// ColliderVisualMismatch naming the spline; shifted 0.05 mm, none.
#[test]
fn req_vis_001_shifted_wireform_node_is_a_mismatch_naming_the_spline() {
    let (_b, g, table, scene) = fixture_bundle("shifted");
    let mut bad = Vec::new();
    for (_, def) in wire_ids(&g.table) {
        let n = format!("visual:{}", def.id);
        for d in [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0]] {
            let s = edit(&scene, &n, |m| shift(m, d));
            let r = validate_visuals(&table, &s);
            let f = rule_findings(&r);
            let ok = !f.is_empty()
                && f.iter()
                    .any(|x| matches!(x.rule, VisualRule::ColliderVisualMismatch))
                && f.iter().all(|x| x.part == def.id);
            if !ok {
                bad.push(format!(
                    "`{n}` shifted {d:?} mm: want a mismatch naming `{}`:\n{}",
                    def.id,
                    dump(&f)
                ));
            }
            let small = [d[0] * 0.05, d[1] * 0.05, d[2] * 0.05];
            let s = edit(&scene, &n, |m| shift(m, small));
            let f = rule_findings(&validate_visuals(&table, &s))
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            if !f.is_empty() {
                bad.push(format!(
                    "`{n}` shifted {small:?} mm: want no finding:\n{}",
                    dump(&f.iter().collect::<Vec<_>>())
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 6c): a plastic's vertices lifted 1 mm
/// give a ColliderVisualMismatch naming `part:<id>`, for plates at z = 0,
/// 30, a rotated polygon and a capsule.
#[test]
fn req_vis_001_lifted_plastic_is_a_mismatch_naming_the_part() {
    let (_b, _g, table, scene) = fixture_bundle("lifted");
    let mut bad = Vec::new();
    for id in ["pl_z0", "pl_z30", "pl_poly_rot", "pl_capsule"] {
        let n = format!("visual:part:{id}");
        let s = edit(&scene, &n, |m| shift(m, [0.0, 0.0, 1.0]));
        let f = rule_findings(&validate_visuals(&table, &s))
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let want = format!("part:{id}");
        let ok = !f.is_empty()
            && f.iter()
                .any(|x| matches!(x.rule, VisualRule::ColliderVisualMismatch))
            && f.iter().all(|x| x.part == want);
        if !ok {
            bad.push(format!(
                "`{n}` lifted 1 mm: want a mismatch naming `{want}`:\n{}",
                dump(&f.iter().collect::<Vec<_>>())
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 6b, in memory): removing `visual:<id>`
/// of a shipped wireform from the loaded scene gives an UndrawnCollider
/// naming the spline at `splines[<i>]`.
#[test]
fn req_vis_001_shipped_wireform_without_visual_is_undrawn() {
    let mut bad = Vec::new();
    for name in ["greybox", "sky_deck"] {
        let dir = scratch(&format!("undrawn_{name}"));
        build_shipped(name, &dir.0);
        let vfs = dir.vfs();
        let table = pin_assets::load_table(&vfs).unwrap();
        let scene = pin_assets::load_gltf(&vfs, &table.manifest.meta.playfield_mesh).unwrap();
        for (i, def) in wire_ids(&table.manifest) {
            let mut s = scene.clone();
            let n = format!("visual:{}", def.id);
            s.meshes.retain(|m| m.name != n);
            let f = rule_findings(&validate_visuals(&table, &s))
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            let hit = f.iter().any(|x| {
                matches!(x.rule, VisualRule::UndrawnCollider)
                    && x.part == def.id
                    && x.file == "table.toml"
                    && x.path == format!("splines[{i}]")
            });
            if !hit {
                bad.push(format!(
                    "{name} without `{n}`:\n{}",
                    dump(&f.iter().collect::<Vec<_>>())
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
