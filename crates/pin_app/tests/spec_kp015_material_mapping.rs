//! #95 KP-015 independent spec tests (GPU-free): the app maps library
//! materials to render kinds by their fields, never by name (REQ-BUILD-004,
//! docs/SPEC.md §7: "a library of named materials ... For a part the ball
//! can touch, the same entry names its physical material ..., so a part
//! that looks like rubber also plays like rubber"; REQ-VIS-004: distinct
//! materials for chrome and brushed steel, rubber, plastic, wood, glass).
//!
//! Black-box against the brief's contract: `pin_app::orchestrator::
//! material_kind(&MaterialDef) -> MaterialKind`, the built-in library
//! (`PartLibrary::builtin`), hand-built entries, property tests (no panic,
//! deterministic, the `id` never matters) and the glTF-name path through
//! `TableVisuals` on the generated grey-box tables.

mod support;

use std::collections::BTreeMap;

use pin_app::orchestrator::{TableVisuals, material_kind, validate_table};
use pin_core::schema::{MaterialDef, PartLibrary};
use pin_render::pbr::{MaterialKind, MaterialParams};
use proptest::prelude::*;
use support::{greybox_bundle, greybox_inserts_bundle, on_big_stack};

fn library() -> PartLibrary {
    PartLibrary::builtin().expect("built-in part library")
}

/// A hand-built entry with the brief's defaults.
fn def() -> MaterialDef {
    MaterialDef {
        id: "test_material".into(),
        base_color: "#808080".into(),
        metallic: 0.0,
        roughness: 0.5,
        clearcoat: None,
        emissive: None,
        emissive_strength: None,
        alpha: 1.0,
        translucent: false,
        uv_reactive: false,
        physical: None,
    }
}

// ---------------------------------------------------------------------------
// Requirement 4: the built-in library
// ---------------------------------------------------------------------------

/// The contract table: built-in id -> kind.
const BUILTIN: [(&str, MaterialKind); 24] = [
    ("insert_lens", MaterialKind::Lens),
    ("lamp_lens", MaterialKind::Lens),
    ("acrylic", MaterialKind::ClearAcrylic),
    ("acrylic_clear", MaterialKind::ClearAcrylic),
    ("rubber", MaterialKind::Rubber),
    ("rubber_black", MaterialKind::Rubber),
    ("rubber_white", MaterialKind::Rubber),
    ("rubber_red", MaterialKind::Rubber),
    ("rubber_blue", MaterialKind::Rubber),
    ("chrome", MaterialKind::ChromeSteel),
    ("steel", MaterialKind::ChromeSteel),
    ("brushed_steel", MaterialKind::BrushedSteel),
    ("brass", MaterialKind::BrushedSteel),
    ("plastic", MaterialKind::Plastic),
    ("plastic_white", MaterialKind::Plastic),
    ("plastic_black", MaterialKind::Plastic),
    ("plastic_uv", MaterialKind::Plastic),
    ("resin", MaterialKind::Plastic),
    ("plastic_translucent", MaterialKind::Plastic),
    ("ceramic", MaterialKind::CeramicPearl),
    ("ceramic_pearl", MaterialKind::CeramicPearl),
    ("wood", MaterialKind::PlayfieldWood),
    ("wood_clearcoat", MaterialKind::PlayfieldWood),
    ("wood_painted", MaterialKind::PaintedWood),
];

