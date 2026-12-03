//! REQ-VIS-001 (SPEC §7.4, issue #106 brief requirement 6), Independent
//! Tester, black box: `pin_tablegen::parts::validate_visuals` /
//! `validate_bundle` stay clean on a freshly generated fixture with every
//! mech kind; report exactly one UndrawnCollider (`mech:<id>`, `table.toml`,
//! `mechs[<i>]`) when one mech's nodes are all removed; report a
//! ColliderVisualMismatch for a contact node moved 1 mm or scaled by 1.01
//! and none for 0.05 mm; skip `tablegen:backbox.*` mechs and flippers and
//! the kinds still pending; never panic on a mutated glb (R11).
//! DrawnPassThrough is issue #279's rule and is not asserted on here.

#[path = "mech_kit_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, LoadedTable, MeshData, NodeExtras, Vfs, load_table};
use pin_core::schema::TableManifest;
use pin_core::schema::table::{MechKind, SplineDef, SplineKind, SwitchDef, SwitchKind};
use pin_tablegen::layout::{generate, write_bundle};
use pin_tablegen::parts::{
    VISUAL_PREFIX, VISUAL_TOLERANCE_MM, VisualFinding, VisualReport, VisualRule, validate_bundle,
    validate_visuals,
};
use proptest::prelude::*;

// ------------------------------------------------------------------ helpers

fn rule_name(r: &VisualRule) -> &'static str {
    match r {
        VisualRule::UndrawnCollider => "UndrawnCollider",
        VisualRule::ColliderVisualMismatch => "ColliderVisualMismatch",
        VisualRule::DrawnPassThrough => "DrawnPassThrough",
    }
}

fn show(f: &VisualFinding) -> String {
    format!(
        "[{}] part `{}` {}: {}: {}",
        rule_name(&f.rule),
        f.part,
        f.file,
        f.path,
        f.message
    )
}

/// Every finding (errors and warnings) except DrawnPassThrough (#279).
fn findings(r: &VisualReport) -> Vec<&VisualFinding> {
    r.errors
        .iter()
        .chain(&r.warnings)
        .filter(|f| !matches!(f.rule, VisualRule::DrawnPassThrough))
        .collect()
}

fn dump(fs: &[&VisualFinding]) -> String {
    fs.iter().map(|f| format!("  {}\n", show(f))).collect()
}

fn assert_no_finding(what: &str, r: &VisualReport) {
    let f = findings(r);
    assert!(
        f.is_empty(),
        "{what}: expected no finding, got:\n{}",
        dump(&f)
    );
}

/// The scene without every primitive of mech `id`.
fn without_mech(scene: &GltfScene, id: &str) -> GltfScene {
    let mut s = scene.clone();
    let before = s.meshes.len();
    s.meshes.retain(|m| !is_node_of(&m.name, id));
    assert!(s.meshes.len() < before, "fixture has no node of `{id}`");
    s
}

/// `f` applied to every contact primitive of mech `id` (kind `kind`).
fn edit_contact(
    scene: &GltfScene,
    id: &str,
    kind: MechKind,
    f: impl Fn(&mut MeshData),
) -> GltfScene {
    let mut s = scene.clone();
    let names: Vec<String> = kind_parts(kind)
        .contact
        .iter()
        .map(|p| moving_node(id, p))
        .collect();
    let mut n = 0;
    for m in s.meshes.iter_mut().filter(|m| names.contains(&m.name)) {
        f(m);
        n += 1;
    }
    assert!(n > 0, "`{id}` has no contact node");
    s
}

/// Translates a primitive by `d` mm (world).
fn translate(m: &mut MeshData, d: V3) {
    for (t, v) in m.transform[3].iter_mut().zip(d) {
        *t += (v * 0.001) as f32;
    }
}

/// Scales a primitive's world image by `s` about the table origin.
fn scale_world(m: &mut MeshData, s: f32) {
    for col in m.transform.iter_mut() {
        for v in col.iter_mut().take(3) {
            *v *= s;
        }
    }
}

