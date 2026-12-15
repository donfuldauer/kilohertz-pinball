//! Issue #127 (KP-046), SPEC §4 Subphase 4.1 and D25: a collider node's
//! optional `material` extra decides the collider's material; without it the
//! glTF PBR material name decides (wood when absent or not a physics
//! material). An unknown extra fails the bundle load naming the node.

#[cfg(not(feature = "native-backends"))]
#[path = "sim_support/geometry.rs"]
mod geometry;
mod sim_support;

use pin_assets::{GltfScene, Vfs, load_gltf};
use pin_core::Material;
use pin_sim::load::mesh_collider;
#[cfg(feature = "native-backends")]
use pin_sim::{SimConfig, Simulation};
use proptest::prelude::*;
use serde_json::{Value, json};
use sim_support::*;

fn b64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// A glTF with one collider triangle node `Rail_7`, with `extra` as its
/// `material` extra and `pbr` as its PBR material name.
fn collider_gltf(extra: Option<&str>, pbr: Option<&str>) -> Vec<u8> {
    let bin: Vec<u8> = [0.0f32, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.1, 0.0]
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    let mut extras = json!({"collider": true, "collision_layer": 0});
    if let Some(e) = extra {
        extras["material"] = json!(e);
    }
    let mut prim = json!({"attributes": {"POSITION": 0}});
    let mut j = json!({
        "asset": {"version": "2.0"},
        "nodes": [{"name": "Rail_7", "mesh": 0, "extras": extras}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0.0, 0.0, 0.0], "max": [0.1, 0.1, 0.0]}],
        "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 36}],
        "buffers": [{"byteLength": 36,
            "uri": format!("data:application/octet-stream;base64,{}", b64(&bin))}]
    });
    if let Some(p) = pbr {
        prim["material"] = json!(0);
        j["materials"] = json!([{"name": p}]);
    }
    j["meshes"] = json!([{"name": "m", "primitives": [prim]}]);
    serde_json::to_vec(&j).unwrap()
}

fn scene_of(extra: Option<&str>, pbr: Option<&str>) -> GltfScene {
    let dir = scratch_dir("mat_extra");
    std::fs::write(dir.join("c.gltf"), collider_gltf(extra, pbr)).unwrap();
    let vfs = Vfs::open(&dir).expect("vfs");
    load_gltf(&vfs, "c.gltf").expect("gltf")
}

fn material_of(extra: Option<&str>, pbr: Option<&str>) -> Material {
    let scene = scene_of(extra, pbr);
    let mesh = &scene.meshes[0];
    assert!(mesh.extras.collider);
    let c = mesh_collider(&scene, mesh);
    assert_eq!(c.name, "Rail_7");
    c.material
}

/// Requirement 6 (acceptance 1): extra `rubber` over PBR name `Paint`.
#[test]
fn extra_rubber_over_paint_is_rubber() {
    assert_eq!(material_of(Some("rubber"), Some("Paint")), Material::Rubber);
}

/// Requirement 7: without the extra the PBR name rule is unchanged.
#[test]
fn without_extra_the_pbr_name_rule_is_unchanged() {
    assert_eq!(material_of(None, Some("Paint")), Material::Wood);
    assert_eq!(material_of(None, Some("steel")), Material::Steel);
    assert_eq!(material_of(None, None), Material::Wood);
    for m in Material::ALL {
        assert_eq!(material_of(None, Some(m.name())), m, "{}", m.name());
    }
}

/// Requirement 8: the extra beats the PBR name.
#[test]
fn extra_beats_pbr_name() {
    assert_eq!(
        material_of(Some("plastic"), Some("steel")),
        Material::Plastic
    );
    assert_eq!(material_of(Some("wood"), Some("rubber")), Material::Wood);
    assert_eq!(material_of(Some("ceramic"), None), Material::Ceramic);
    for a in Material::ALL {
        for b in Material::ALL {
            assert_eq!(material_of(Some(a.name()), Some(b.name())), a);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Requirement 9: extra when present, else `from_name(pbr)`, else wood,
    /// over arbitrary junk names. The scene is loaded once and edited.
    #[test]
    fn extra_then_name_then_wood(
        extra in proptest::option::of(0usize..64),
        kind in 0u8..3,
        which in 0usize..64,
        junk in "\\PC{0,24}",
    ) {
        let mut scene = scene_of(None, Some("Paint"));
        let pbr: Option<String> = match kind {
            0 => None,
            1 => Some(Material::ALL[which % Material::ALL.len()].name().to_string()),
            _ => Some(junk),
        };
        match &pbr {
            Some(n) => scene.materials[0].name = n.clone(),
            None => scene.meshes[0].material = None,
        }
        let extra = extra.map(|i| Material::ALL[i % Material::ALL.len()]);
        scene.meshes[0].extras.material = extra;
        let want = extra
            .or_else(|| pbr.as_deref().and_then(Material::from_name))
            .unwrap_or(Material::Wood);
        let c = mesh_collider(&scene, &scene.meshes[0]);
        prop_assert_eq!(c.material, want);
    }
}

/// A scratch copy of the replay fixture with its playfield glb's JSON edited.
fn edited_bundle(tag: &str, edit: impl FnOnce(&mut Value)) -> ScratchDir {
    let dir = fixture_variant(tag, &[]);
    let path = dir.join("playfield.glb");
    let d = std::fs::read(&path).expect("playfield.glb");
    let n = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
    let mut json: Value = serde_json::from_slice(&d[20..20 + n]).expect("json");
    edit(&mut json);
    let mut text = serde_json::to_vec(&json).unwrap();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    let rest = &d[20 + n..];
    let mut out = Vec::new();
    out.extend_from_slice(&d[0..8]);
    out.extend_from_slice(&((12 + 8 + text.len() + rest.len()) as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(&d[16..20]);
    out.extend_from_slice(&text);
    out.extend_from_slice(rest);
    std::fs::write(path, out).expect("write playfield.glb");
    dir
}

fn try_load(dir: &ScratchDir) -> Result<usize, String> {
    let path = dir.to_path_buf();
    on_sim_thread(move || {
        #[cfg(feature = "native-backends")]
        let loaded = Simulation::load(&path, SimConfig::default());
        #[cfg(not(feature = "native-backends"))]
        let loaded = geometry::load(&path);
        loaded
            .map(|s| s.static_world().collider_count())
            .map_err(|e| e.to_string())
    })
}

/// Requirement 10: the bundle path. A collider's material is not observable
/// through the public `Simulation` API (the static world exposes only counts,
/// layers and contacts), so the material itself is tested through
/// `mesh_collider` above; here a valid extra on the playfield's collider
/// node still loads with the same collider count, and an unknown extra
/// (wrong case) fails the load naming the node.
#[test]
fn bundle_loads_with_valid_extra_and_rejects_unknown() {
    let base = try_load(&fixture_variant("mat_base", &[])).expect("fixture loads");
    for m in Material::ALL {
        let dir = edited_bundle("mat_ok", |j| {
            j["nodes"][0]["extras"]["material"] = json!(m.name());
        });
        assert_eq!(try_load(&dir), Ok(base), "{}", m.name());
    }
    for bad in [
        json!("Rubber"),
        json!("brass"),
        json!(""),
        json!(7),
        Value::Null,
    ] {
        let dir = edited_bundle("mat_bad", |j| {
            j["nodes"][0]["extras"]["material"] = bad.clone();
        });
        let e = try_load(&dir).expect_err("bad material extra must fail the load");
        assert!(e.contains("floor"), "names the node: {e}");
        assert!(e.contains("material"), "names the key: {e}");
    }
}
