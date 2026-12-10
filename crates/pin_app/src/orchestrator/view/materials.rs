//! Materials and lights of the table view: the render material of a glTF
//! material, the ball materials, the room's matte surfaces and the lights
//! (the table's key lights and the room's key light, SPEC §7.1
//! REQ-VIEW-004).

use pin_render::pbr::{Environment, MaterialKind, MaterialParams, PointLight};

/// The render material of a glTF material.
///
/// An exact `pbr_*` shader name wins (the 13 kinds of
/// [`MaterialKind::ALL`]); otherwise a lamp-tagged mesh (glTF extras
/// `lamp`, e.g. a generated insert) is a [`MaterialKind::LightInsert`] so it
/// brightens with its lamp; otherwise the name is looked up exactly (`==`)
/// as a material id of the built-in material library
/// ([`pin_core::schema::PartLibrary::builtin`]; the generator names a part's glTF
/// material after its library id) and mapped with [`material_kind`]; an
/// unknown name is printed wood. If the built-in library cannot be loaded,
/// the physical material the name denotes picks acrylic and steel as before
/// #95. Names are never matched by prefix (REQ-BUILD-004).
pub(crate) fn render_kind(gltf_name: &str, lamp_tagged: bool) -> MaterialKind {
    if let Some(k) = MaterialKind::from_shader_name(gltf_name) {
        return k;
    }
    if lamp_tagged {
        return MaterialKind::LightInsert;
    }
    match builtin_library() {
        Some(lib) => lib
            .material(gltf_name)
            .map_or(MaterialKind::PlayfieldWood, material_kind),
        None => physical_name_kind(gltf_name),
    }
}

/// The pre-#95 mapping of a glTF material name (the fallback when the
/// built-in library fails to load): the physical material the name denotes
/// picks acrylic and steel; everything else is printed wood.
fn physical_name_kind(gltf_name: &str) -> MaterialKind {
    match pin_core::Material::from_name(gltf_name) {
        Some(pin_core::Material::Acrylic) => MaterialKind::ClearAcrylic,
        Some(pin_core::Material::Steel) => MaterialKind::ChromeSteel,
        _ => MaterialKind::PlayfieldWood,
    }
}

/// The built-in material library, loaded once (`None` if it fails to load).
fn builtin_library() -> Option<&'static pin_core::schema::PartLibrary> {
    static LIB: std::sync::OnceLock<Option<pin_core::schema::PartLibrary>> =
        std::sync::OnceLock::new();
    LIB.get_or_init(|| pin_core::schema::PartLibrary::builtin().ok())
        .as_ref()
}

/// Metallic at or above which a steel entry renders as bare metal (below:
/// a painted metal part, [`MaterialKind::PowderCoatMetal`]).
const METAL_MIN_METALLIC: f32 = 0.5;

/// Roughness below which a bare-metal steel entry is polished chrome (at or
/// above: [`MaterialKind::BrushedSteel`]).
const CHROME_MAX_ROUGHNESS: f32 = 0.3;