/// Writes `edit(manifest)` to the bundle's table.toml and reloads it.
fn reload(b: &Bundle, table: &LoadedTable, edit: impl FnOnce(&mut TableManifest)) -> LoadedTable {
    let mut m = table.manifest.clone();
    edit(&mut m);
    std::fs::write(b.0.join("table.toml"), m.to_toml_string().unwrap()).unwrap();
    load_table(&Vfs::open(&b.0).unwrap()).unwrap_or_else(|e| panic!("reload: {e}"))
}

/// A flat collider quad (layer `layer`) at `z_mm` over the plan rectangle.
fn quad(name: &str, layer: u8, x: [f32; 2], y: [f32; 2], z_mm: f32) -> MeshData {
    let z = z_mm * 0.001;
    MeshData {
        name: name.into(),
        positions: vec![
            [x[0] * 0.001, y[0] * 0.001, z],
            [x[1] * 0.001, y[0] * 0.001, z],
            [x[1] * 0.001, y[1] * 0.001, z],
            [x[0] * 0.001, y[1] * 0.001, z],
        ],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        uvs: vec![],
        indices: vec![0, 1, 2, 0, 2, 3],
        material: None,
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
        extras: NodeExtras {
            collision_layer: Some(layer),
            collider: true,
            ..NodeExtras::default()
        },
    }
}

// ------------------------------------------------------------------ (a)

/// REQ-VIS-001 (a): the freshly generated fixture (every mech kind, a
/// magnet) gives no UndrawnCollider and no ColliderVisualMismatch, in memory
/// and as a bundle.
#[test]
fn req_vis_001_generated_fixture_with_every_mech_kind_is_clean() {
    assert_eq!(VISUAL_PREFIX, "visual:");
    assert!((VISUAL_TOLERANCE_MM - 0.5).abs() < 1e-6);
    let (b, _g, table, scene) = fixture_bundle("clean");
    assert_no_finding("validate_visuals", &validate_visuals(&table, &scene));
    let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("validate_bundle: {e}"));
    assert_no_finding("validate_bundle", &r);
}

// ------------------------------------------------------------------ (b)

