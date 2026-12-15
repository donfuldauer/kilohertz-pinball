//! REQ-VIS-001 / REQ-VIS-002 on the shipped tables (SPEC §7.4, issue #106
//! acceptance 2 "Every mech kind in the four tables has a mesh (validator
//! clean)", a Gate A3 precursor) and sim-neutrality (brief requirement 8),
//! Independent Tester, black box. The shipped `layout.toml` + `table.toml`
//! of tables/apex_circuit, feature_lab, greybox and sky_deck are read at
//! test time (read-only) and generated; every `[[mechs]]` entry is drawn
//! with its required parts and footprint, the bundles are validator clean
//! for `mech:*` parts inside the loader's glb budgets, the four tables
//! together cover all ten kinds, and every pre-existing node and the whole
//! `table.toml` are byte-identical to the main-branch generator's output
//! (golden `fixtures/mech_kit/main_nodes.digests`).

#[path = "mech_kit_common.rs"]
mod common;

use common::*;
use pin_assetgen::{TableMeta, cli::parse_palette, generate_kit_for_layout_hd};
use pin_core::schema::table::MechDef;
use pin_tablegen::backbox::build_from_hd;
use pin_tablegen::layout::{GeneratedTable, generate, write_bundle};
use pin_tablegen::parts::{VisualFinding, VisualRule, validate_bundle};
use std::collections::{BTreeMap, BTreeSet};

/// The ids of mechs the playfield generator owns (the backbox's are drawn
/// by the backbox generator and skipped by the validator).
fn playfield_mechs(defs: &[MechDef]) -> impl Iterator<Item = (usize, &MechDef)> {
    defs.iter()
        .enumerate()
        .filter(|(_, d)| !d.id.starts_with("tablegen:backbox."))
}

fn shipped_generated(name: &str) -> GeneratedTable {
    let (l, t) = shipped(name);
    generate(&l, &t).unwrap_or_else(|e| panic!("{name}: generate: {e}"))
}

/// REQ-VIS-001 (issue #106 acceptance 2): the four shipped tables together
/// use all ten mech kinds (a table change cannot silently drop one), and
/// have at least one magnet.
#[test]
fn req_vis_001_shipped_tables_cover_every_mech_kind() {
    let mut kinds = BTreeSet::new();
    let mut magnets = 0;
    for name in SHIPPED {
        let (_, t) = shipped(name);
        kinds.extend(t.mechs.iter().map(|m| format!("{:?}", m.kind)));
        magnets += t.magnets.len();
    }
    let all: BTreeSet<String> = ALL_KINDS.iter().map(|k| format!("{k:?}")).collect();
    assert_eq!(kinds, all, "kinds used by the shipped tables");
    assert!(magnets > 0);
}

/// REQ-VIS-001 / REQ-VIS-002 (brief requirement 7): every `[[mechs]]` entry
/// of each shipped table is drawn with its required parts named exactly
/// (`collider: false`, moving pieces on the mech's layer); every magnet has
/// its cap; each collider-bearing mech's contact bounds equal its
/// collider's within 0.1 mm; the scene loads within the default glb budgets.
#[test]
fn req_vis_001_002_shipped_tables_draw_every_mech_with_its_parts() {
    let mut bad = Vec::new();
    for name in SHIPPED {
        let g = shipped_generated(name);
        let scene = scene_of(&g.glb, name);
        let raw = raw_nodes(&g.glb);
        for (i, def) in playfield_mechs(&g.table.mechs) {
            let layer = def.layer.unwrap_or(0);
            let parts = kind_parts(def.kind);
            for (n, moving) in parts
                .moving
                .iter()
                .map(|p| (moving_node(&def.id, p), true))
                .chain(parts.fixed.iter().map(|d| (static_node(&def.id, d), false)))
            {
                let prims = nodes(&scene, &n);
                if prims.is_empty() {
                    bad.push(format!("{name} mechs[{i}] {:?}: `{n}` missing", def.kind));
                    continue;
                }
                if prims.iter().any(|m| m.extras.collider) {
                    bad.push(format!("{name}: `{n}` is a collider"));
                }
                if moving
                    && prims
                        .iter()
                        .any(|m| m.extras.collision_layer != Some(layer))
                {
                    bad.push(format!("{name}: `{n}` not on layer {layer}"));
                }
                let want = owner(&def.id);
                if raw
                    .iter()
                    .filter(|r| r.name == n)
                    .any(|r| r.extra_str("visual_of") != Some(want.as_str()))
                {
                    bad.push(format!("{name}: `{n}` visual_of is not `{want}`"));
                }
            }
            if let Some(solid) = analytic(def).solid {
                let e = solid.aabb().face_error(&contact_bounds(&scene, def));
                if e > FOOT_MM {
                    bad.push(format!(
                        "{name} mechs[{i}] `{}` {:?}: contact bounds off by {e:.4} mm",
                        def.id, def.kind
                    ));
                }
            }
        }
        for m in &g.table.magnets {
            if !has(&scene, &magnet_node(&m.id)) {
                bad.push(format!("{name}: magnet `{}` has no cap", m.id));
            }
        }
    }
    assert!(bad.is_empty(), "shipped tables:\n{}", bad.join("\n"));
}

