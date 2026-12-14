//! #95 KP-015 independent spec tests (GPU-free): the seven material kinds
//! added for a real machine (REQ-VIS-004, docs/SPEC.md §7: "distinct
//! materials for chrome and brushed steel, white and black rubber, clear and
//! coloured plastic with printed art, wireform, wood, glass and translite").
//!
//! Black-box against the brief's contract only: the order and shader names
//! of the new kinds, exact (case-sensitive, never prefix) name matching, the
//! transparent set, the unchanged parameters of the six original kinds, the
//! physical-plausibility constraints of each new kind (Subphase 5.1 shading
//! model) and a property test of `MaterialParams::from_gltf_factors` over
//! all 13 kinds.

use pin_render::pbr::{MaterialKind, MaterialParams};
use proptest::prelude::*;

/// The seven new kinds in contract order (`ALL[6..]`) with their shader
/// names (REQ-VIS-004).
const NEW_KINDS: [(MaterialKind, &str); 7] = [
    (MaterialKind::PaintedWood, "pbr_painted_wood"),
    (MaterialKind::PowderCoatMetal, "pbr_powder_coat"),
    (MaterialKind::BrushedSteel, "pbr_brushed_steel"),
    (MaterialKind::Glass, "pbr_glass"),
    (MaterialKind::Rubber, "pbr_rubber"),
    (MaterialKind::Plastic, "pbr_plastic"),
    (MaterialKind::Lens, "pbr_lens"),
];

/// The six original kinds in their original order (`ALL[..6]`).
const OLD_KINDS: [MaterialKind; 6] = [
    MaterialKind::ChromeSteel,
    MaterialKind::CeramicPearl,
    MaterialKind::UvEmissive,
    MaterialKind::PlayfieldWood,
    MaterialKind::LightInsert,
    MaterialKind::ClearAcrylic,
];

fn in01(x: f32) -> bool {
    x.is_finite() && (0.0..=1.0).contains(&x)
}

fn all_fields(p: &MaterialParams) -> Vec<(&'static str, f32)> {
    let mut v = vec![
        ("base_color.r", p.base_color[0]),
        ("base_color.g", p.base_color[1]),
        ("base_color.b", p.base_color[2]),
        ("base_color.a", p.base_color[3]),
        ("emissive.r", p.emissive[0]),
        ("emissive.g", p.emissive[1]),
        ("emissive.b", p.emissive[2]),
    ];
    v.extend([
        ("metallic", p.metallic),
        ("roughness", p.roughness),
        ("specular", p.specular),
        ("clearcoat", p.clearcoat),
        ("clearcoat_roughness", p.clearcoat_roughness),
        ("transmission", p.transmission),
        ("subsurface", p.subsurface),
        ("gi_emissive", p.gi_emissive),
        ("lamp_emissive", p.lamp_emissive),
    ]);
    v
}

// ---------------------------------------------------------------------------
// Requirement 1: names, order, round trip, transparent set, old kinds
// ---------------------------------------------------------------------------