/// The render material kind of a material-library entry (REQ-BUILD-004,
/// REQ-VIS-004; #95 KP-015).
///
/// Decided from the entry's render parameters and physical material only
/// (`physical`, `metallic`, `roughness`, `clearcoat`, `alpha`,
/// `translucent`, `emissive` and the base colour), never from its id, in
/// this order:
///
/// 1. translucent and emissive: [`MaterialKind::Lens`];
/// 2. translucent: physical `acrylic` is [`MaterialKind::ClearAcrylic`],
///    no physical material is [`MaterialKind::Glass`], any other physical
///    material is (translucent) [`MaterialKind::Plastic`];
/// 3. physical `rubber`: [`MaterialKind::Rubber`];
/// 4. physical `steel`: metallic ≥ 0.5 is [`MaterialKind::ChromeSteel`]
///    below roughness 0.3 and [`MaterialKind::BrushedSteel`] otherwise;
///    metallic < 0.5 is [`MaterialKind::PowderCoatMetal`];
/// 5. physical `wood`: [`MaterialKind::PlayfieldWood`] (wood under
///    lacquer) when it has a clear coat, is not opaque, or its base colour
///    is a natural wood tone; otherwise (painted a colour wood never is)
///    [`MaterialKind::PaintedWood`];
/// 6. physical `plastic` or `resin`: [`MaterialKind::Plastic`];
/// 7. physical `ceramic`: [`MaterialKind::CeramicPearl`];
/// 8. anything else: [`MaterialKind::PlayfieldWood`].
///
/// Total: any entry, valid or not (non-finite numbers, malformed colours,
/// unknown physical names), gives a kind without panicking. A NaN metallic
/// counts as painted, a NaN roughness as brushed, a NaN clear coat or alpha
/// as absent / opaque.
pub fn material_kind(def: &pin_core::schema::MaterialDef) -> MaterialKind {
    use pin_core::Material;
    let physical = def.physical.as_deref().and_then(Material::from_name);
    if def.translucent {
        if def.emissive.is_some() {
            return MaterialKind::Lens;
        }
        return match (def.physical.as_deref(), physical) {
            (_, Some(Material::Acrylic)) => MaterialKind::ClearAcrylic,
            (None, _) => MaterialKind::Glass,
            (Some(_), _) => MaterialKind::Plastic,
        };
    }
    match physical {
        Some(Material::Rubber) => MaterialKind::Rubber,
        Some(Material::Steel) => {
            if def.metallic >= METAL_MIN_METALLIC {
                if def.roughness < CHROME_MAX_ROUGHNESS {
                    MaterialKind::ChromeSteel
                } else {
                    MaterialKind::BrushedSteel
                }
            } else {
                MaterialKind::PowderCoatMetal
            }
        }
        Some(Material::Wood) => {
            let coated = def.clearcoat.is_some_and(|c| c > 0.0);
            let see_through = def.alpha < 1.0;
            let natural = def.base_rgb().is_none_or(is_natural_wood_tone);
            if coated || see_through || natural {
                MaterialKind::PlayfieldWood
            } else {
                MaterialKind::PaintedWood
            }
        }
        Some(Material::Plastic | Material::Resin) => MaterialKind::Plastic,
        Some(Material::Ceramic) => MaterialKind::CeramicPearl,
        Some(Material::Acrylic) | None => MaterialKind::PlayfieldWood,
    }
}

/// `true` if sRGB colour `rgb` is a natural (unpainted) wood tone: a warm
/// orange-to-yellow hue (red ≥ green ≥ blue, hue 15°..=50°), moderately
/// saturated (saturation 0.15..=0.85) and not near black (red ≥ 64).
/// Integer arithmetic only.
fn is_natural_wood_tone(rgb: [u8; 3]) -> bool {
    let [r, g, b] = rgb.map(u32::from);
    if !(r >= g && g >= b && r > b && r >= 64) {
        return false;
    }
    let (span, rise) = (r - b, g - b);
    // hue = 60° · rise / span: 15° ≤ hue ⇔ span ≤ 4 rise; hue ≤ 50° ⇔
    // 6 rise ≤ 5 span. saturation = span / r in 0.15..=0.85.
    span <= 4 * rise && 6 * rise <= 5 * span && 20 * span >= 3 * r && 20 * span <= 17 * r
}

/// The ball material of built-in profile `id` (its `shader` name; chrome
/// steel otherwise).
pub(super) fn ball_material(id: pin_core::ProfileId) -> MaterialKind {
    pin_core::profiles::builtin_profiles()
        .nth(id.index())
        .and_then(|p| MaterialKind::from_shader_name(&p.shader))
        .unwrap_or(MaterialKind::ChromeSteel)
}

/// Linear RGB albedo of the room's floor and back wall: a mid grey,
/// slightly warm.
pub const ROOM_ALBEDO: [f32; 3] = [0.30, 0.29, 0.27];

/// Perceptual roughness of the room's surfaces (matte).
pub const ROOM_ROUGHNESS: f32 = 0.9;

