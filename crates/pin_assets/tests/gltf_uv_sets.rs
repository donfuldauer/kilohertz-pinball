//! A material's textures are mapped with the UV set they name.

#[path = "fixtures/support.rs"]
mod support;

use pin_assets::{AssetError, GltfScene, Vfs, ZipLimits, load_gltf};
use serde_json::json;
use support::*;

const UV0: [[f32; 2]; 3] = [[0.5, 0.5]; 3];
const UV1: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];

/// Loads one triangle with two UV sets and the given material.
fn load(material: serde_json::Value) -> Result<GltfScene, AssetError> {
    load_with(
        material,
        json!({"POSITION": 0, "TEXCOORD_0": 1, "TEXCOORD_1": 2}),
    )
}

/// Loads one triangle with the given material and attributes.
fn load_with(
    material: serde_json::Value,
    attributes: serde_json::Value,
) -> Result<GltfScene, AssetError> {
    let mut bin = f32_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    bin.extend(f32_bytes(UV0.as_flattened()));
    bin.extend(f32_bytes(UV1.as_flattened()));
    let png = tiny_png();
    bin.extend(&png);
    let doc = json!({
        "asset": {"version": "2.0"},
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"material": 0, "attributes": attributes}]}],
        "materials": [material],
        "textures": [{"source": 0}],
        "images": [{"bufferView": 3, "mimeType": "image/png"}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
             "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2"},
            {"bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2"}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 36},
            {"buffer": 0, "byteOffset": 36, "byteLength": 24},
            {"buffer": 0, "byteOffset": 60, "byteLength": 24},
            {"buffer": 0, "byteOffset": 84, "byteLength": png.len()}],
        "buffers": [{"byteLength": bin.len()}],
    });
    let file = glb(&doc, &bin);
    let vfs = Vfs::from_zip_bytes(stored_zip(&[("a.glb", &file)]), ZipLimits::default()).unwrap();
    load_gltf(&vfs, "a.glb")
}

fn expect_error(material: serde_json::Value, needles: &[&str]) {
    match load(material) {
        Err(AssetError::Gltf(m)) => {
            for needle in needles {
                assert!(m.contains(needle), "{m}");
            }
        }
        other => panic!("expected an error with {needles:?}, got {other:?}"),
    }
}

#[test]
fn textures_use_the_uv_set_they_name() {
    for (set, want) in [(0, UV0), (1, UV1)] {
        let scene = load(json!({
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0, "texCoord": set}},
            "emissiveTexture": {"index": 0, "texCoord": set},
        }))
        .unwrap();
        assert_eq!(scene.meshes[0].uvs, want, "set {set}");
    }
}

#[test]
fn uv_set_defaults_to_zero() {
    let textured = json!({"emissiveTexture": {"index": 0}});
    for material in [textured, json!({})] {
        assert_eq!(load(material).unwrap().meshes[0].uvs, UV0);
    }
}

#[test]
fn textures_on_different_uv_sets_are_an_error() {
    expect_error(
        json!({
            "name": "apron",
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}},
            "normalTexture": {"index": 0, "texCoord": 1},
        }),
        &["\"apron\"", "TEXCOORD_0", "TEXCOORD_1"],
    );
}

#[test]
fn a_primitive_with_only_other_uv_sets_is_an_error() {
    expect_error(
        json!({"name": "apron", "emissiveTexture": {"index": 0, "texCoord": 2}}),
        &["\"apron\"", "TEXCOORD_2"],
    );
}

#[test]
fn a_textured_primitive_without_uvs_loads_with_none() {
    for set in [0, 1] {
        let material = json!({"emissiveTexture": {"index": 0, "texCoord": set}});
        let scene = load_with(material, json!({"POSITION": 0})).unwrap();
        assert!(scene.meshes[0].uvs.is_empty());
    }
}
