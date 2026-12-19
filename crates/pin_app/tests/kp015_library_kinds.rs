//! Library-to-kind mapping on generated tables, GPU-free (REQ-BUILD-004,
//! REQ-VIS-004; #95 KP-015). The generator names each part's glTF material
//! after its material-library id, so the render material of every grey-box
//! mesh must be the library-mapped kind with the glTF factors applied:
//! rubber renders as rubber, steel as steel, wood as lacquered wood and
//! acrylic decks stay clear; nothing that is not wood falls back to wood.

mod support;

use pin_app::orchestrator::{TableVisuals, ValidatedTable, validate_table};
use pin_render::pbr::{MaterialKind, MaterialParams};
use support::{greybox_bundle, greybox_inserts_bundle, on_big_stack};

/// The expected kind of every built-in library id (the mapping of the
/// brief, item 5; written out here so the test does not reuse the code
/// under test).
fn expected_kind(id: &str) -> Option<MaterialKind> {
    use MaterialKind as K;
    Some(match id {
        "steel" | "chrome" => K::ChromeSteel,
        "brushed_steel" | "brass" => K::BrushedSteel,
        "ceramic" | "ceramic_pearl" => K::CeramicPearl,
        "plastic"
        | "resin"
        | "plastic_white"
        | "plastic_black"
        | "plastic_translucent"
        | "plastic_uv" => K::Plastic,
        "rubber" | "rubber_black" | "rubber_white" | "rubber_red" | "rubber_blue" => K::Rubber,
        "wood" | "wood_clearcoat" => K::PlayfieldWood,
        "wood_painted" => K::PaintedWood,
        "acrylic" | "acrylic_clear" => K::ClearAcrylic,
        "insert_lens" | "lamp_lens" => K::Lens,
        _ => return None,
    })
}

fn checked(dir: &'static std::path::Path) -> (ValidatedTable, TableVisuals) {
    on_big_stack(move || {
        let c = validate_table(dir).unwrap();
        let v = TableVisuals::of(&c);
        (c, v)
    })
}

/// Checks every drawn mesh of `dir` against the library mapping; returns
/// the kinds seen.
fn check_bundle(dir: &'static std::path::Path) -> Vec<MaterialKind> {
    let (c, v) = checked(dir);
    let drawn: Vec<_> = c
        .scene
        .meshes
        .iter()
        .filter(|m| !m.positions.is_empty() && m.indices.len() >= 3)
        .collect();
    support::check_greybox_apron(&v, drawn.len());
    let mut kinds = Vec::new();
    for (m, vm) in drawn.iter().zip(&v.meshes) {
        assert_eq!(m.name, vm.name);
        let Some(g) = m.material.and_then(|i| c.scene.materials.get(i)) else {
            continue;
        };
        let kind = if let Some(k) = MaterialKind::from_shader_name(&g.name) {
            k
        } else if m.extras.lamp.is_some() {
            MaterialKind::LightInsert
        } else {
            expected_kind(&g.name).unwrap_or(MaterialKind::PlayfieldWood)
        };
        let mut want = MaterialParams::from_gltf_factors(
            kind,
            g.base_color,
            Some(g.metallic),
            Some(g.roughness),
            g.emissive,
        );
        // A flush lamp insert sits under the playfield's lacquer, so it
        // carries the playfield's clear coat over its own kind. Every
        // other mesh keeps its kind's values exactly.
        if kind == MaterialKind::LightInsert
            && !kind.is_transparent()
            && m.name.starts_with("inserts[")
        {
            let wood = MaterialKind::PlayfieldWood.params();
            want.clearcoat = wood.clearcoat;
            want.clearcoat_roughness = wood.clearcoat_roughness;
        }
        assert_eq!(vm.material, want, "mesh {} (material {})", m.name, g.name);
        assert_eq!(vm.transparent, kind.is_transparent(), "mesh {}", m.name);
        kinds.push(kind);
    }
    kinds
}

/// REQ-BUILD-004 / REQ-VIS-004 (#95 KP-015): every grey-box mesh gets its
/// library-mapped kind; rubber parts are rubber (no clear coat, weak
/// specular), steel parts are metal, and acrylic decks stay transparent.
#[test]
fn req_build_004_kp015_greybox_meshes_get_library_kinds() {
    let kinds = check_bundle(greybox_bundle());
    println!("[kp015] grey-box kinds: {kinds:?}");
    assert!(kinds.contains(&MaterialKind::PlayfieldWood));
    assert!(kinds.contains(&MaterialKind::ClearAcrylic));
    assert!(
        kinds.iter().any(|k| *k != MaterialKind::PlayfieldWood
            && *k != MaterialKind::ClearAcrylic
            && *k != MaterialKind::ChromeSteel),
        "only the pre-#95 kinds: {kinds:?}"
    );
}

/// REQ-BUILD-004 (#95 KP-015): the rubber meshes of the grey box render
/// as rubber: no clear coat, specular <= 0.5, rough.
#[test]
fn req_vis_004_kp015_greybox_rubber_has_no_clear_coat() {
    let (c, v) = checked(greybox_bundle());
    let mut rubber = 0;
    for vm in &v.meshes {
        let Some(m) = c.scene.meshes.iter().find(|m| m.name == vm.name) else {
            continue;
        };
        let name = m
            .material
            .and_then(|i| c.scene.materials.get(i))
            .map(|g| g.name.as_str());
        if name.is_some_and(|n| expected_kind(n) == Some(MaterialKind::Rubber)) {
            rubber += 1;
            assert_eq!(vm.material.clearcoat, 0.0, "{}", vm.name);
            assert!(vm.material.specular <= 0.5, "{}", vm.name);
            assert_eq!(vm.material.transmission, 0.0, "{}", vm.name);
        }
    }
    assert!(rubber > 0, "the grey box has no rubber mesh");
}

/// REQ-VIS-003 / REQ-VIS-004 (#95 KP-015): with inserts, lamp-tagged
/// meshes stay light inserts and everything else keeps its library kind.
#[test]
fn req_vis_004_kp015_inserts_bundle_kinds() {
    let kinds = check_bundle(greybox_inserts_bundle());
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == MaterialKind::LightInsert)
            .count(),
        2
    );
}
