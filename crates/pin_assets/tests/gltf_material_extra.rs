//! Issue #127 (KP-046), SPEC §4 Subphase 4.1 (glTF extras) and D25 (untrusted
//! tables): the optional `material` node/mesh extra.
//!
//! Black-box tests: a node or mesh `extras` object may carry
//! `"material": "<snake_case name>"`; node keys override mesh keys; anything
//! else under `material` fails the load naming the owner; arbitrary extras
//! bytes never panic.

#[path = "fixtures/support.rs"]
mod support;

use pin_assets::{AssetError, GltfLimits, NodeExtras, Vfs, ZipLimits, load_gltf};
use pin_core::Material;
use proptest::prelude::*;
use serde_json::{Value, json};
use support::stored_zip;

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

/// One triangle as a `data:` URI buffer.
fn tri_uri() -> String {
    let bin = support::f32_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    format!("data:application/octet-stream;base64,{}", b64(&bin))
}

/// glTF JSON text with `nodes[i]` pointing at `meshes[i]`; `nodes` and
/// `meshes` are complete JSON object texts (so tests may splice raw bytes).
fn gltf_bytes(nodes: &[Vec<u8>], meshes: &[Vec<u8>]) -> Vec<u8> {
    let join = |v: &[Vec<u8>]| v.join(&b","[..]);
    let mut out = Vec::new();
    out.extend_from_slice(br#"{"asset":{"version":"2.0"},"nodes":["#);
    out.extend(join(nodes));
    out.extend_from_slice(br#"],"meshes":["#);
    out.extend(join(meshes));
    out.extend_from_slice(
        br#"],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0.0,0.0,0.0],"max":[1.0,1.0,0.0]}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],"buffers":[{"byteLength":36,"uri":""#,
    );
    out.extend(tri_uri().into_bytes());
    out.extend_from_slice(br#""}]}"#);
    out
}

fn mesh_text(name: &str, extras: Option<&str>) -> Vec<u8> {
    let mut m = json!({"name": name, "primitives": [{"attributes": {"POSITION": 0}}]});
    if let Some(e) = extras {
        m["extras"] = serde_json::from_str(e).unwrap();
    }
    serde_json::to_vec(&m).unwrap()
}

fn node_text(name: &str, mesh: usize, extras: Option<&Value>) -> Vec<u8> {
    let mut n = json!({"name": name, "mesh": mesh});
    if let Some(e) = extras {
        n["extras"] = e.clone();
    }
    serde_json::to_vec(&n).unwrap()
}

fn load_bytes(gltf: &[u8]) -> Result<pin_assets::GltfScene, AssetError> {
    let zip = stored_zip(&[("t.gltf", gltf)]);
    let vfs = Vfs::from_zip_bytes(zip, ZipLimits::default()).unwrap();
    load_gltf(&vfs, "t.gltf")
}

/// One node `name` with `node_extras`, over a mesh with optional `mesh_extras`.
fn load_one(
    name: &str,
    node_extras: Option<&Value>,
    mesh_extras: Option<&str>,
) -> Result<NodeExtras, AssetError> {
    let g = gltf_bytes(
        &[node_text(name, 0, node_extras)],
        &[mesh_text("m", mesh_extras)],
    );
    let scene = load_bytes(&g)?;
    assert_eq!(scene.meshes.len(), 1);
    Ok(scene.meshes[0].extras.clone())
}

fn gltf_err(r: Result<NodeExtras, AssetError>) -> String {
    match r {
        Err(AssetError::Gltf(m)) => m,
        other => panic!("expected AssetError::Gltf, got {other:?}"),
    }
}

/// Requirement 1 (SPEC §4 Subphase 4.1): every material name parses.
#[test]
fn every_material_name_parses() {
    assert!(!Material::ALL.is_empty());
    for m in Material::ALL {
        let e = json!({"collider": true, "material": m.name()});
        let x = load_one("Rail_7", Some(&e), None).unwrap();
        assert_eq!(x.material, Some(m), "{}", m.name());
        assert!(x.collider);
    }
}

/// Requirement 2: without the key nothing changes.
#[test]
fn no_material_key_is_none_and_other_fields_unchanged() {
    let e = json!({"collider": true, "collision_layer": 3, "switch": "s", "lamp": "l", "other": 1});
    let x = load_one("Rail_7", Some(&e), None).unwrap();
    assert_eq!(x.material, None);
    assert!(x.collider);
    assert_eq!(x.collision_layer, Some(3));
    assert_eq!(x.switch.as_deref(), Some("s"));
    assert_eq!(x.lamp.as_deref(), Some("l"));
    let x = load_one("Rail_7", None, None).unwrap();
    assert_eq!(x, NodeExtras::default());
    assert_eq!(x.material, None);
}

/// Requirement 3: node extras override mesh extras, key by key.
#[test]
fn node_extras_override_mesh_extras() {
    for a in Material::ALL {
        for b in Material::ALL {
            let node = json!({"material": b.name()});
            let mesh = format!(r#"{{"material":"{}"}}"#, a.name());
            let x = load_one("Rail_7", Some(&node), Some(&mesh)).unwrap();
            assert_eq!(x.material, Some(b));
        }
        let mesh = format!(r#"{{"material":"{}"}}"#, a.name());
        let node = json!({"collider": true});
        let x = load_one("Rail_7", Some(&node), Some(&mesh)).unwrap();
        assert_eq!(x.material, Some(a), "mesh key survives");
        assert!(x.collider);
        let x = load_one("Rail_7", None, Some(&mesh)).unwrap();
        assert_eq!(x.material, Some(a));
    }
}

fn bad_values() -> Vec<(&'static str, Value)> {
    vec![
        ("unknown", json!("brass")),
        ("wrong case", json!("Rubber")),
        ("upper", json!("STEEL")),
        ("empty", json!("")),
        ("padded", json!(" rubber")),
        ("number", json!(3)),
        ("bool", json!(true)),
        ("null", Value::Null),
        ("array", json!(["rubber"])),
        ("object", json!({"name": "rubber"})),
    ]
}

/// Requirement 4: node-level errors name the node and `material`.
#[test]
fn bad_node_material_fails_naming_node() {
    for (what, v) in bad_values() {
        let e = json!({"collider": true, "material": v});
        let m = gltf_err(load_one("Rail_7", Some(&e), None));
        assert!(m.contains("Rail_7"), "{what}: {m}");
        assert!(m.contains("material"), "{what}: {m}");
    }
}

/// Requirement 4: mesh-level errors name the mesh and `material`.
#[test]
fn bad_mesh_material_fails_naming_mesh() {
    for (what, v) in bad_values() {
        let mesh = json!({"material": v}).to_string();
        let g = gltf_bytes(
            // Unnamed node: the mesh's name is the owner name.
            &[br#"{"mesh":0}"#.to_vec()],
            &[mesh_text("Rail_7", Some(&mesh))],
        );
        let m = match load_bytes(&g) {
            Err(AssetError::Gltf(m)) => m,
            other => panic!("{what}: expected Gltf error, got {other:?}"),
        };
        assert!(m.contains("Rail_7"), "{what}: {m}");
        assert!(m.contains("material"), "{what}: {m}");
    }
}

/// Requirement 4: a failing node fails the whole load (no partial scene).
#[test]
fn one_bad_node_fails_the_whole_load() {
    let good = json!({"material": "steel"});
    let bad = json!({"material": "Steel"});
    for order in [[&good, &bad], [&bad, &good]] {
        let g = gltf_bytes(
            &[
                node_text("Good_1", 0, Some(order[0])),
                node_text("Rail_7", 1, Some(order[1])),
            ],
            &[mesh_text("a", None), mesh_text("b", None)],
        );
        match load_bytes(&g) {
            Err(AssetError::Gltf(m)) => assert!(m.contains("material"), "{m}"),
            other => panic!("expected Gltf error, got {other:?}"),
        }
    }
}

/// Limits variant of the loader accepts the extra too (same parser).
#[test]
fn material_extra_with_explicit_limits() {
    let g = gltf_bytes(
        &[node_text(
            "Rail_7",
            0,
            Some(&json!({"material": "acrylic"})),
        )],
        &[mesh_text("m", None)],
    );
    let vfs = Vfs::from_zip_bytes(stored_zip(&[("t.gltf", &g)]), ZipLimits::default()).unwrap();
    let s = pin_assets::load_gltf_with_limits(&vfs, "t.gltf", &GltfLimits::default()).unwrap();
    assert_eq!(s.meshes[0].extras.material, Some(Material::Acrylic));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Requirement 5, R11/D25: extras spliced as raw bytes (valid and invalid
    /// JSON occur) never panic; the result is Ok or Err.
    #[test]
    fn raw_extras_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..=512)) {
        let mut node = br#"{"name":"Rail_7","mesh":0,"extras":"#.to_vec();
        node.extend_from_slice(&bytes);
        node.push(b'}');
        let g = gltf_bytes(&[node], &[mesh_text("m", None)]);
        let r = std::panic::catch_unwind(|| load_bytes(&g).map(|_| ()));
        prop_assert!(r.is_ok(), "panicked");
    }

    /// Requirement 5: arbitrary bytes as the `material` string value, and as
    /// a mesh extras string.
    #[test]
    fn material_string_from_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..=512)) {
        let s = String::from_utf8_lossy(&bytes).into_owned();
        let e = json!({"collider": true, "material": s});
        let r = std::panic::catch_unwind(|| load_one("Rail_7", Some(&e), None));
        let r = r.expect("no panic");
        let valid = Material::from_name(&s);
        match r {
            Ok(x) => prop_assert_eq!(x.material, valid),
            Err(AssetError::Gltf(m)) => {
                prop_assert!(valid.is_none());
                prop_assert!(m.contains("Rail_7") && m.contains("material"), "{}", m);
            }
            Err(other) => prop_assert!(false, "unexpected error {:?}", other),
        }
    }

    /// Requirement 5: random valid names plus random unrelated keys parse to
    /// the expected `Option<Material>` and never error.
    #[test]
    fn valid_names_and_unknown_keys(
        pick in proptest::option::of(0usize..64),
        keys in proptest::collection::vec(("[a-z_]{1,8}", 0i64..1000), 0..6),
        on_mesh in any::<bool>(),
    ) {
        let want = pick.map(|i| Material::ALL[i % Material::ALL.len()]);
        let mut obj = serde_json::Map::new();
        for (k, v) in keys {
            obj.insert(format!("x_{k}"), json!(v));
        }
        if let Some(m) = want {
            obj.insert("material".into(), json!(m.name()));
        }
        let val = Value::Object(obj);
        let x = if on_mesh {
            load_one("Rail_7", None, Some(&val.to_string()))
        } else {
            load_one("Rail_7", Some(&val), None)
        };
        let x = x.expect("valid extras never error");
        prop_assert_eq!(x.material, want);
    }
}