/// REQ-BUILD-004 / REQ-VIS-004: every built-in entry of the contract maps to
/// its kind.
#[test]
fn req_build_004_builtin_library_maps_to_the_contract_kinds() {
    let lib = library();
    let mut failures = Vec::new();
    for (id, want) in BUILTIN {
        let m = lib
            .material(id)
            .unwrap_or_else(|| panic!("built-in material `{id}` missing"));
        let got = material_kind(m);
        if got != want {
            failures.push(format!("{id}: got {got:?}, want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// REQ-BUILD-004: the mapping of a built-in entry does not depend on its id:
/// the same fields under any other id (another built-in's id, a `pbr_*`
/// shader name, a prefix or suffix of a name) give the same kind.
#[test]
fn req_build_004_builtin_mapping_ignores_the_id() {
    let lib = library();
    let other_ids = [
        "",
        "x",
        "rubber",
        "rubber_black",
        "rubber_x",
        "wood",
        "wood_painted",
        "acrylic",
        "chrome",
        "lamp_lens",
        "pbr_glass",
        "pbr_rubber",
        "pbr_lens",
        "pbr_chrome_steel",
        "glass",
        "lens",
    ];
    for (id, want) in BUILTIN {
        let m = lib.material(id).expect("built-in");
        for other in other_ids {
            let mut renamed = m.clone();
            renamed.id = other.to_string();
            assert_eq!(
                material_kind(&renamed),
                want,
                "`{id}` renamed to `{other}` changed kind"
            );
        }
    }
}

/// REQ-BUILD-004: a rubber-looking part plays like rubber: every built-in
/// entry the app draws as Rubber names the `rubber` physical material.
#[test]
fn req_build_004_rubber_kind_entries_are_physically_rubber() {
    let lib = library();
    for (id, kind) in BUILTIN {
        if kind == MaterialKind::Rubber {
            let m = lib.material(id).expect("built-in");
            assert_eq!(m.physical.as_deref(), Some("rubber"), "{id}");
        }
    }
}

// ---------------------------------------------------------------------------
// Requirement 4: hand-built entries
// ---------------------------------------------------------------------------

/// REQ-BUILD-004: translucent, no physical material, no emission -> Glass.
#[test]
fn req_build_004_translucent_visual_only_is_glass() {
    for alpha in [0.05f32, 0.3, 0.8, 1.0] {
        for roughness in [0.0f32, 0.05, 0.5] {
            let m = MaterialDef {
                translucent: true,
                alpha,
                roughness,
                ..def()
            };
            assert_eq!(material_kind(&m), MaterialKind::Glass, "{m:?}");
        }
    }
}

/// REQ-BUILD-004: physical steel painted as a non-metal -> PowderCoatMetal.
#[test]
fn req_build_004_painted_steel_is_powder_coat() {
    for roughness in [0.2f32, 0.5, 0.9] {
        for color in ["#808080", "#c01818", "#151515"] {
            let m = MaterialDef {
                physical: Some("steel".into()),
                metallic: 0.0,
                roughness,
                base_color: color.into(),
                ..def()
            };
            assert_eq!(material_kind(&m), MaterialKind::PowderCoatMetal, "{m:?}");
        }
    }
}

/// REQ-BUILD-004: translucent and emissive, no physical material -> Lens.
#[test]
fn req_build_004_translucent_emissive_is_lens() {
    for strength in [None, Some(1.0f32), Some(4.0)] {
        let m = MaterialDef {
            translucent: true,
            emissive: Some("#ff0000".into()),
            emissive_strength: strength,
            alpha: 0.7,
            ..def()
        };
        assert_eq!(material_kind(&m), MaterialKind::Lens, "{m:?}");
    }
}

/// REQ-BUILD-004: an opaque entry with no physical material is printed
/// playfield wood whatever its numbers (the safe default).
#[test]
fn req_build_004_opaque_visual_only_defaults_to_playfield_wood() {
    for metallic in [0.0f32, 0.5, 1.0] {
        for roughness in [0.0f32, 0.3, 0.9, 1.0] {
            for clearcoat in [None, Some(0.0f32), Some(1.0)] {
                for color in ["#808080", "#000000", "#ffffff"] {
                    let m = MaterialDef {
                        metallic,
                        roughness,
                        clearcoat,
                        base_color: color.into(),
                        ..def()
                    };
                    assert_eq!(material_kind(&m), MaterialKind::PlayfieldWood, "{m:?}");
                }
            }
        }
    }
}

/// REQ-BUILD-004: physical rubber is drawn as rubber even when its paint
/// numbers say metal.
#[test]
fn req_build_004_physical_rubber_is_rubber_even_if_metallic() {
    for roughness in [0.1f32, 0.9] {
        let m = MaterialDef {
            physical: Some("rubber".into()),
            metallic: 1.0,
            roughness,
            ..def()
        };
        assert_eq!(material_kind(&m), MaterialKind::Rubber, "{m:?}");
    }
}

// ---------------------------------------------------------------------------
// Requirement 4: properties
// ---------------------------------------------------------------------------

fn any_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        4 => -1.0f32..2.0,
        1 => Just(f32::NAN),
        1 => Just(f32::INFINITY),
        1 => Just(f32::NEG_INFINITY),
        1 => any::<f32>(),
    ]
}

fn any_string() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("#ff0000".to_string()),
        Just("#808080".to_string()),
        Just("steel".to_string()),
        Just("rubber".to_string()),
        Just("acrylic".to_string()),
        Just("wood".to_string()),
        Just("plastic".to_string()),
        Just("ceramic".to_string()),
        Just("resin".to_string()),
        Just("pbr_glass".to_string()),
        Just("rubber_black".to_string()),
        ".{0,16}",
        "#[0-9a-fA-F]{0,8}",
    ]
}

prop_compose! {
    fn any_def()(
        id in any_string(),
        base_color in any_string(),
        metallic in any_f32(),
        roughness in any_f32(),
        clearcoat in proptest::option::of(any_f32()),
        emissive in proptest::option::of(any_string()),
        emissive_strength in proptest::option::of(any_f32()),
        alpha in any_f32(),
        translucent in any::<bool>(),
        uv_reactive in any::<bool>(),
        physical in proptest::option::of(any_string()),
    ) -> MaterialDef {
        MaterialDef {
            id,
            base_color,
            metallic,
            roughness,
            clearcoat,
            emissive,
            emissive_strength,
            alpha,
            translucent,
            uv_reactive,
            physical,
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1024, ..ProptestConfig::default() })]

    /// REQ-BUILD-004 / R11: any entry (non-finite numbers, arbitrary
    /// strings) maps without panicking, deterministically, to one of the 13
    /// kinds.
    #[test]
    fn req_build_004_material_kind_never_panics_and_is_deterministic(m in any_def()) {
        let a = material_kind(&m);
        let b = material_kind(&m.clone());
        prop_assert_eq!(a, b);
        prop_assert!(MaterialKind::ALL.contains(&a));
    }

    /// REQ-BUILD-004 (no name matching): changing only the id never changes
    /// the kind.
    #[test]
    fn req_build_004_material_kind_ignores_the_id(m in any_def(), other in any_string()) {
        let mut renamed = m.clone();
        renamed.id = other;
        prop_assert_eq!(material_kind(&m), material_kind(&renamed));
    }

    /// REQ-BUILD-004: renaming a built-in entry to any string (including
    /// another built-in's id) keeps its kind.
    #[test]
    fn req_build_004_builtin_kind_survives_any_rename(
        i in 0..BUILTIN.len(),
        other in any_string(),
    ) {
        let (id, want) = BUILTIN[i];
        let mut m = library().material(id).expect("built-in").clone();
        m.id = other;
        prop_assert_eq!(material_kind(&m), want);
    }
}