/// The plain matte dielectric of the room's floor and back wall
/// ([`ROOM_ALBEDO`], [`ROOM_ROUGHNESS`], metallic 0, no clear coat).
pub fn room_material() -> MaterialParams {
    // From the plain dielectric (white albedo, F0 0.04, no clear coat):
    // `MaterialParams::from_gltf_factors` multiplies the kind's albedo,
    // and every table kind has a coat or a tint the room must not have.
    let mut m = MaterialParams::DEFAULT;
    m.base_color = [ROOM_ALBEDO[0], ROOM_ALBEDO[1], ROOM_ALBEDO[2], 1.0];
    m.metallic = 0.0;
    m.roughness = ROOM_ROUGHNESS;
    m
}

/// The room's soft ambient light (sky, horizon band, floor).
pub const ROOM_ENVIRONMENT: Environment = Environment::STUDIO;

/// Background of the room (linear RGBA): what shows past the floor and wall
/// edges or the far plane. A dim warm grey, never black (REQ-VIEW-004).
pub const ROOM_CLEAR: [f32; 4] = [0.055, 0.052, 0.048, 1.0];

/// The table's lights in the table frame: four warm-white points 0.5 m
/// above the playfield, spread over its length.
pub(super) fn key_lights(min: [f32; 3], max: [f32; 3]) -> Vec<PointLight> {
    let cx = 0.5 * (min[0] + max[0]);
    let len = max[1] - min[1];
    (0..4)
        .map(|i| {
            let y = min[1] + len * (0.125 + 0.25 * i as f32);
            PointLight::new([cx, y, max[2] + 0.5], [1.0, 0.95, 0.88], 0.35, 4.0)
        })
        .collect()
}

/// Room-frame position of the room's key light (m): 2.5 m above the floor,
/// between the player and the playfield's front edge.
pub const ROOM_KEY_LIGHT_POSITION: [f32; 3] = [0.0, -0.6, 2.5];

/// Warm white of the room's key light (linear RGB).
pub const ROOM_KEY_LIGHT_COLOR: [f32; 3] = [1.0, 0.93, 0.82];

/// Intensity of the room's key light (irradiance at 1 m).
pub const ROOM_KEY_LIGHT_INTENSITY: f32 = 0.6;

/// Range of the room's key light (m).
pub const ROOM_KEY_LIGHT_RANGE_M: f32 = 10.0;

