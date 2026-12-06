//! Materials and lights of the table view: the render material of a glTF
//! material, the ball materials, the room's matte surfaces and the lights
//! (the table's key lights and the room's key light, SPEC §7.1
//! REQ-VIEW-004).

use pin_render::pbr::{Environment, MaterialKind, MaterialParams, PointLight};

/// The render material of a glTF material.
///
/// An exact `pbr_*` shader name wins; otherwise a lamp-tagged mesh (glTF
/// extras `lamp`, e.g. a generated insert) is a [`MaterialKind::LightInsert`]
/// so it brightens with its lamp; otherwise the physical material the name
/// denotes (the lookup `pin_sim` uses for colliders) picks acrylic and steel;
/// everything else is printed wood. Names are never matched by prefix.
pub(crate) fn render_kind(gltf_name: &str, lamp_tagged: bool) -> MaterialKind {
    if let Some(k) = MaterialKind::from_shader_name(gltf_name) {
        return k;
    }
    if lamp_tagged {
        return MaterialKind::LightInsert;
    }
    match pin_core::Material::from_name(gltf_name) {
        Some(pin_core::Material::Acrylic) => MaterialKind::ClearAcrylic,
        Some(pin_core::Material::Steel) => MaterialKind::ChromeSteel,
        _ => MaterialKind::PlayfieldWood,
    }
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
}