fn mech_findings(r: &pin_tablegen::parts::VisualReport) -> Vec<&VisualFinding> {
    r.errors
        .iter()
        .chain(&r.warnings)
        .filter(|f| {
            matches!(
                f.rule,
                VisualRule::UndrawnCollider | VisualRule::ColliderVisualMismatch
            ) && (f.part.starts_with("mech:") || f.part.starts_with("magnet:"))
        })
        .collect()
}

/// A whole bundle of shipped table `name` in `out`: `build_from_hd` (the
/// `build` command) when the table has a backbox layout, else its
/// `build.sh` steps in process: `generate_with_art` + `write_bundle`, the copied
/// sources and `display/*.toml`, and the layout-aware asset kit and scene media.
fn build(name: &str, out: &std::path::Path) {
    let src = shipped_dir(name);
    if src.join("backbox_layout.toml").is_file() {
        build_from_hd(&src, out).unwrap_or_else(|e| panic!("{name}: build: {e}"));
        return;
    }
    let (layout, base) = shipped(name);
    let g = pin_tablegen::generate_with_art(&layout, &base)
        .unwrap_or_else(|e| panic!("{name}: generate_with_art: {e}"));
    write_bundle(&g, out).unwrap_or_else(|e| panic!("{name}: write_bundle: {e}"));
    for f in [
        "rules.lua",
        "backglass.toml",
        "layout.toml",
        "glass.toml",
        "cabinet.toml",
        "rules.wasm",
    ] {
        if src.join(f).is_file() {
            std::fs::copy(src.join(f), out.join(f)).unwrap();
        }
    }
    std::fs::create_dir_all(out.join("display")).unwrap();
    let mut scenes: Vec<_> = std::fs::read_dir(src.join("display"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    scenes.sort();
    for p in scenes {
        std::fs::copy(&p, out.join("display").join(p.file_name().unwrap())).unwrap();
    }
    let meta = TableMeta {
        title: base.meta.name.clone(),
        palette: parse_palette(&base.meta.palette.join(",")).unwrap(),
        seed: 0,
    };
    generate_kit_for_layout_hd(&meta, &layout, &base, out)
        .unwrap_or_else(|e| panic!("{name}: pin_assetgen: {e}"));
}

/// REQ-VIS-001 (issue #106 acceptance 2): each shipped table built whole
/// with the authored art and scene media, then again with its playfield
/// regenerated by `generate`, passes
/// `validate_bundle` (so its glb loads within the loader's budgets) with
/// no UndrawnCollider and no ColliderVisualMismatch for a `mech:*` or
/// `magnet:*` part (DrawnPassThrough belongs to #279 and is ignored).
#[test]
fn req_vis_001_shipped_bundles_have_no_mech_finding() {
    let mut bad = Vec::new();
    for name in SHIPPED {
        let dir = scratch(&format!("shipped_{name}"));
        build(name, &dir.0);
        match validate_bundle(&dir.vfs()) {
            Ok(r) => {
                for f in mech_findings(&r) {
                    bad.push(format!(
                        "{name} (build): [{:?}] {} {}: {}",
                        f.rule, f.part, f.path, f.message
                    ));
                }
            }
            Err(e) => bad.push(format!("{name} (build): validate_bundle: {e}")),
        }
        let g = shipped_generated(name);
        write_bundle(&g, &dir.0).unwrap_or_else(|e| panic!("{name}: write_bundle: {e}"));
        match validate_bundle(&dir.vfs()) {
            Ok(r) => {
                for f in mech_findings(&r) {
                    bad.push(format!(
                        "{name} (generate): [{:?}] {} {}: {}",
                        f.rule, f.part, f.path, f.message
                    ));
                }
            }
            Err(e) => bad.push(format!("{name} (generate): validate_bundle: {e}")),
        }
    }
    assert!(bad.is_empty(), "shipped bundles:\n{}", bad.join("\n"));
}

/// The golden of the main-branch generator: case → (table.toml (len,
/// hash), nodes [(name, hash)]).
type Golden = BTreeMap<String, ((usize, u64), Vec<(String, u64)>)>;

fn golden() -> Golden {
    let text = include_str!("fixtures/mech_kit/main_nodes.digests");
    let mut g = Golden::new();
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
    {
        let f: Vec<&str> = line.split(' ').collect();
        let e = g.entry(f[0].to_owned()).or_insert(((0, 0), Vec::new()));
        let hash = u64::from_str_radix(f[f.len() - 1], 16).unwrap();
        match f[1] {
            "table.toml" => e.0 = (f[2].parse().unwrap(), hash),
            "node" => {
                assert_eq!(f[2].parse::<usize>().unwrap(), e.1.len(), "{line}");
                e.1.push((f[3..f.len() - 1].join(" "), hash));
            }
            other => panic!("golden line kind {other}"),
        }
    }
    g
}

/// Whether node `name` is a parts kit III drawing (issue #107): the tube
/// node `visual:<id>` (and its `visual:<id>#<detail>` nodes) of a wireform
/// spline of the generated table (exact ids: the `visual:<id>` ribbons of
/// guide splines are pre-existing #104 nodes), `visual:lamp:*`,
/// `visual:part:*`, `visual:apron` or `visual:trough_cover`. They are
/// appended after every pre-existing node, so the golden below holds the
/// nodes before them.
fn is_kit3_drawing(name: &str, g: &GeneratedTable) -> bool {
    let Some(rest) = name.strip_prefix("visual:") else {
        return false;
    };
    let owner = rest.split_once('#').map_or(rest, |(o, _)| o);
    owner.starts_with("lamp:")
        || owner.starts_with("part:")
        || owner == "apron"
        || owner == "trough_cover"
        || g.table.splines.iter().any(|s| {
            s.kind == pin_core::schema::table::SplineKind::Wireform
                && !s.id.starts_with("tablegen:")
                && s.id == owner
        })
}

/// REQ-VIS-001 sim-neutrality (brief requirement 8): with mechs drawn, on
/// the fixture and each shipped table, the nodes that are not mech or
/// magnet drawings are exactly the main-branch generator's nodes (names,
/// order, positions, normals, uvs, indices, transforms, materials, extras)
/// and come first; `table.toml` is byte-identical to main's.
#[test]
fn req_vis_001_existing_nodes_and_table_toml_are_unchanged() {
    let golden = golden();
    assert_eq!(golden.len(), 1 + SHIPPED.len());
    let mut bad = Vec::new();
    let mut with_material = 0usize;
    for (case, ((len, hash), want)) in &golden {
        let g = if case == "mech_kit" {
            generated()
        } else {
            shipped_generated(case)
        };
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
            .filter(|(_, m)| !is_mech_drawing(&m.name) && !is_kit3_drawing(&m.name, &g))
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

/// R3 (brief requirement 8): `generate` is byte-identical across two runs
/// (glb and table.toml) on the fixture and every shipped table.
#[test]
fn req_vis_001_generation_is_deterministic() {
    let a = generated();
    let b = generated();
    assert!(a.glb == b.glb && a.table_toml == b.table_toml, "fixture");
    for name in SHIPPED {
        let a = shipped_generated(name);
        let b = shipped_generated(name);
        assert!(a.glb == b.glb, "{name}: glb differs between runs");
        assert_eq!(a.table_toml, b.table_toml, "{name}: table.toml");
    }
}

/// R3 across processes (brief requirement 8): the command line
/// (`pin_tablegen <layout> --table <table> --out <dir>`), run twice in
/// separate processes into fresh folders, writes the fixture's
/// `playfield.glb` and `table.toml` byte-identical to each other and to the
/// in-process `generate`.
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
}
