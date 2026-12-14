//! REQ-VIS-001 and REQ-VIS-006 (SPEC §7.4, issue #104 acceptance 2),
//! Independent Tester, black box: `pin_tablegen validate`
//! (`clearance::validate_cli_output`) fails a bundle with an undrawn collider
//! and one with a ramp through a drawn wall, naming the part; a clean bundle
//! still prints `clearance ok (0 warnings)`; the four shipped tables'
//! sources generate bundles with no visual finding and the old collider
//! nodes.

#[path = "parts_kit_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, LoadedTable, Vfs, load_gltf, load_table};
use pin_core::schema::TableManifest;
use pin_core::schema::table::{SplineDef, SplineKind};
use pin_tablegen::clearance::validate_cli_output;
use pin_tablegen::layout::{CliError, generate, parse_layout, write_bundle};
use pin_tablegen::parts::{VisualRule, is_mech_bound, validate_bundle, validate_visuals};
use std::path::{Path, PathBuf};

/// Replaces every `"from"` (quoted) in `file` by `"to"` of the same length,
/// so a binary glTF's chunk lengths stay valid. Returns the count.
fn rename_in_glb(file: &Path, from: &str, to: &str) -> usize {
    assert_eq!(from.len(), to.len());
    let mut bytes = std::fs::read(file).unwrap();
    let pat = format!("\"{from}\"").into_bytes();
    let rep = format!("\"{to}\"").into_bytes();
    let mut n = 0;
    let mut i = 0;
    while i + pat.len() <= bytes.len() {
        if bytes[i..i + pat.len()] == pat[..] {
            bytes[i..i + pat.len()].copy_from_slice(&rep);
            n += 1;
            i += pat.len();
        } else {
            i += 1;
        }
    }
    std::fs::write(file, bytes).unwrap();
    n
}

fn failed_text(r: Result<(String, Vec<String>), CliError>) -> String {
    match r {
        Err(CliError::Failed(text)) => text,
        Err(CliError::Usage(u)) => panic!("expected a validation failure, got usage: {u}"),
        Ok((out, w)) => panic!("expected a validation failure, got ok: {out} {w:?}"),
    }
}

/// REQ-VIS-001 acceptance 2: a bundle whose playfield.glb lost the
/// `visual:posts[0]` node fails `pin_tablegen validate` with a
/// `file: path: message` line naming `posts[0]`.
#[test]
fn req_vis_001_validate_cli_rejects_an_undrawn_collider_naming_the_part() {
    let b = Bundle::with(&generated(), "cli_undrawn");
    let renamed = rename_in_glb(
        &b.0.join("playfield.glb"),
        "visual:posts[0]",
        "visual_posts[0]",
    );
    assert!(
        renamed >= 1,
        "the generated glb has no `visual:posts[0]` node"
    );
    let (_t, scene) = b.load();
    assert!(!has(&scene, "visual:posts[0]") && has(&scene, "posts[0]"));
    let text = failed_text(validate_cli_output(&b.arg()));
    assert!(text.contains("posts[0]"), "{text}");
    assert!(
        text.lines().any(|l| l.contains("posts[0]")
            && (l.contains("table.toml") || l.contains("playfield.glb"))
            && l.matches(": ").count() >= 2),
        "expected a `file: path: message` line naming posts[0]:\n{text}"
    );
    // The command-line binary agrees (exit code 1).
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_pin_tablegen"))
        .arg("validate")
        .arg(&b.0)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(all.contains("posts[0]"), "{all}");
}

/// REQ-VIS-001: the clean generated fixture still validates:
/// `<bundle>: clearance ok (0 warnings)`.
#[test]
fn req_vis_001_validate_cli_accepts_the_clean_fixture() {
    let b = Bundle::with(&generated(), "cli_clean");
    let (out, warnings) = validate_cli_output(&b.arg())
        .unwrap_or_else(|e| panic!("clean fixture must validate: {e:?}"));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        out.trim_end().ends_with("clearance ok (0 warnings)"),
        "summary: {out}"
    );
}

