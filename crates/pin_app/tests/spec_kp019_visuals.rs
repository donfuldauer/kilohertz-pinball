//! KP-019 / #99 Independent Tester GPU-free spec tests: `TableVisuals`
//! carries the table's playfield pitch (`meta.pitch_deg`, degrees) so the
//! renderer can build the room frame (REQ-VIEW-001, docs/SPEC.md §7.1).
//!
//! The GPU side (the room frame itself, `set_camera`, the room) is in
//! `spec_kp019_room_frame.rs` behind `gpu-tests`.

mod support;

use pin_app::orchestrator::{TableVisuals, validate_table};
use std::path::{Path, PathBuf};
use support::{greybox_bundle, on_big_stack, scratch};

/// Copies a bundle directory tree (files and sub-directories) into `to`.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        let dst = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy_tree(&p, &dst);
        } else {
            std::fs::copy(&p, &dst).unwrap_or_else(|e| panic!("copy {}: {e}", p.display()));
        }
    }
}

/// The grey-box bundle copied to a scratch directory with
/// `pitch_deg = 6.5` in `table.toml` replaced by `pitch_deg = <value>`.
fn greybox_with_pitch(tag: &str, value: &str) -> PathBuf {
    let dir = scratch(tag);
    copy_tree(greybox_bundle(), &dir);
    let path = dir.join("table.toml");
    let toml = std::fs::read_to_string(&path).unwrap();
    assert!(
        toml.contains("pitch_deg = 6.5"),
        "the grey-box manifest states its pitch as `pitch_deg = 6.5`"
    );
    std::fs::write(
        &path,
        toml.replace("pitch_deg = 6.5", &format!("pitch_deg = {value}")),
    )
    .unwrap();
    dir
}

fn visuals_of(dir: PathBuf) -> TableVisuals {
    on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        TableVisuals::of(&checked)
    })
}

#[test]
fn req_view_001_greybox_visuals_carry_the_manifest_pitch() {
    let v = visuals_of(greybox_bundle().to_path_buf());
    assert!(v.pitch_deg.is_finite(), "pitch_deg = {}", v.pitch_deg);
    assert_eq!(v.pitch_deg, 6.5, "the grey box is pitched 6.5 degrees");
}

#[test]
fn req_view_001_visuals_pitch_follows_the_manifest() {
    for (tag, text, want) in [
        ("kp019_pitch10", "10.0", 10.0f32),
        ("kp019_pitch3", "3.0", 3.0),
        ("kp019_pitch7_25", "7.25", 7.25),
    ] {
        let v = visuals_of(greybox_with_pitch(tag, text));
        assert!(
            v.pitch_deg.is_finite(),
            "{tag}: pitch_deg = {}",
            v.pitch_deg
        );
        assert!(
            (v.pitch_deg - want).abs() < 1e-6,
            "{tag}: pitch_deg = {}, manifest says {want}",
            v.pitch_deg
        );
    }
}

#[test]
fn req_view_001_pitch_does_not_change_the_table_frame_geometry() {
    // The pitch is applied by the renderer (table frame -> room frame); the
    // table-frame bounds and meshes do not depend on it.
    let a = visuals_of(greybox_bundle().to_path_buf());
    let b = visuals_of(greybox_with_pitch("kp019_pitch_geom", "10.0"));
    assert_eq!(a.bounds, b.bounds, "bounds are table-frame");
    assert_eq!(a.meshes.len(), b.meshes.len());
    for (ma, mb) in a.meshes.iter().zip(&b.meshes) {
        assert_eq!(ma.positions, mb.positions, "mesh {}", ma.name);
        assert_eq!(ma.model, mb.model, "mesh {}", ma.name);
    }
}
