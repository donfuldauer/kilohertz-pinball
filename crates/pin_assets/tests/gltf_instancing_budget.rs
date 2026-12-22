//! One mesh placed by many nodes: the loader's work and memory stay bounded
//! by the document size and the budgets (R11).
#![allow(unsafe_code)]

#[path = "fixtures/support.rs"]
mod support;

use pin_assets::{AssetError, GltfLimits, GltfScene, Vfs, ZipLimits, load_gltf_with_limits};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use support::{glb, stored_zip};

/// Counts the bytes each thread allocates (tests run in parallel threads).
struct Counting;

thread_local! {
    static ALLOCATED: Cell<u64> = const { Cell::new(0) };
}

// SAFETY: forwards every call to `System` unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|n| n.set(n.get() + layout.size() as u64));
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.dealloc(p, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A GLB whose `nodes` are all copies of `node` (which places mesh 0) and
/// whose accessor 0 holds `count` (0 or 1) positions.
fn instanced(
    nodes: usize,
    node: &serde_json::Value,
    mesh: &serde_json::Value,
    count: usize,
) -> Vec<u8> {
    let doc = json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": (0..nodes).collect::<Vec<_>>()}],
        "nodes": vec![node; nodes],
        "meshes": [mesh],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": count, "type": "VEC3",
            "min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0]}],
        "bufferViews": [{"buffer": 0, "byteLength": 12}],
        "buffers": [{"byteLength": 12}],
    });
    glb(&doc, &[0; 12])
}

/// Loads `file`; also returns the bytes allocated while loading.
fn load(file: &[u8], limits: &GltfLimits) -> (Result<GltfScene, AssetError>, u64) {
    let zip = stored_zip(&[("x.glb", file)]);
    let vfs = Vfs::from_zip_bytes(zip, ZipLimits::default()).unwrap();
    let before = ALLOCATED.with(Cell::get);
    let scene = load_gltf_with_limits(&vfs, "x.glb", limits);
    (scene, ALLOCATED.with(Cell::get) - before)
}

/// Security (work amplification): a mesh's long name and unknown extras are
/// handled once, not once per node, even when it has no triangle primitive.
#[test]
fn long_mesh_name_and_extras_are_not_reprocessed_per_node() {
    let big = "x".repeat(200_000);
    let points = json!([{"attributes": {"POSITION": 0}, "mode": 0}]);
    for (what, mesh) in [
        (
            "extras",
            json!({"primitives": points, "extras": {"unused": big}}),
        ),
        ("name", json!({"primitives": points, "name": big})),
    ] {
        let file = instanced(400, &json!({"mesh": 0}), &mesh, 1);
        let (scene, allocated) = load(&file, &GltfLimits::default());
        assert!(scene.unwrap().meshes.is_empty(), "{what}");
        assert!(
            allocated < 50 * file.len() as u64,
            "{what}: allocated {allocated} bytes for a {}-byte file",
            file.len()
        );
    }
}

/// Security (memory amplification): the tags of a mesh are copied for every
/// node that places it, so the copies are charged even when nothing is placed.
#[test]
fn mesh_tags_copied_to_nodes_are_budgeted_without_triangles() {
    let mesh = json!({
        "primitives": [{"attributes": {"POSITION": 0}, "mode": 0}],
        "extras": {"switch": "s".repeat(200_000)},
    });
    let file = instanced(400, &json!({"mesh": 0}), &mesh, 1);
    let (scene, allocated) = load(&file, &GltfLimits::default());
    assert!(
        matches!(&scene, Err(AssetError::Gltf(m)) if m.contains("budget")),
        "{:?}",
        scene.map(|s| s.meshes.len())
    );
    assert!(allocated < 2 * GltfLimits::default().max_json_bytes);
}

/// Security (memory amplification): primitives without vertices or names
/// still cost one `MeshData` each, charged before it is allocated.
#[test]
fn empty_primitives_are_budgeted() {
    let n = 200;
    let mesh = json!({"primitives": vec![json!({"attributes": {"POSITION": 0}}); n]});
    let file = instanced(n, &json!({"mesh": 0, "name": ""}), &mesh, 0);
    let limits = GltfLimits {
        max_vertices: 0,
        max_indices: 0,
        max_json_bytes: file.len() as u64,
        ..GltfLimits::default()
    };
    let (scene, _) = load(&file, &limits);
    assert!(
        matches!(&scene, Err(AssetError::Gltf(m)) if m.contains("budget")),
        "{:?}",
        scene.map(|s| s.meshes.len())
    );
}

/// The entry charge leaves room for far more placed primitives than a table
/// needs: 30 000 load under the default budgets.
#[test]
fn many_placed_primitives_fit_the_default_budgets() {
    let mesh = json!({"primitives": vec![json!({"attributes": {"POSITION": 0}}); 100]});
    let file = instanced(300, &json!({"mesh": 0, "name": "post"}), &mesh, 0);
    let (scene, _) = load(&file, &GltfLimits::default());
    assert_eq!(scene.unwrap().meshes.len(), 30_000);
}