/// A bundle with a layer-1 wireform `ramp_a` (gauge 19.0) whose three points
/// sit at centre-line height `z`, crossing walls[0].
fn ramp_bundle(z: f32, tag: &str) -> Bundle {
    let lay = layout();
    let mut base = base_table();
    base.splines.push(SplineDef {
        id: "ramp_a".into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge: Some(19.0),
        points: vec![[60.0, 650.0, z], [180.0, 660.0, z], [260.0, 680.0, z]],
        roll_deg: None,
    });
    let g = generate(&lay, &base).unwrap_or_else(|e| panic!("generate: {e}"));
    Bundle::with(&g, tag)
}

/// REQ-VIS-006 acceptance 2: a layer-1 ramp `ramp_a` passing 5 mm below the
/// top of walls[0] fails `pin_tablegen validate` naming the ramp and the wall,
/// and `parts::validate_bundle` still reports a DrawnPassThrough for it.
#[test]
fn req_vis_006_ramp_through_a_drawn_wall_bundle_is_rejected_by_validate_cli() {
    let z = layout().playfield.wall_height - 5.0;
    let b = ramp_bundle(z, "cli_ramp");
    let text = failed_text(validate_cli_output(&b.arg()));
    assert!(text.contains("ramp_a"), "{text}");
    assert!(text.contains("walls[0]"), "{text}");
    let report = validate_bundle(&Vfs::open(&b.0).unwrap()).unwrap();
    assert!(
        report.errors.iter().any(|e| {
            matches!(e.rule, VisualRule::DrawnPassThrough)
                && e.part == "ramp_a"
                && (e.path.contains("walls[0]") || e.message.contains("walls[0]"))
        }),
        "expected a DrawnPassThrough naming ramp_a and walls[0]: {:?}",
        report.errors
    );
}

/// REQ-VIS-006 positive twin: the same ramp lifted to wall top + one ball
/// diameter (27 mm) + tube radius (1.5 mm) + 1 mm margin passes
/// `pin_tablegen validate`.
#[test]
fn req_vis_006_ramp_clearing_the_drawn_wall_passes_validate_cli() {
    let z = layout().playfield.wall_height + 27.0 + 1.5 + 1.0;
    let b = ramp_bundle(z, "cli_ramp_clear");
    if let Err(e) = validate_cli_output(&b.arg()) {
        panic!("a ramp clearing the walls must validate: {e:?}");
    }
}

// ------------------------------------------------------------------ shipped

const SHIPPED: [&str; 4] = ["greybox", "apex_circuit", "sky_deck", "feature_lab"];

fn shipped_src(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(name)
}