// ---------------------------------------------------------------------------
// Requirement 5: the glTF-name path through TableVisuals
// ---------------------------------------------------------------------------

/// REQ-VIS-004: an exact `pbr_*` shader name names its kind, including the
/// seven new ones (the glTF path gives an exact shader name precedence).
#[test]
fn req_vis_004_exact_pbr_names_name_the_new_kinds() {
    for (name, kind) in [
        ("pbr_painted_wood", MaterialKind::PaintedWood),
        ("pbr_powder_coat", MaterialKind::PowderCoatMetal),
        ("pbr_brushed_steel", MaterialKind::BrushedSteel),
        ("pbr_glass", MaterialKind::Glass),
        ("pbr_rubber", MaterialKind::Rubber),
        ("pbr_plastic", MaterialKind::Plastic),
        ("pbr_lens", MaterialKind::Lens),
    ] {
        assert_eq!(MaterialKind::from_shader_name(name), Some(kind));
        // No built-in library id collides with a shader name, so an exact
        // `pbr_*` name can never be read as a library entry instead.
        assert!(library().material(name).is_none(), "{name}");
    }
}

/// One drawn mesh of a generated table with its glTF material.
struct Drawn {
    name: String,
    material: MaterialParams,
    transparent: bool,
    gltf_material: String,
    lamp_tagged: bool,
}

