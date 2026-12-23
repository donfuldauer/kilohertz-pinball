//! Window decks are checked against the mount of the source folder's
//! `cabinet.toml`, the one the simulation uses.

mod support;

use pin_core::Material;
use pin_core::schema::LayoutManifest;
use pin_core::schema::layout::{Deck, Playfield};
use pin_tablegen::layout::{GenError, GeneratedTable, generate, generate_from_dir};
use support::*;

fn window(z: f32, slope_y: f32) -> LayoutManifest {
    LayoutManifest {
        schema_version: 1,
        playfield: Playfield {
            width: 514.0,
            length: 1070.0,
            wall_height: 28.0,
        },
        walls: vec![],
        posts: vec![],
        lanes: vec![],
        ramps: vec![],
        decks: vec![Deck {
            layer: 2,
            z,
            slope_y,
            window: true,
            material: Material::Wood,
            outline: vec![[80.0, 300.0], [420.0, 300.0], [420.0, 650.0], [80.0, 650.0]],
        }],
        inserts: vec![],
    }
}

/// Generates from a source folder holding `cabinet` (its preset and
/// `[mount]` keys); `meta.pitch_deg` is 6.5.
fn from_dir(layout: &LayoutManifest, cabinet: Option<&str>) -> Result<GeneratedTable, GenError> {
    let dir = bundle_dir("window_mount");
    let file = dir.join("cabinet.toml");
    let _ = std::fs::remove_file(&file);
    if let Some(mount) = cabinet {
        let text = format!("schema_version = 1\npreset = \"classic_standard\"\n[mount]\n{mount}\n");
        std::fs::write(&file, text).unwrap();
    }
    let mut base = apex_base();
    base.meta.pitch_deg = 6.5;
    let result = generate_from_dir(layout, &base, &dir, false);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn refused(layout: &LayoutManifest, cabinet: &str) -> String {
    let e = from_dir(layout, Some(cabinet)).unwrap_err();
    assert_eq!(e.element, "decks[0]", "{e}");
    e.message
}

#[test]
fn window_slope_must_reverse_the_mounted_pitch() {
    // tan 6.5° = 0.114, tan 8° = 0.141, tan 5° = 0.087.
    let steep = window(-50.0, -0.13);
    from_dir(&steep, Some("pitch_deg = 6.5")).unwrap();
    let m = refused(&steep, "pitch_deg = 8.0");
    assert!(m.contains("slope_y"), "{m}");
    let gentle = window(-50.0, -0.1);
    refused(&gentle, "pitch_deg = 6.5");
    from_dir(&gentle, Some("pitch_deg = 5.0")).unwrap();
}

#[test]
fn window_depth_follows_the_mount_height() {
    let deep = window(-140.0, -0.17);
    from_dir(&deep, Some("height = 220.0")).unwrap();
    let m = refused(&deep, "height = 120.0");
    assert!(m.contains("cabinet bottom"), "{m}");
}

#[test]
fn without_a_cabinet_the_default_pitch_and_classic_depth_apply() {
    let mut base = apex_base();
    base.meta.pitch_deg = 6.5;
    let good = window(-50.0, -0.13);
    let plain = generate(&good, &base).unwrap();
    assert_eq!(from_dir(&good, None).unwrap(), plain);
    // The mount decides acceptance only, never the geometry.
    assert_eq!(from_dir(&good, Some("pitch_deg = 6.5")).unwrap(), plain);
    for bad in [window(-50.0, -0.1), window(-150.0, -0.17)] {
        assert_eq!(
            from_dir(&bad, None).unwrap_err(),
            generate(&bad, &base).unwrap_err()
        );
    }
}

/// The simulation mounts a bundle without a `cabinet.toml` in the default
/// cabinet (6.5 degrees), whatever `meta.pitch_deg` says.
#[test]
fn without_a_cabinet_the_slope_is_checked_against_the_default_cabinet() {
    let mut base = apex_base();
    for pitch in [3.0, 6.5, 9.0] {
        base.meta.pitch_deg = pitch;
        generate(&window(-50.0, -0.13), &base).unwrap();
        let e = generate(&window(-50.0, -0.08), &base)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(e.element, "decks[0]", "{e}");
        assert!(e.message.contains("slope_y"), "{e}");
    }
}

#[test]
fn an_invalid_cabinet_is_an_error_naming_the_file() {
    let e = from_dir(&window(-50.0, -0.13), Some("pitch_deg = \"x\"")).unwrap_err();
    assert_eq!(e.element, "cabinet.toml", "{e}");
}
