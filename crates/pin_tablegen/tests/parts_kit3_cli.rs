//! Parts kit III (issue #107, KP-026, SPEC §7.4 REQ-VIS-001 / REQ-VIS-004)
//! through the public API and the `pin_tablegen validate` command: a
//! bundle with a wireform, a GI bulb, a plastic, an apron and a trough
//! cover generates and validates clean; renaming the wireform's
//! `visual:<id>` node in place (the #104 CLI fixture technique) fails
//! `validate` naming the spline; a plastic raised 1 mm in the glb fails it
//! naming `part:<id>`.

#[path = "parts_kit_common.rs"]
mod common;

use common::*;
use pin_tablegen::clearance::validate_cli_output;
use pin_tablegen::layout::{CliError, GeneratedTable, generate, parse_layout};
use pin_tablegen::parts::{VisualRule, validate_bundle};
use std::path::Path;

const KIT3_TABLE: &str = r#"
[[splines]]
id = "wire_k"
kind = "wireform"
layer = 2
gauge = 13.0
points = [[120.0, 250.0, 60.0], [120.0, 300.0, 70.0], [125.0, 380.0, 75.0]]

[[lamps]]
id = "gi_k"
number = 60
kind = "gi"
position = [400.0, 400.0, 30.0]

[[parts]]
id = "plastic_k"
kind = "plastic"
position = [200.0, 450.0, 40.0]

[[switches]]
id = "trough_k"
number = 92
kind = "trough"
position = [250.0, 20.0, 0.0]
"#;

const FRONT_WALL: &str = r#"
[[walls]]
points = [[0.0, 0.0], [514.0, 0.0]]
material = "wood"
"#;

fn kit3_generated() -> GeneratedTable {
    let text = std::fs::read_to_string(fixture_dir().join("table.toml")).unwrap();
    let table =
        pin_core::schema::TableManifest::from_toml_str(&format!("{text}\n{KIT3_TABLE}")).unwrap();
    let text = std::fs::read_to_string(fixture_dir().join("layout.toml")).unwrap();
    let layout = parse_layout(&format!("{text}\n{FRONT_WALL}")).unwrap();
    generate(&layout, &table).unwrap_or_else(|e| panic!("generate: {e}"))
}

/// Overwrites every quoted `"from"` in `file` with `"to"` of the same
/// length (the glb's chunk lengths stay valid). Returns the count.
fn rename_in_glb(file: &Path, from: &str, to: &str) -> usize {
    assert_eq!(from.len(), to.len());
    let mut bytes = std::fs::read(file).unwrap();
    let (pat, rep) = (format!("\"{from}\""), format!("\"{to}\""));
    let (pat, rep) = (pat.as_bytes(), rep.as_bytes());
    let mut n = 0;
    let mut i = 0;
    while i + pat.len() <= bytes.len() {
        if &bytes[i..i + pat.len()] == pat {
            bytes[i..i + pat.len()].copy_from_slice(rep);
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

/// REQ-VIS-001 / REQ-VIS-004: every kit-III node is present, after the
/// pre-existing nodes, a non-collider; the bundle validates clean through
/// `validate_bundle` and `pin_tablegen validate`.
#[test]
fn req_vis_001_kit3_bundle_validates_clean() {
    let g = kit3_generated();
    let b = Bundle::with(&g, "kit3_clean");
    let (_, scene) = b.load();
    let names: Vec<&str> = scene.meshes.iter().map(|m| m.name.as_str()).collect();
    let kit3 = [
        "visual:wire_k",
        "visual:wire_k#support0",
        "visual:lamp:gi_k",
        "visual:part:plastic_k",
        "visual:apron",
        "visual:trough_cover",
    ];
    let at: Vec<usize> = kit3
        .iter()
        .map(|n| {
            names
                .iter()
                .position(|x| x == n)
                .unwrap_or_else(|| panic!("{n} missing: {names:?}"))
        })
        .collect();
    assert!(at.windows(2).all(|w| w[1] == w[0] + 1), "{at:?}");
    assert_eq!(at[at.len() - 1], names.len() - 1);
    for &k in &at {
        assert!(!scene.meshes[k].extras.collider, "{}", names[k]);
    }
    let r = validate_bundle(&pin_assets::Vfs::open(&b.0).unwrap()).unwrap();
    assert!(r.is_ok(), "{:#?}", r.errors);
    assert!(validate_cli_output(&b.arg()).is_ok());
}

/// REQ-VIS-001: the wireform's node renamed in place is an
/// UndrawnCollider naming the spline at `table.toml: splines[i]`, through
/// `validate_bundle` and the `validate` command.
#[test]
fn req_vis_001_validate_rejects_an_undrawn_wireform() {
    let g = kit3_generated();
    let b = Bundle::with(&g, "kit3_undrawn");
    // The node and its mesh carry the name.
    assert!(rename_in_glb(&b.0.join("playfield.glb"), "visual:wire_k", "visual_wire_k") >= 1);
    let r = validate_bundle(&pin_assets::Vfs::open(&b.0).unwrap()).unwrap();
    let i = g
        .table
        .splines
        .iter()
        .position(|s| s.id == "wire_k")
        .unwrap();
    assert_eq!(r.errors.len(), 1, "{:#?}", r.errors);
    let e = &r.errors[0];
    assert_eq!(
        (e.rule, e.part.as_str(), e.file.as_str()),
        (VisualRule::UndrawnCollider, "wire_k", "table.toml")
    );
    assert_eq!(e.path, format!("splines[{i}]"));
    let text = failed_text(validate_cli_output(&b.arg()));
    assert!(
        text.lines()
            .any(|l| l.contains("wire_k") && l.contains(&format!("splines[{i}]"))),
        "{text}"
    );
}

/// REQ-VIS-001 / REQ-VIS-004: a plastic raised 1 mm in the glb (every
/// vertex) is a ColliderVisualMismatch naming `part:plastic_k`.
#[test]
fn req_vis_004_validate_rejects_a_raised_plastic() {
    let g = kit3_generated();
    let b = Bundle::with(&g, "kit3_raised");
    let (table, mut scene) = b.load();
    let k = scene
        .meshes
        .iter()
        .position(|m| m.name == "visual:part:plastic_k")
        .unwrap();
    for p in &mut scene.meshes[k].positions {
        p[2] += 0.001;
    }
    let r = pin_tablegen::parts::validate_visuals(&table, &scene);
    assert_eq!(r.errors.len(), 1, "{:#?}", r.errors);
    assert_eq!(
        (r.errors[0].rule, r.errors[0].part.as_str()),
        (VisualRule::ColliderVisualMismatch, "part:plastic_k")
    );
}