/// The meshes of `TableVisuals::of` joined to their glTF material names by
/// node name (only nodes whose name is unique in the glTF, so the join is
/// unambiguous).
fn drawn(dir: &'static std::path::Path) -> Vec<Drawn> {
    on_big_stack(move || {
        let checked = validate_table(dir).expect("grey box validates");
        let visuals = TableVisuals::of(&checked);
        let scene = &checked.scene;
        let mut by_name: BTreeMap<&str, Vec<(Option<String>, bool)>> = BTreeMap::new();
        for m in &scene.meshes {
            let mat = m
                .material
                .and_then(|i| scene.materials.get(i))
                .map(|g| g.name.clone());
            by_name
                .entry(m.name.as_str())
                .or_default()
                .push((mat, m.extras.lamp.is_some()));
        }
        visuals
            .meshes
            .iter()
            .filter_map(|v| {
                let entries = by_name.get(v.name.as_str())?;
                if entries.len() != 1 {
                    return None;
                }
                let (mat, lamp) = entries[0].clone();
                Some(Drawn {
                    name: v.name.clone(),
                    material: v.material,
                    transparent: v.transparent,
                    gltf_material: mat?,
                    lamp_tagged: lamp,
                })
            })
            .collect()
    })
}

/// The kind-defining parameters that glTF factors never override (base
/// colour, metallic, roughness and emission come from the glTF).
fn signature(p: &MaterialParams) -> [f32; 7] {
    [
        p.specular,
        p.clearcoat,
        p.clearcoat_roughness,
        p.transmission,
        p.subsurface,
        p.gi_emissive,
        p.lamp_emissive,
    ]
}

/// REQ-BUILD-004: generated-table meshes whose glTF material name equals a
/// built-in id are drawn as the library-mapped kind (blended exactly when
/// the kind is transparent, with that kind's parameters); `acrylic` stays
/// transparent and `wood` stays playfield wood. Lamp-tagged meshes are
/// inserts and excluded.
#[test]
fn req_build_004_gltf_names_of_builtins_use_the_library_kind() {
    let lib = library();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for dir in [greybox_bundle(), greybox_inserts_bundle()] {
        for d in drawn(dir) {
            if d.lamp_tagged || MaterialKind::from_shader_name(&d.gltf_material).is_some() {
                continue;
            }
            let Some(def) = lib.material(&d.gltf_material) else {
                continue;
            };
            let want = material_kind(def);
            *seen.entry(d.gltf_material.clone()).or_default() += 1;
            assert_eq!(
                d.transparent,
                want.is_transparent(),
                "{} (glTF material `{}` -> {want:?})",
                d.name,
                d.gltf_material
            );
            assert_eq!(
                signature(&d.material),
                signature(&want.params()),
                "{} (glTF material `{}`) is not drawn as {want:?}: {:?}",
                d.name,
                d.gltf_material,
                d.material
            );
        }
    }
    println!("built-in glTF materials seen: {seen:?}");
    for required in ["wood", "acrylic"] {
        assert!(
            seen.contains_key(required),
            "no grey-box mesh with glTF material `{required}`: {seen:?}"
        );
    }
}

/// REQ-BUILD-004: on the grey box, `acrylic` meshes are blended with the
/// clear-acrylic transmission and `wood` meshes carry the playfield wood's
/// clear coat (the library mapping keeps the generated tables' look).
#[test]
fn req_build_004_generated_acrylic_and_wood_keep_their_kinds() {
    let acrylic = MaterialKind::ClearAcrylic.params();
    let wood = MaterialKind::PlayfieldWood.params();
    let (mut n_acrylic, mut n_wood) = (0, 0);
    for d in drawn(greybox_bundle()) {
        if d.lamp_tagged {
            continue;
        }
        match d.gltf_material.as_str() {
            "acrylic" => {
                n_acrylic += 1;
                assert!(d.transparent, "{}", d.name);
                assert_eq!(d.material.transmission, acrylic.transmission, "{}", d.name);
            }
            "wood" => {
                n_wood += 1;
                assert!(!d.transparent, "{}", d.name);
                assert_eq!(signature(&d.material), signature(&wood), "{}", d.name);
            }
            _ => {}
        }
    }
    assert!(n_acrylic > 0, "no acrylic mesh in the grey box");
    assert!(n_wood > 0, "no wood mesh in the grey box");
}