/// A shipped table built in-process (the pattern of clearance_index.rs):
/// its layout.toml and table.toml generated into a fresh copy of the apex
/// bundle, its rules, backglass, glass, layout and display files copied over,
/// and the `sounds` dropped (their files come from the placeholder kit, which
/// takes no part in these checks).
fn shipped(name: &str) -> (Bundle, LoadedTable, GltfScene) {
    let src = shipped_src(name);
    let layout_text = std::fs::read_to_string(src.join("layout.toml")).unwrap();
    let table_text = std::fs::read_to_string(src.join("table.toml")).unwrap();
    let lay = parse_layout(&layout_text).unwrap_or_else(|e| panic!("{name}: {e}"));
    let base = TableManifest::from_toml_str(&table_text).unwrap_or_else(|e| panic!("{name}: {e}"));
    let generated = generate(&lay, &base).unwrap_or_else(|e| panic!("{name}: {e}"));
    let b = Bundle::fresh(&format!("shipped_{name}"));
    write_bundle(&generated, &b.0).unwrap();
    let written = std::fs::read_to_string(b.0.join("table.toml")).unwrap();
    let mut manifest = TableManifest::from_toml_str(&written).unwrap();
    manifest.sounds.clear();
    std::fs::write(b.0.join("table.toml"), manifest.to_toml_string().unwrap()).unwrap();
    for f in ["rules.lua", "backglass.toml", "glass.toml", "layout.toml"] {
        std::fs::copy(src.join(f), b.0.join(f)).unwrap_or_else(|e| panic!("{name}: {f}: {e}"));
    }
    std::fs::create_dir_all(b.0.join("display")).unwrap();
    let mut scenes: Vec<_> = std::fs::read_dir(src.join("display"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    scenes.sort();
    for s in scenes {
        std::fs::copy(&s, b.0.join("display").join(s.file_name().unwrap())).unwrap();
    }
    let vfs = Vfs::open(&b.0).unwrap();
    let table = load_table(&vfs).unwrap_or_else(|e| panic!("{name}: {e}"));
    let scene = load_gltf(&vfs, &table.manifest.meta.playfield_mesh).unwrap();
    (b, table, scene)
}

/// Every visual finding (errors and warnings) of a shipped table whose rule
/// `keep` selects, as text lines.
fn shipped_findings(
    name: &str,
    table: &LoadedTable,
    scene: &GltfScene,
    keep: fn(&VisualRule) -> bool,
) -> Vec<String> {
    let r = validate_visuals(table, scene);
    r.errors
        .iter()
        .chain(&r.warnings)
        .filter(|e| keep(&e.rule))
        .map(|e| format!("{name}: `{}`: {}: {}", e.part, e.path, e.message))
        .collect()
}

/// REQ-VIS-001 and REQ-VIS-006: the four shipped tables' sources generate
/// bundles in which every wall and post is a layer-0 collider node next to its
/// visual (a wall bound to a gate or diverter: next to its mech's moving
/// node and with no static visual, #281 REQ-VIS-002), with no visual finding
/// of any rule (errors or warnings).
#[test]
fn req_vis_001_shipped_tables_draw_every_collider() {
    let mut failures = Vec::new();
    for name in SHIPPED {
        let (_b, table, scene) = shipped(name);
        failures.extend(shipped_findings(name, &table, &scene, |_| true));
        let lay =
            parse_layout(&std::fs::read_to_string(shipped_src(name).join("layout.toml")).unwrap())
                .unwrap();
        for (section, n) in [("walls", lay.walls.len()), ("posts", lay.posts.len())] {
            for i in 0..n {
                let col = format!("{section}[{i}]");
                if !nodes(&scene, &col)
                    .iter()
                    .any(|m| m.extras.collider && m.extras.collision_layer == Some(0))
                {
                    failures.push(format!("{name}: collider `{col}` missing"));
                }
                // #281: a wall bound to a gate or diverter is drawn only by
                // the mech's moving node, never by a static `visual:` node.
                let bound = section == "walls" && is_mech_bound(&table.manifest.mechs, &col);
                if bound {
                    if has(&scene, &format!("visual:{col}")) {
                        failures.push(format!("{name}: mech-bound `visual:{col}` present"));
                    }
                    if !scene
                        .meshes
                        .iter()
                        .any(|m| m.name.starts_with(&format!("mech:{col}.")))
                    {
                        failures.push(format!("{name}: mech-bound `{col}` has no mech node"));
                    }
                } else if !has(&scene, &format!("visual:{col}")) {
                    failures.push(format!("{name}: `visual:{col}` missing"));
                }
            }
        }
        assert!(has(&scene, "floor"), "{name}: floor");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// REQ-VIS-001 and REQ-VIS-006: every shipped table has no visual finding at
/// all (no error, no warning, of any rule), and every collider node exists.
#[test]
fn req_vis_001_shipped_tables_have_no_undrawn_or_mismatched_visual() {
    let mut failures = Vec::new();
    for name in SHIPPED {
        let (_b, table, scene) = shipped(name);
        failures.extend(shipped_findings(name, &table, &scene, |_| true));
        let r = validate_visuals(&table, &scene);
        assert!(
            r.errors.is_empty() && r.warnings.is_empty(),
            "{name}: errors {:?} warnings {:?}",
            r.errors,
            r.warnings
        );
        assert!(
            scene.meshes.iter().any(|m| m.extras.collider),
            "{name}: no collider nodes"
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// REQ-VIS-006: every shipped table's built bundle passes
/// `pin_tablegen validate` with the pass-through rule enforced.
#[test]
fn req_vis_006_shipped_tables_validate_through_the_cli() {
    let mut failures = Vec::new();
    for name in SHIPPED {
        let (b, _table, _scene) = shipped(name);
        if let Err(e) = validate_cli_output(&b.arg()) {
            failures.push(format!("{name}: {e:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
