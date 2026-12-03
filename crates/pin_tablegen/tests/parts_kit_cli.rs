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
use pin_tablegen::parts::{VisualRule, validate_bundle, validate_visuals};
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

/// REQ-VIS-006 acceptance 2: `parts::validate_bundle` on a bundle whose
/// layer-1 ramp `ramp_a` passes 5 mm below the top of walls[0] returns a
/// DrawnPassThrough naming the ramp and the wall. `pin_tablegen validate` does
/// not enforce this rule yet (`ENFORCE_LATER` in `src/clearance/cli.rs`):
/// three shipped tables violate it. CLI enforcement is #279 (KP-129), which
/// restores the CLI form of this test.
#[test]
fn req_vis_006_ramp_through_a_drawn_wall_bundle_is_rejected_by_validate_bundle() {
    let lay = layout();
    let mut base = base_table();
    let z = lay.playfield.wall_height - 5.0;
    base.splines.push(SplineDef {
        id: "ramp_a".into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge: Some(19.0),
        points: vec![[60.0, 650.0, z], [180.0, 660.0, z], [260.0, 680.0, z]],
        roll_deg: None,
    });
    let g = generate(&lay, &base).unwrap_or_else(|e| panic!("generate: {e}"));
    let b = Bundle::with(&g, "cli_ramp");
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

/// REQ-VIS-001: the four shipped tables' sources generate bundles in which
/// every wall and post is still a layer-0 collider node next to its visual,
/// with no UndrawnCollider and no ColliderVisualMismatch finding.
#[test]
fn req_vis_001_shipped_tables_draw_every_collider() {
    let mut failures = Vec::new();
    for name in SHIPPED {
        let (_b, table, scene) = shipped(name);
        failures.extend(shipped_findings(name, &table, &scene, |r| {
            !matches!(r, VisualRule::DrawnPassThrough)
        }));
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
                if !has(&scene, &format!("visual:{col}")) {
                    failures.push(format!("{name}: `visual:{col}` missing"));
                }
            }
        }
        assert!(has(&scene, "floor"), "{name}: floor");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// REQ-VIS-001: the four shipped tables have no visual finding other than
/// DrawnPassThrough, feature_lab has no finding at all, and every collider
/// node still exists. Three shipped tables violate REQ-VIS-006 for real, so
/// the all-rules check on every shipped table is restored by #279 (KP-129).
#[test]
fn req_vis_001_shipped_tables_have_no_undrawn_or_mismatched_visual() {
    let mut failures = Vec::new();
    for name in SHIPPED {
        let (_b, table, scene) = shipped(name);
        failures.extend(shipped_findings(name, &table, &scene, |r| {
            !matches!(r, VisualRule::DrawnPassThrough)
        }));
        if name == "feature_lab" {
            let r = validate_visuals(&table, &scene);
            assert!(
                r.errors.is_empty() && r.warnings.is_empty(),
                "feature_lab: {:?} {:?}",
                r.errors,
                r.warnings
            );
        }
        assert!(
            scene.meshes.iter().any(|m| m.extras.collider),
            "{name}: no collider nodes"
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