/// REQ-VIS-004: 13 kinds; the six original ones first, unchanged in order,
/// then the seven new ones in contract order.
#[test]
fn req_vis_004_all_has_thirteen_kinds_in_contract_order() {
    assert_eq!(MaterialKind::ALL.len(), 13);
    assert_eq!(&MaterialKind::ALL[..6], &OLD_KINDS[..]);
    let new: Vec<MaterialKind> = NEW_KINDS.iter().map(|(k, _)| *k).collect();
    assert_eq!(&MaterialKind::ALL[6..], &new[..]);
    // No duplicates.
    for (i, a) in MaterialKind::ALL.iter().enumerate() {
        for b in &MaterialKind::ALL[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

/// REQ-VIS-004: the new kinds' exact shader names round-trip.
#[test]
fn req_vis_004_new_shader_names_round_trip() {
    for (kind, name) in NEW_KINDS {
        assert_eq!(kind.shader_name(), name, "{kind:?}");
        assert_eq!(MaterialKind::from_shader_name(name), Some(kind), "{name}");
    }
}

/// REQ-VIS-004: every kind's shader name round-trips and the names are
/// distinct.
#[test]
fn req_vis_004_every_shader_name_round_trips_and_is_unique() {
    for (i, k) in MaterialKind::ALL.iter().enumerate() {
        assert_eq!(MaterialKind::from_shader_name(k.shader_name()), Some(*k));
        for other in &MaterialKind::ALL[i + 1..] {
            assert_ne!(k.shader_name(), other.shader_name(), "{k:?} / {other:?}");
        }
    }
}

/// REQ-VIS-004: matching is exact and case sensitive: no prefix, suffix,
/// case-folded or trimmed match, and the bare material word is not a shader
/// name.
#[test]
fn req_vis_004_shader_name_matching_is_exact() {
    for k in MaterialKind::ALL {
        let name = k.shader_name();
        let upper = name.to_uppercase();
        let mut capital = name.to_string();
        capital.replace_range(0..1, &name[0..1].to_uppercase());
        let bare = name.trim_start_matches("pbr_").to_string();
        let near_misses = [
            format!("{name}_x"),
            format!("{name}x"),
            format!("x{name}"),
            format!(" {name}"),
            format!("{name} "),
            format!("{name}\0"),
            name[..name.len() - 1].to_string(),
            upper,
            capital,
            bare,
        ];
        for miss in &near_misses {
            if miss == name {
                continue;
            }
            assert_eq!(
                MaterialKind::from_shader_name(miss),
                None,
                "{miss:?} must not match {k:?} (exact matching only)"
            );
        }
    }
    for s in [
        "",
        "pbr_",
        "pbr",
        "glass",
        "rubber",
        "lens",
        "pbr_glass_lens",
    ] {
        assert_eq!(MaterialKind::from_shader_name(s), None, "{s:?}");
    }
}

/// REQ-VIS-004 / Subphase 5.1: exactly ClearAcrylic, Glass and Lens are
/// drawn in the blended pass.
#[test]
fn req_vis_004_transparent_set_is_acrylic_glass_lens() {
    let transparent: Vec<MaterialKind> = MaterialKind::ALL
        .iter()
        .copied()
        .filter(|k| k.is_transparent())
        .collect();
    assert_eq!(
        transparent,
        vec![
            MaterialKind::ClearAcrylic,
            MaterialKind::Glass,
            MaterialKind::Lens
        ]
    );
}

/// REQ-VIS-004: `MaterialParams` stays 64 bytes (the per-draw uniform
/// layout).
#[test]
fn req_vis_004_material_params_is_64_bytes() {
    assert_eq!(std::mem::size_of::<MaterialParams>(), 64);
}

/// REQ-VIS-004: `MaterialParams::DEFAULT` is the documented neutral set.
#[test]
fn req_vis_004_default_params_are_the_documented_values() {
    let d = MaterialParams::DEFAULT;
    assert_eq!(d.emissive, [0.0; 3]);
    assert_eq!(d.metallic, 0.0);
    assert_eq!(d.roughness, 0.5);
    assert_eq!(d.specular, 1.0);
    assert_eq!(d.clearcoat, 0.0);
    assert_eq!(d.clearcoat_roughness, 0.1);
    assert_eq!(d.transmission, 0.0);
    assert_eq!(d.subsurface, 0.0);
    assert_eq!(d.gi_emissive, 0.0);
    assert_eq!(d.lamp_emissive, 0.0);
}

/// REQ-VIS-004: the six original kinds' parameters are unchanged (literal
/// values from before KP-015).
#[test]
fn req_vis_004_old_kinds_parameters_are_unchanged() {
    let d = MaterialParams::DEFAULT;
    let expected = [
        (
            MaterialKind::ChromeSteel,
            MaterialParams {
                base_color: [0.95, 0.94, 0.92, 1.0],
                metallic: 1.0,
                roughness: 0.06,
                ..d
            },
        ),
        (
            MaterialKind::CeramicPearl,
            MaterialParams {
                base_color: [0.86, 0.85, 0.82, 1.0],
                roughness: 0.4,
                clearcoat: 0.6,
                clearcoat_roughness: 0.18,
                ..d
            },
        ),
        (
            MaterialKind::UvEmissive,
            MaterialParams {
                base_color: [0.02, 0.02, 0.025, 1.0],
                roughness: 0.45,
                gi_emissive: 1.5,
                ..d
            },
        ),
        (
            MaterialKind::PlayfieldWood,
            MaterialParams {
                base_color: [0.42, 0.25, 0.12, 1.0],
                roughness: 0.75,
                clearcoat: 1.0,
                clearcoat_roughness: 0.06,
                ..d
            },
        ),
        (
            MaterialKind::LightInsert,
            MaterialParams {
                base_color: [0.95, 0.75, 0.45, 1.0],
                roughness: 0.2,
                subsurface: 0.6,
                lamp_emissive: 4.0,
                ..d
            },
        ),
        (
            MaterialKind::ClearAcrylic,
            MaterialParams {
                base_color: [0.97, 0.98, 1.0, 1.0],
                roughness: 0.05,
                transmission: 0.98,
                ..d
            },
        ),
    ];
    for (kind, want) in expected {
        assert_eq!(kind.params(), want, "{kind:?} parameters changed");
    }
}

// ---------------------------------------------------------------------------
// Requirement 2: parameter constraints of the new kinds
// ---------------------------------------------------------------------------

/// REQ-VIS-004: every kind's parameters are finite and in range.
#[test]
fn req_vis_004_every_kind_is_finite_and_in_range() {
    for k in MaterialKind::ALL {
        let p = k.params();
        for (name, v) in all_fields(&p) {
            assert!(v.is_finite(), "{k:?}.{name} = {v}");
            assert!(v >= 0.0, "{k:?}.{name} = {v} is negative");
        }
        for c in 0..4 {
            assert!(in01(p.base_color[c]), "{k:?} base_color {:?}", p.base_color);
        }
        for (name, v) in [
            ("roughness", p.roughness),
            ("metallic", p.metallic),
            ("clearcoat", p.clearcoat),
            ("transmission", p.transmission),
        ] {
            assert!(in01(v), "{k:?}.{name} = {v} outside 0..=1");
        }
    }
}

/// REQ-VIS-004: the opaque new kinds have no transmission.
#[test]
fn req_vis_004_opaque_new_kinds_do_not_transmit() {
    for (k, _) in NEW_KINDS {
        if !k.is_transparent() {
            assert_eq!(k.params().transmission, 0.0, "{k:?}");
        }
    }
}

/// REQ-VIS-004: painted wood is a matte-to-satin dielectric without clear
/// coat.
#[test]
fn req_vis_004_painted_wood_constraints() {
    let p = MaterialKind::PaintedWood.params();
    assert_eq!(p.metallic, 0.0);
    assert_eq!(p.clearcoat, 0.0);
    assert!((0.4..=0.8).contains(&p.roughness), "{}", p.roughness);
    assert_eq!(p.transmission, 0.0);
}

/// REQ-VIS-004: powder-coated metal is a non-metallic paint layer, no clear
/// coat, mid roughness.
#[test]
fn req_vis_004_powder_coat_constraints() {
    let p = MaterialKind::PowderCoatMetal.params();
    assert!(p.metallic < 0.5, "{}", p.metallic);
    assert_eq!(p.clearcoat, 0.0);
    assert!((0.4..=0.7).contains(&p.roughness), "{}", p.roughness);
    assert_eq!(p.transmission, 0.0);
}

/// REQ-VIS-004 (chrome and brushed steel are distinct): brushed steel is a
/// metal rougher than chrome.
#[test]
fn req_vis_004_brushed_steel_constraints() {
    let p = MaterialKind::BrushedSteel.params();
    let chrome = MaterialKind::ChromeSteel.params();
    assert_eq!(p.metallic, 1.0);
    assert_eq!(p.clearcoat, 0.0);
    assert!(p.roughness > chrome.roughness, "{}", p.roughness);
    assert!((0.3..=0.5).contains(&p.roughness), "{}", p.roughness);
    assert_eq!(p.transmission, 0.0);
}

/// REQ-VIS-004 (glass): a smooth, near-white, highly transmissive
/// dielectric.
#[test]
fn req_vis_004_glass_constraints() {
    let p = MaterialKind::Glass.params();
    assert_eq!(p.metallic, 0.0);
    assert!(p.transmission >= 0.95, "{}", p.transmission);
    assert!(p.roughness <= 0.05, "{}", p.roughness);
    for c in 0..3 {
        assert!(p.base_color[c] >= 0.9, "{:?}", p.base_color);
    }
}

/// REQ-VIS-004 (rubber has no clear-coat specular peak): a rough
/// dielectric with low specular and exactly zero clear coat.
#[test]
fn req_vis_004_rubber_constraints() {
    let p = MaterialKind::Rubber.params();
    assert_eq!(p.metallic, 0.0);
    assert_eq!(p.clearcoat, 0.0);
    assert!(p.specular <= 0.5, "{}", p.specular);
    assert!(p.roughness >= 0.8, "{}", p.roughness);
    assert_eq!(p.transmission, 0.0);
}

/// REQ-VIS-004 (clear and coloured plastic): an opaque dielectric, little
/// or no clear coat, satin roughness, limited subsurface.
#[test]
fn req_vis_004_plastic_constraints() {
    let p = MaterialKind::Plastic.params();
    assert_eq!(p.metallic, 0.0);
    assert!(p.clearcoat <= 0.2, "{}", p.clearcoat);
    assert!((0.2..=0.5).contains(&p.roughness), "{}", p.roughness);
    assert_eq!(p.transmission, 0.0);
    assert!(p.subsurface <= 0.3, "{}", p.subsurface);
}

/// REQ-VIS-004 (inserts and lenses): partly transmissive, smooth, lit by its
/// lamp.
#[test]
fn req_vis_004_lens_constraints() {
    let p = MaterialKind::Lens.params();
    assert_eq!(p.metallic, 0.0);
    assert!((0.5..=0.9).contains(&p.transmission), "{}", p.transmission);
    assert!(p.lamp_emissive > 0.0, "{}", p.lamp_emissive);
    assert!(p.roughness <= 0.2, "{}", p.roughness);
}

/// REQ-VIS-004: the new kinds are distinct parameter sets, from each other
/// and from the old ones (rubber no longer renders as lacquered wood).
#[test]
fn req_vis_004_every_kind_has_distinct_parameters() {
    for (i, a) in MaterialKind::ALL.iter().enumerate() {
        for b in &MaterialKind::ALL[i + 1..] {
            assert_ne!(a.params(), b.params(), "{a:?} and {b:?} share parameters");
        }
    }
}

// ---------------------------------------------------------------------------
// Property test: from_gltf_factors over all 13 kinds
// ---------------------------------------------------------------------------

fn any_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        4 => -2.0f32..3.0,
        1 => Just(f32::NAN),
        1 => Just(f32::INFINITY),
        1 => Just(f32::NEG_INFINITY),
        1 => Just(f32::MAX),
        1 => Just(-f32::MAX),
        1 => any::<f32>(),
    ]
}

fn kind() -> impl Strategy<Value = MaterialKind> {
    (0..MaterialKind::ALL.len()).prop_map(|i| MaterialKind::ALL[i])
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// REQ-VIS-004: any glTF factors (including NaN, infinities and huge
    /// values) give finite parameters without panicking; metallic and
    /// roughness stay in 0..=1 and the kind's transmission and clear coat
    /// are kept.
    #[test]
    fn req_vis_004_from_gltf_factors_is_finite_for_any_input(
        k in kind(),
        base in [any_f32(), any_f32(), any_f32(), any_f32()],
        metallic in proptest::option::of(any_f32()),
        roughness in proptest::option::of(any_f32()),
        emissive in [any_f32(), any_f32(), any_f32()],
    ) {
        let p = MaterialParams::from_gltf_factors(k, base, metallic, roughness, emissive);
        for (name, v) in all_fields(&p) {
            prop_assert!(v.is_finite(), "{:?}.{} = {}", k, name, v);
        }
        prop_assert!(in01(p.metallic), "{:?} metallic {}", k, p.metallic);
        prop_assert!(in01(p.roughness), "{:?} roughness {}", k, p.roughness);
        prop_assert!(in01(p.clearcoat));
        prop_assert!(in01(p.transmission));
        prop_assert_eq!(p.transmission, k.params().transmission);
        prop_assert_eq!(p.clearcoat, k.params().clearcoat);
        for c in 0..4 {
            prop_assert!(p.base_color[c] >= 0.0);
        }
        for c in 0..3 {
            prop_assert!(p.emissive[c] >= 0.0);
        }
    }

    /// REQ-VIS-004: in-range glTF factors (0..=1) keep every parameter in
    /// range for every kind.
    #[test]
    fn req_vis_004_from_gltf_factors_in_range_inputs_stay_in_range(
        k in kind(),
        base in [0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0],
        metallic in proptest::option::of(0.0f32..=1.0),
        roughness in proptest::option::of(0.0f32..=1.0),
        emissive in [0.0f32..=10.0, 0.0f32..=10.0, 0.0f32..=10.0],
    ) {
        let p = MaterialParams::from_gltf_factors(k, base, metallic, roughness, emissive);
        for c in 0..4 {
            prop_assert!(in01(p.base_color[c]), "{:?} base {:?}", k, p.base_color);
        }
        for v in [p.metallic, p.roughness, p.clearcoat, p.transmission] {
            prop_assert!(in01(v), "{:?} {:?}", k, p);
        }
        if let Some(m) = metallic {
            prop_assert_eq!(p.metallic, m);
        }
        if let Some(r) = roughness {
            prop_assert_eq!(p.roughness, r);
        }
        for c in 0..3 {
            prop_assert!(p.emissive[c].is_finite() && p.emissive[c] >= 0.0);
        }
    }

    /// REQ-VIS-004: `from_shader_name` never panics on arbitrary strings and
    /// only accepts the exact names of `ALL`.
    #[test]
    fn req_vis_004_from_shader_name_accepts_only_exact_names(s in ".{0,24}") {
        match MaterialKind::from_shader_name(&s) {
            Some(k) => prop_assert_eq!(k.shader_name(), s.as_str()),
            None => prop_assert!(MaterialKind::ALL.iter().all(|k| k.shader_name() != s)),
        }
    }
}