/// The room's key light (room frame, REQ-VIEW-004).
pub fn room_key_light() -> PointLight {
    PointLight::new(
        ROOM_KEY_LIGHT_POSITION,
        ROOM_KEY_LIGHT_COLOR,
        ROOM_KEY_LIGHT_INTENSITY,
        ROOM_KEY_LIGHT_RANGE_M,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_kind_precedence() {
        for k in MaterialKind::ALL {
            assert_eq!(render_kind(k.shader_name(), false), k);
            // an exact pbr_ name wins over the lamp tag
            assert_eq!(render_kind(k.shader_name(), true), k);
        }
        assert_eq!(
            render_kind("insert #ff0000", true),
            MaterialKind::LightInsert
        );
        assert_eq!(render_kind("anything", true), MaterialKind::LightInsert);
        // No name-shaped special cases: the prefix alone does nothing.
        assert_eq!(
            render_kind("insert #ff0000", false),
            MaterialKind::PlayfieldWood
        );
        assert_eq!(render_kind("acrylic", false), MaterialKind::ClearAcrylic);
        assert_eq!(render_kind("wood", false), MaterialKind::PlayfieldWood);
        assert_eq!(render_kind("steel", false), MaterialKind::ChromeSteel);
        assert_eq!(render_kind("mystery", false), MaterialKind::PlayfieldWood);
        assert_eq!(render_kind("", false), MaterialKind::PlayfieldWood);
    }

    /// REQ-VIEW-004: the room is a matte, non-metallic mid grey; the key
    /// light is warm white, 2.5 m up, in front of the table, reaching at
    /// least 8 m; the background is not black.
    #[test]
    fn req_view_004_room_material_and_key_light() {
        let m = room_material();
        assert_eq!(m.metallic, 0.0);
        assert!((m.roughness - 0.9).abs() < 1e-6);
        assert_eq!(m.clearcoat, 0.0);
        assert_eq!(m.transmission, 0.0);
        assert!(m.base_color[..3].iter().all(|c| (0.2..0.4).contains(c)));
        let k = room_key_light();
        assert!(k.is_active());
        assert!((k.position[2] - 2.5).abs() < 1e-6 && k.position[1] < 0.0);
        assert!(k.range >= 8.0);
        assert!(k.color[0] >= k.color[1] && k.color[1] >= k.color[2]);
        assert!(ROOM_CLEAR[..3].iter().all(|c| *c > 0.0));
    }

    fn def(physical: Option<&str>) -> pin_core::schema::MaterialDef {
        pin_core::schema::MaterialDef {
            id: "x".to_owned(),
            base_color: "#808080".to_owned(),
            metallic: 0.0,
            roughness: 0.5,
            clearcoat: None,
            emissive: None,
            emissive_strength: None,
            alpha: 1.0,
            translucent: false,
            uv_reactive: false,
            physical: physical.map(str::to_owned),
        }
    }

    /// REQ-BUILD-004 / REQ-VIS-004 (#95 KP-015): every built-in library
    /// entry maps to the kind its render parameters and physical material
    /// call for.
    #[test]
    fn req_build_004_kp015_builtin_library_kinds() {
        use MaterialKind as K;
        let lib = pin_core::schema::PartLibrary::builtin().expect("built-in library");
        let expected = [
            ("steel", K::ChromeSteel),
            ("ceramic", K::CeramicPearl),
            ("plastic", K::Plastic),
            ("resin", K::Plastic),
            ("rubber", K::Rubber),
            ("wood", K::PlayfieldWood),
            ("acrylic", K::ClearAcrylic),
            ("chrome", K::ChromeSteel),
            ("brushed_steel", K::BrushedSteel),
            ("brass", K::BrushedSteel),
            ("rubber_black", K::Rubber),
            ("rubber_white", K::Rubber),
            ("rubber_red", K::Rubber),
            ("rubber_blue", K::Rubber),
            ("acrylic_clear", K::ClearAcrylic),
            ("plastic_white", K::Plastic),
            ("plastic_black", K::Plastic),
            ("plastic_translucent", K::Plastic),
            ("plastic_uv", K::Plastic),
            ("ceramic_pearl", K::CeramicPearl),
            ("wood_clearcoat", K::PlayfieldWood),
            ("wood_painted", K::PaintedWood),
            ("insert_lens", K::Lens),
            ("lamp_lens", K::Lens),
        ];
        for (id, kind) in expected {
            let d = lib.material(id).unwrap_or_else(|| panic!("no `{id}`"));
            assert_eq!(material_kind(d), kind, "{id}");
            // The glTF name of a generated part is its library id.
            assert_eq!(render_kind(id, false), kind, "{id}");
        }
        // Every built-in entry is covered.
        assert_eq!(lib.material_ids().count(), expected.len());
    }

    /// REQ-BUILD-004 (#95 KP-015): hand-built entries for the branches no
    /// built-in entry reaches (powder coat, glass, unknown and default
    /// shapes, non-finite numbers).
    #[test]
    fn req_build_004_kp015_hand_built_branches() {
        use MaterialKind as K;
        let mut d = def(Some("steel"));
        d.metallic = 0.2;
        assert_eq!(material_kind(&d), K::PowderCoatMetal);
        d.metallic = f32::NAN;
        assert_eq!(material_kind(&d), K::PowderCoatMetal);
        d.metallic = 1.0;
        d.roughness = 0.29;
        assert_eq!(material_kind(&d), K::ChromeSteel);
        d.roughness = 0.3;
        assert_eq!(material_kind(&d), K::BrushedSteel);
        d.roughness = f32::NAN;
        assert_eq!(material_kind(&d), K::BrushedSteel);

        let mut g = def(None);
        g.translucent = true;
        assert_eq!(material_kind(&g), K::Glass);
        g.physical = Some("acrylic".to_owned());
        assert_eq!(material_kind(&g), K::ClearAcrylic);
        g.physical = Some("plastic".to_owned());
        assert_eq!(material_kind(&g), K::Plastic);
        g.physical = Some("no such material".to_owned());
        assert_eq!(material_kind(&g), K::Plastic);
        g.emissive = Some("#ff0000".to_owned());
        assert_eq!(material_kind(&g), K::Lens);
        g.physical = None;
        assert_eq!(material_kind(&g), K::Lens);

        // Opaque, no physical material, unknown or emissive: default wood.
        assert_eq!(material_kind(&def(None)), K::PlayfieldWood);
        assert_eq!(material_kind(&def(Some("glass"))), K::PlayfieldWood);
        assert_eq!(material_kind(&def(Some("RUBBER"))), K::PlayfieldWood);
        let mut e = def(None);
        e.emissive = Some("#ffffff".to_owned());
        assert_eq!(material_kind(&e), K::PlayfieldWood);
        assert_eq!(material_kind(&def(Some("ceramic"))), K::CeramicPearl);
        assert_eq!(material_kind(&def(Some("resin"))), K::Plastic);
        assert_eq!(material_kind(&def(Some("rubber"))), K::Rubber);

        // Wood: lacquered, see-through or natural tone is playfield wood;
        // an opaque uncoated painted colour is painted wood.
        let mut w = def(Some("wood"));
        w.base_color = "#c8a476".to_owned();
        assert_eq!(material_kind(&w), K::PlayfieldWood);
        w.base_color = "#2b2d42".to_owned();
        assert_eq!(material_kind(&w), K::PaintedWood);
        w.base_color = "#c01818".to_owned();
        assert_eq!(material_kind(&w), K::PaintedWood);
        w.base_color = "#808080".to_owned();
        assert_eq!(material_kind(&w), K::PaintedWood);
        w.clearcoat = Some(0.0);
        assert_eq!(material_kind(&w), K::PaintedWood);
        w.clearcoat = Some(f32::NAN);
        assert_eq!(material_kind(&w), K::PaintedWood);
        w.clearcoat = Some(0.5);
        assert_eq!(material_kind(&w), K::PlayfieldWood);
        w.clearcoat = None;
        w.alpha = 0.9;
        assert_eq!(material_kind(&w), K::PlayfieldWood);
        w.alpha = f32::NAN;
        assert_eq!(material_kind(&w), K::PaintedWood);
        // A malformed colour is not a paint colour: playfield wood.
        w.base_color = "not a colour".to_owned();
        assert_eq!(material_kind(&w), K::PlayfieldWood);
    }

    /// The natural-wood-tone test (#95 KP-015 wood rule): warm orange to
    /// yellow, moderately saturated, not near black.
    #[test]
    fn kp015_natural_wood_tone() {
        for rgb in [[0xc8, 0xa4, 0x76], [0x96, 0x6f, 0x33], [0xde, 0xb8, 0x87]] {
            assert!(is_natural_wood_tone(rgb), "{rgb:?}");
        }
        for rgb in [
            [0x2b, 0x2d, 0x42], // dark blue paint
            [0xc0, 0x18, 0x18], // red paint (hue 0)
            [0x80, 0x80, 0x80], // grey
            [0x30, 0x20, 0x10], // near black
            [0xff, 0x80, 0x00], // saturated orange paint
            [0xf0, 0xf0, 0x40], // yellow (hue 60)
        ] {
            assert!(!is_natural_wood_tone(rgb), "{rgb:?}");
        }
    }

    /// REQ-BUILD-004 (#95 KP-015): the library lookup is exact.
    #[test]
    fn req_build_004_kp015_render_kind_exact_lookup() {
        use MaterialKind as K;
        assert_eq!(render_kind("rubber", false), K::Rubber);
        assert_eq!(render_kind("rubber_black", false), K::Rubber);
        assert_eq!(render_kind("rubber_", false), K::PlayfieldWood);
        assert_eq!(render_kind("rubber_black2", false), K::PlayfieldWood);
        assert_eq!(render_kind("Rubber", false), K::PlayfieldWood);
        assert_eq!(render_kind(" rubber", false), K::PlayfieldWood);
        assert_eq!(render_kind("chrome_", false), K::PlayfieldWood);
        assert_eq!(render_kind("rubber", true), K::LightInsert);
        assert_eq!(render_kind("pbr_rubber", true), K::Rubber);
        assert_eq!(render_kind("pbr_glass", false), K::Glass);
        // The fallback mapping keeps the pre-#95 results.
        assert_eq!(physical_name_kind("acrylic"), K::ClearAcrylic);
        assert_eq!(physical_name_kind("steel"), K::ChromeSteel);
        assert_eq!(physical_name_kind("rubber"), K::PlayfieldWood);
        assert_eq!(physical_name_kind("mystery"), K::PlayfieldWood);
    }

    fn arb_def() -> impl proptest::strategy::Strategy<Value = pin_core::schema::MaterialDef> {
        use proptest::prelude::*;
        let num = prop_oneof![
            4 => 0.0f32..=1.0,
            1 => proptest::num::f32::ANY,
            1 => Just(f32::NAN),
            1 => Just(f32::INFINITY),
            1 => Just(f32::NEG_INFINITY),
        ];
        let colour = prop_oneof![
            4 => any::<[u8; 3]>().prop_map(|c| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])),
            1 => ".{0,12}",
        ];
        let physical = prop_oneof![
            1 => Just(None),
            4 => proptest::sample::select(vec![
                "steel", "ceramic", "plastic", "resin", "rubber", "wood", "acrylic",
            ])
            .prop_map(|s| Some(s.to_owned())),
            1 => ".{0,10}".prop_map(Some),
        ];
        (
            (
                colour.clone(),
                num.clone(),
                num.clone(),
                proptest::option::of(num.clone()),
            ),
            (
                proptest::option::of(colour),
                proptest::option::of(num.clone()),
                num,
            ),
            (any::<bool>(), any::<bool>(), physical),
        )
            .prop_map(
                |(
                    (base_color, metallic, roughness, clearcoat),
                    (emissive, emissive_strength, alpha),
                    (translucent, uv_reactive, physical),
                )| pin_core::schema::MaterialDef {
                    id: "m".to_owned(),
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
                },
            )
    }

    proptest::proptest! {
        /// REQ-BUILD-004 (#95 KP-015): for arbitrary entries (finite and
        /// non-finite numbers, any colour text, any physical name)
        /// `material_kind` never panics, is deterministic, and never
        /// depends on the id (no name matching).
        #[test]
        fn req_build_004_kp015_material_kind_total_and_id_free(
            d in arb_def(),
            id in ".{0,24}",
        ) {
            let k = material_kind(&d);
            proptest::prop_assert_eq!(material_kind(&d), k);
            let mut renamed = d.clone();
            renamed.id = id;
            proptest::prop_assert_eq!(material_kind(&renamed), k);
            for name in ["steel", "rubber", "pbr_glass", "wood_painted", "lamp_lens"] {
                renamed.id = name.to_owned();
                proptest::prop_assert_eq!(material_kind(&renamed), k);
            }
        }

        /// REQ-BUILD-004 / R11 (#95 KP-015): an entry parsed from bounded
        /// random TOML text (untrusted table data) maps without a panic.
        #[test]
        fn req_build_004_kp015_random_toml_never_panics(
            bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..256),
            body in "(id = \"[a-z]{1,4}\"\nbase_color = \"#[0-9a-f]{6}\"\n)((metallic|roughness|alpha|clearcoat) = -?[0-9]{1,3}(\\.[0-9]{1,3})?\n|translucent = (true|false)\n|physical = \"[a-z]{0,8}\"\n|emissive = \"#[0-9a-f]{6}\"\n){0,6}",
        ) {
            if let Ok(text) = std::str::from_utf8(&bytes)
                && let Ok(d) = toml::from_str::<pin_core::schema::MaterialDef>(text)
            {
                let _ = material_kind(&d);
            }
            if let Ok(d) = toml::from_str::<pin_core::schema::MaterialDef>(&body) {
                let k = material_kind(&d);
                proptest::prop_assert_eq!(material_kind(&d), k);
            }
        }
    }
}