/// REQ-VIS-001 (b): removing every node of one mech gives exactly one
/// finding, an UndrawnCollider with part `mech:<id>`, file `table.toml`,
/// path `mechs[<i>]`; for each mech of the fixture in turn (every kind), in
/// memory and through a re-serialised bundle (`validate_bundle`).
#[test]
fn req_vis_001_undrawn_mech_is_one_undrawn_collider_naming_it() {
    let (b, g, table, scene) = fixture_bundle("undrawn");
    let mut bad = Vec::new();
    for (i, def) in g.table.mechs.iter().enumerate() {
        let r = validate_visuals(&table, &without_mech(&scene, &def.id));
        let f = findings(&r);
        let ok = f.len() == 1
            && matches!(f[0].rule, VisualRule::UndrawnCollider)
            && f[0].part == owner(&def.id)
            && f[0].file == "table.toml"
            && f[0].path == format!("mechs[{i}]")
            && !r.is_ok();
        if !ok {
            bad.push(format!(
                "mechs[{i}] `{}` ({:?}) removed:\n{}",
                def.id,
                def.kind,
                dump(&f)
            ));
        }
    }

    // Through the bundle: the glb generated without mech i (every other
    // node identical) beside the full table.toml, for each mech in turn.
    let full = g.table_toml.clone();
    for (i, def) in g.table.mechs.iter().enumerate() {
        let mut fewer = base_table();
        fewer.mechs.retain(|m| m.id != def.id);
        let gi = generate(&layout(), &fewer).unwrap_or_else(|e| panic!("generate: {e}"));
        write_bundle(&gi, &b.0).unwrap_or_else(|e| panic!("write_bundle: {e}"));
        std::fs::write(b.0.join("table.toml"), &full).unwrap();
        let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("validate_bundle: {e}"));
        let f = findings(&r);
        let ok = f.len() == 1
            && matches!(f[0].rule, VisualRule::UndrawnCollider)
            && f[0].part == owner(&def.id)
            && f[0].file == "table.toml"
            && f[0].path == format!("mechs[{i}]");
        if !ok {
            bad.push(format!(
                "bundle without mechs[{i}] `{}` ({:?}):\n{}",
                def.id,
                def.kind,
                dump(&f)
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ (c)

/// REQ-VIS-001 (c): the contact nodes of a collider-bearing mech translated
/// by 1 mm (along x, y and z) or scaled by 1.01 about the table origin give
/// a ColliderVisualMismatch naming the mech (and only that mech);
/// translated by 0.05 mm they give no finding.
#[test]
fn req_vis_001_moved_contact_node_is_a_mismatch_naming_the_mech() {
    let (_b, g, table, scene) = fixture_bundle("mismatch");
    let mut bad = Vec::new();
    for def in g.table.mechs.iter().filter(|m| kind_parts(m.kind).collider) {
        let mut cases: Vec<(String, GltfScene, bool)> = Vec::new();
        for (axis, d) in [
            ("x", [1.0, 0.0, 0.0]),
            ("y", [0.0, -1.0, 0.0]),
            ("z", [0.0, 0.0, 1.0]),
        ] {
            cases.push((
                format!("+1 mm {axis}"),
                edit_contact(&scene, &def.id, def.kind, |m| translate(m, d)),
                true,
            ));
            cases.push((
                format!("+0.05 mm {axis}"),
                edit_contact(&scene, &def.id, def.kind, |m| translate(m, scale(d, 0.05))),
                false,
            ));
        }
        cases.push((
            "scaled 1.01".into(),
            edit_contact(&scene, &def.id, def.kind, |m| scale_world(m, 1.01)),
            true,
        ));
        for (what, s, mismatch) in cases {
            let r = validate_visuals(&table, &s);
            let f = findings(&r);
            let fine = if mismatch {
                !f.is_empty()
                    && f.iter().all(|x| {
                        matches!(x.rule, VisualRule::ColliderVisualMismatch)
                            && x.part == owner(&def.id)
                            && x.message.contains(&def.id)
                    })
            } else {
                f.is_empty()
            };
            if !fine {
                bad.push(format!(
                    "{} ({:?}) contact {what}: want {}:\n{}",
                    def.id,
                    def.kind,
                    if mismatch {
                        "a mismatch naming it"
                    } else {
                        "no finding"
                    },
                    dump(&f)
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ (d)

/// REQ-VIS-001 (d): a `tablegen:backbox.*` mech and flipper need no visual;
/// a plain undrawn mech beside them is still reported.
#[test]
fn req_vis_001_backbox_mechs_and_flippers_are_skipped() {
    let (b, _g, table, scene) = fixture_bundle("backbox");
    let mut bb_mech = mech(
        "tablegen:backbox.bumper",
        MechKind::Bumper,
        [100.0, 100.0, 0.0],
    );
    bb_mech.layer = Some(4);
    let bb_sling = mech(
        "tablegen:backbox.sling",
        MechKind::Sling,
        [150.0, 100.0, 0.0],
    );
    let mut bb_flipper = table.manifest.flippers[0].clone();
    bb_flipper.id = "tablegen:backbox.left".into();
    let t = reload(&b, &table, |m| {
        m.mechs.push(bb_mech.clone());
        m.mechs.push(bb_sling.clone());
        m.flippers.push(bb_flipper.clone());
    });
    assert_no_finding("backbox mechs and flipper", &validate_visuals(&t, &scene));
    let plain = mech("plain_sling", MechKind::Sling, [150.0, 100.0, 0.0]);
    let t = reload(&b, &table, |m| {
        m.mechs.push(bb_mech);
        m.mechs.push(plain);
    });
    let r = validate_visuals(&t, &scene);
    let f = findings(&r);
    assert!(
        f.len() == 1 && f[0].part == "mech:plain_sling",
        "only the plain mech:\n{}",
        dump(&f)
    );
}

// ------------------------------------------------------------------ (e)

/// REQ-VIS-001 (e): the kinds still pending never produce a finding: the
/// floor, a generated deck and ramp (layout `[[decks]]`, `[[ramps]]` over a
/// wireform spline), a hand-authored wireform, trough switches, and a deck
/// collider node added to the scene; all with every mech kind present.
#[test]
fn req_vis_001_pending_kinds_never_produce_a_finding() {
    let mut lay = layout();
    let deck_toml = r#"
schema_version = 1
[playfield]
width = 514.0
length = 1070.0
wall_height = 28.0
[[decks]]
layer = 1
z = 65.0
outline = [[300.0, 700.0], [400.0, 700.0], [400.0, 790.0], [300.0, 790.0]]
material = "acrylic"
[[ramps]]
spline = "ramp_r"
entry_width = 60.0
"#;
    let extra = pin_tablegen::layout::parse_layout(deck_toml).unwrap();
    lay.decks.extend(extra.decks);
    lay.ramps.extend(extra.ramps);
    let mut base = base_table();
    base.splines.push(SplineDef {
        id: "ramp_r".into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge: Some(19.0),
        points: vec![
            [200.0, 380.0, 80.0],
            [260.0, 400.0, 85.0],
            [320.0, 450.0, 90.0],
        ],
        roll_deg: None,
    });
    base.splines.push(SplineDef {
        id: "wire_w".into(),
        kind: SplineKind::Wireform,
        layer: 2,
        gauge: Some(19.0),
        points: vec![
            [180.0, 860.0, 120.0],
            [230.0, 900.0, 120.0],
            [300.0, 920.0, 120.0],
        ],
        roll_deg: None,
    });
    for (k, x) in [(0u16, 230.0f32), (1, 280.0)] {
        base.switches.push(SwitchDef {
            id: format!("trough_{k}"),
            number: 60 + k,
            kind: SwitchKind::Trough,
            layer: 0,
            position: Some([x, 30.0, 0.0]),
            radius: Some(20.0),
        });
    }
    let g = generate(&lay, &base).unwrap_or_else(|e| panic!("generate: {e}"));
    let b = Bundle::with(&g, "pending");
    let (table, scene) = b.load();
    assert!(has(&scene, "floor"));
    assert_no_finding(
        "pending kinds (generated)",
        &validate_visuals(&table, &scene),
    );
    let mut s = scene.clone();
    s.meshes
        .push(quad("decks[9]", 2, [180.0, 300.0], [860.0, 930.0], 150.0));
    assert_no_finding("pending kinds (deck node)", &validate_visuals(&table, &s));
    let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("validate_bundle: {e}"));
    assert_no_finding("pending kinds (bundle)", &r);
}

// ------------------------------------------------------------------ R11

/// R11: `validate_bundle` and the glb loader on the fixture's glb with
/// bytes flipped at random (bounded, deterministic) return Ok or Err and
/// never panic; `validate_visuals` on whatever loads never panics.
#[test]
fn req_vis_001_mutated_glb_never_panics() {
    let g = generated();
    let b = Bundle::with(&g, "mutated");
    let glb = g.glb.clone();
    let len = glb.len();
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig {
        cases: 48,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x1060_00f1),
        failure_persistence: None,
        ..ProptestConfig::default()
    });
    let strategy = proptest::collection::vec((0..len, any::<u8>(), any::<bool>()), 1..24);
    runner
        .run(&strategy, |flips| {
            let mut bytes = glb.clone();
            for (at, v, header) in flips {
                // Half the flips land in the header and JSON chunk, where
                // the loader's checks are.
                let at = if header { at % 4096.min(len) } else { at };
                bytes[at] ^= v | 1;
            }
            std::fs::write(b.0.join("playfield.glb"), &bytes).unwrap();
            let _ = validate_bundle(&b.vfs());
            if let Ok(scene) = try_scene_of(&bytes, "mutated_scene") {
                let vfs = b.vfs();
                if let Ok(table) = load_table(&vfs) {
                    let _ = validate_visuals(&table, &scene);
                }
            }
            Ok(())
        })
        .unwrap();
    // Truncations of the glb.
    for cut in [0, 12, 19, 20, 100, len / 2, len - 1] {
        std::fs::write(b.0.join("playfield.glb"), &glb[..cut]).unwrap();
        assert!(validate_bundle(&b.vfs()).is_err(), "truncated at {cut}");
    }
}
