//! Triangle strips and fans load as triangle lists.

#[path = "fixtures/support.rs"]
mod support;

use pin_assets::{AssetError, GltfLimits, GltfScene, Vfs, ZipLimits, load_gltf_with_limits};
use serde_json::json;
use support::*;

const TRIANGLES: u32 = 4;
const STRIP: u32 = 5;
const FAN: u32 = 6;

/// Loads one collider node `wall` with one primitive over `vertices` points of
/// a zigzag, indexed by `indices` (u16) when given.
fn load(
    mode: u32,
    vertices: usize,
    indices: Option<&[u16]>,
    limits: &GltfLimits,
) -> Result<GltfScene, AssetError> {
    let points: Vec<f32> = (0..vertices)
        .flat_map(|i| [(i / 2) as f32, (i % 2) as f32, 0.0])
        .collect();
    let mut bin = f32_bytes(&points);
    let position_bytes = bin.len();
    let mut primitive = json!({"attributes": {"POSITION": 0}, "mode": mode});
    let mut accessors = vec![json!({
        "bufferView": 0, "componentType": 5126, "count": vertices, "type": "VEC3",
        "min": [0.0, 0.0, 0.0], "max": [vertices as f32, 1.0, 0.0]
    })];
    let mut views = vec![json!({"buffer": 0, "byteLength": position_bytes})];
    if let Some(indices) = indices {
        bin.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
        primitive["indices"] = json!(1);
        accessors.push(json!({
            "bufferView": 1, "componentType": 5123, "count": indices.len(), "type": "SCALAR"
        }));
        views.push(json!({
            "buffer": 0, "byteOffset": position_bytes, "byteLength": indices.len() * 2
        }));
    }
    let doc = json!({
        "asset": {"version": "2.0"},
        "nodes": [{"name": "wall", "mesh": 0, "extras": {"collider": true}}],
        "meshes": [{"primitives": [primitive]}],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len()}],
    });
    let file = glb(&doc, &bin);
    let vfs = Vfs::from_zip_bytes(stored_zip(&[("a.glb", &file)]), ZipLimits::default()).unwrap();
    load_gltf_with_limits(&vfs, "a.glb", limits)
}

fn loaded_indices(mode: u32, vertices: usize, indices: Option<&[u16]>) -> Vec<u32> {
    let scene = load(mode, vertices, indices, &GltfLimits::default()).unwrap();
    assert_eq!(scene.meshes.len(), 1);
    assert!(scene.meshes[0].extras.collider);
    scene.meshes[0].indices.clone()
}

fn expect_error(r: Result<GltfScene, AssetError>, needle: &str) {
    match r {
        Err(AssetError::Gltf(m)) => assert!(m.contains(needle), "{m}"),
        other => panic!("expected an error with {needle:?}, got {other:?}"),
    }
}

#[test]
fn strip_alternates_its_vertex_order() {
    let want = [0, 1, 2, 1, 3, 2, 2, 3, 4];
    assert_eq!(loaded_indices(STRIP, 5, None), want);
    assert_eq!(loaded_indices(STRIP, 5, Some(&[0, 1, 2, 3, 4])), want);
    assert_eq!(
        loaded_indices(STRIP, 5, Some(&[4, 3, 2, 1])),
        [4, 3, 2, 3, 1, 2]
    );
}

#[test]
fn strip_triangles_all_face_the_same_way() {
    let scene = load(STRIP, 6, None, &GltfLimits::default()).unwrap();
    let normals = &scene.meshes[0].normals;
    assert_eq!(normals, &vec![[0.0, 0.0, -1.0]; 6]);
}

#[test]
fn fan_shares_its_first_vertex() {
    let want = [1, 2, 0, 2, 3, 0, 3, 4, 0];
    assert_eq!(loaded_indices(FAN, 5, None), want);
    assert_eq!(loaded_indices(FAN, 5, Some(&[0, 1, 2, 3, 4])), want);
    assert_eq!(
        loaded_indices(FAN, 5, Some(&[3, 0, 1, 2])),
        [0, 1, 3, 1, 2, 3]
    );
}

/// Repeated indices join two runs of one strip; the joining triangles have no
/// area, and the second run keeps the winding its position gives it.
#[test]
fn degenerate_strip_triangles_are_dropped() {
    assert_eq!(
        loaded_indices(STRIP, 6, Some(&[0, 1, 2, 2, 3, 3, 4, 5])),
        [0, 1, 2, 3, 5, 4]
    );
}

#[test]
fn strips_and_fans_without_a_triangle_are_errors() {
    for mode in [STRIP, FAN] {
        for n in [1, 2] {
            let limits = GltfLimits::default();
            expect_error(load(mode, n, None, &limits), "at least 3 indices");
            let indices = &[0, 1][..n];
            expect_error(load(mode, 3, Some(indices), &limits), "at least 3 indices");
        }
    }
}

#[test]
fn strip_and_fan_indices_are_range_checked() {
    for mode in [STRIP, FAN] {
        // 9 only occurs in degenerate triangles.
        let r = load(mode, 3, Some(&[0, 9, 9, 9]), &GltfLimits::default());
        expect_error(r, "index 9 out of range");
    }
}

#[test]
fn index_budget_counts_the_expanded_list() {
    let limits = |max_indices| GltfLimits {
        max_indices,
        ..GltfLimits::default()
    };
    for mode in [STRIP, FAN] {
        for indices in [None, Some(&[0, 1, 2, 3, 4, 5][..])] {
            assert!(load(mode, 6, indices, &limits(12)).is_ok());
            expect_error(load(mode, 6, indices, &limits(11)), "index count 12");
        }
    }
    assert!(load(TRIANGLES, 6, None, &limits(6)).is_ok());
}
