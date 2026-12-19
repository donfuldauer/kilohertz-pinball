//! Materials and lights of the table view: the render material of a glTF
//! material, the ball materials, the room's matte surfaces and the lights
//! (the table's key lights and the room's key light, SPEC §7.1
//! REQ-VIEW-004) and the table's lamps as point lights with their warm-up
//! ([`LampLighting`], SPEC §7.4 REQ-VIS-004).

use super::Mat4;
use super::scene::LampSource;
use pin_core::schema::table::LampKind;
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::pbr::math::transform_point;
use pin_render::pbr::{
    Environment, LampBank, LampLight, LightList, MaterialKind, MaterialParams, PointLight,
    build_light_list,
};

/// Resolve a glTF material against this validated table. Explicit shader
/// names and lamp tags retain precedence over library ids (REQ-BUILD-004).
/// A bare glTF keeps its own factors. Generated geometry with no material
/// block uses the same built-in library as the table generator.
pub(super) struct TableMaterials<'a> {
    library: Option<pin_core::schema::PartLibrary>,
    overrides: &'a [pin_core::schema::MaterialDef],
}

impl<'a> TableMaterials<'a> {
    pub(super) fn new(manifest: &'a pin_core::schema::table::TableManifest) -> Self {
        Self {
            library: if manifest.materials.is_empty() {
                None
            } else {
                manifest.part_library().ok()
            },
            overrides: &manifest.materials,
        }
    }

    pub(super) fn resolve(
        &self,
        name: &str,
        lamp: bool,
    ) -> (MaterialKind, Option<&pin_core::schema::MaterialDef>) {
        if !lamp
            && MaterialKind::from_shader_name(name).is_none()
            && let Some(def) = self.library.as_ref().and_then(|lib| lib.material(name))
        {
            return (
                material_kind(def),
                self.overrides.iter().any(|m| m.id == name).then_some(def),
            );
        }
        (render_kind(name, lamp), None)
    }
}

/// Apply explicit table overrides even when the glTF was exported before
/// the author changed the finish. The material id replaces the whole entry.
pub(super) fn override_factors(def: &pin_core::schema::MaterialDef) -> MaterialParams {
    let mut p = material_kind(def).params();
    if let Some(rgb) = def.base_rgb() {
        p.base_color[..3].copy_from_slice(&rgb.map(lamp_srgb_to_linear));
    }
    p.base_color[3] = def.alpha;
    p.metallic = def.metallic;
    p.roughness = def.roughness;
    p.clearcoat = def.clearcoat.unwrap_or(0.0);
    if let Some(emissive) = def.emissive.as_deref().and_then(lamp_parse_color) {
        p.emissive = emissive.map(|x| x * def.emissive_strength.unwrap_or(1.0));
    }
    p
}

/// Built-in fallback for meshes without a table material override.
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

// Mount the key above the player's right shoulder. A diagonal shadow
// separates the ball from tall playfield parts even in a side view.
pub(super) const STUDIO_DIRECTION: [f32; 3] = [-0.60, 0.25, -1.0];
pub(super) const STUDIO_COLOR: [f32; 3] = [1.0, 0.91, 0.79];
pub(super) const STUDIO_IRRADIANCE: f32 = 2.05;

// The cool sky is deliberately darker than the horizon band. Warm floor
// bounce keeps the underside of the cabinet and the legs legible.
pub(super) const STUDIO_AMBIENT: Environment = Environment {
    sky: [0.064, 0.080, 0.12],
    horizon: [0.36, 0.42, 0.54],
    ground: [0.108, 0.075, 0.055],
};

/// Keep the four broad fills outside the glass. Stagger the warm and cool
/// pairs in height so grazing reflections pick up rounded edges without
/// flattening the shadows from the overhead key.
pub(super) fn place_studio_fills(lights: &mut [PointLight], center: [f32; 3]) {
    let warm = [1.0, 0.77, 0.55];
    let cool = [0.53, 0.76, 1.0];
    let fills = [
        (-0.83, 0.63, warm, 0.84),
        (0.81, 0.34, cool, 0.42),
        (-0.77, 0.36, warm, 0.59),
        (0.86, 0.68, cool, 0.54),
    ];
    for (light, (x, z, color, intensity)) in lights.iter_mut().zip(fills) {
        *light = PointLight::new(
            [center[0] + x, light.position[1], center[2] + z],
            color,
            intensity,
            1.48,
        );
    }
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

/// Height (m) a lamp light derived from the centroid of its lamp-tagged
/// meshes is raised along the table's +z (REQ-VIS-004): 4 mm, enough to put
/// the point light above the flush insert surface (so the insert's own
/// plane is not at grazing incidence and the playfield around it is lit
/// from above), low enough that it stays visibly "in" the insert.
pub const LAMP_INSERT_LIFT_M: f32 = 0.004;

/// Reach (m) of an insert's light: 0.25 m, so an insert tints the ball and
/// the playfield around it and fades smoothly to nothing a hand's width
/// further on.
pub const INSERT_LIGHT_RANGE_M: f32 = 0.25;

/// Reach (m) of a GI lamp's light: 0.6 m, so a string along the playfield
/// edges lights the playfield to well past its centre line.
pub const GI_LIGHT_RANGE_M: f32 = 0.6;

/// Reach (m) of a flasher without a usable `radius`: 0.3 m.
pub const FLASHER_DEFAULT_RANGE_M: f32 = 0.3;

/// Largest flasher reach (m) taken from a table's `radius`; a larger value
/// is absurd for a playfield and falls back to [`FLASHER_DEFAULT_RANGE_M`].
pub const MAX_FLASHER_RANGE_M: f32 = 5.0;

/// Largest absolute table-frame coordinate (m) of a lamp light; a lamp
/// farther away than this is not part of the table (bad data) and casts no
/// light.
pub const MAX_LAMP_COORD_M: f32 = 100.0;

/// Intensity of an insert's light at full level (irradiance at 1 m, the
/// `pin_render` light units: `C · I / d²` at distance `d`).
///
/// 0.0025: 1.0 at 5 cm (below what a table key light gives the
/// playfield), 0.25 at 10 cm. The light sits 4 mm above the print, so on
/// the print itself it is the insert's diffuse pool
/// ([`pin_render::pbr::lamp_pool_radiance`]) that counts: in cabinet
/// lighting, with the studio key, the lit insert gives a mid-grey print
/// about 0.9 times its key-lit radiance 3 cm away and a twenty-fifth of
/// it 8 cm away. A ball between the insert and the print therefore
/// darkens its shadow there clearly while the pool is gone a few
/// centimetres further on. The earlier 0.0015 gave 60 % of that pool, and
/// a ball shadow under a lit insert darkened by under 10 % in captures at
/// play size. Higher values (0.0034 was tried) clip a dim red insert's
/// own surface under its light before full level, which hides an
/// incandescent insert's last warm-up steps.
pub const INSERT_LIGHT_INTENSITY: f32 = 0.0025;

/// Intensity of a GI lamp's light at full level and full GI tint
/// (irradiance at 1 m): 0.012 gives 1.2 at 10 cm, 0.3 at 20 cm and 0.075
/// at 40 cm, which brightens the playfield along a string by about as much
/// as a key light (warmer when the GI tint is warm) and lets a ball cast a
/// visible shadow from the lamp beside it, without washing the print out
/// (raised from 0.006 with the insert, keeping GI above an insert).
pub const GI_LIGHT_INTENSITY: f32 = 0.012;

/// Intensity of a flasher's light at full level (irradiance at 1 m): 0.05,
/// four times a GI lamp and 20 times an insert, so a firing flasher is by
/// far the brightest light near it (5 at 10 cm, 0.56 at 30 cm).
pub const FLASHER_LIGHT_INTENSITY: f32 = 0.05;

/// Colour (linear RGB) of an insert or GI lamp without a `color`: white.
pub const DEFAULT_LAMP_COLOR: [f32; 3] = [1.0, 1.0, 1.0];

/// Colour (linear RGB) of a flasher without a `color`: a cool white
/// (sRGB about `#e8f1ff`).
pub const DEFAULT_FLASHER_COLOR: [f32; 3] = [0.80, 0.88, 1.0];

/// The default colour of a lamp of `kind` (linear RGB):
/// [`DEFAULT_FLASHER_COLOR`] for flashers, [`DEFAULT_LAMP_COLOR`]
/// otherwise.
pub fn lamp_default_color(kind: LampKind) -> [f32; 3] {
    match kind {
        LampKind::Flasher => DEFAULT_FLASHER_COLOR,
        LampKind::Insert | LampKind::Gi => DEFAULT_LAMP_COLOR,
    }
}

/// One sRGB-encoded 8-bit channel as linear light (`0..=1`, the sRGB
/// transfer function).
pub fn lamp_srgb_to_linear(c: u8) -> f32 {
    let x = f32::from(c) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        libm::powf((x + 0.055) / 1.055, 2.4)
    }
}

/// Parses a lamp `color` (`#rrggbb`, sRGB, either case) into linear RGB;
/// `None` for anything else (any length, any bytes: never panics).
pub fn lamp_parse_color(text: &str) -> Option<[f32; 3]> {
    let b = text.as_bytes();
    if b.len() != 7 || b[0] != b'#' || !b[1..].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let ch = |i: usize| u8::from_str_radix(&text[i..i + 2], 16).ok();
    Some([
        lamp_srgb_to_linear(ch(1)?),
        lamp_srgb_to_linear(ch(3)?),
        lamp_srgb_to_linear(ch(5)?),
    ])
}

/// The intensity of a lamp of `kind` at full level: [`INSERT_LIGHT_INTENSITY`],
/// [`GI_LIGHT_INTENSITY`] or [`FLASHER_LIGHT_INTENSITY`].
pub fn lamp_intensity(kind: LampKind) -> f32 {
    match kind {
        LampKind::Insert => INSERT_LIGHT_INTENSITY,
        LampKind::Gi => GI_LIGHT_INTENSITY,
        LampKind::Flasher => FLASHER_LIGHT_INTENSITY,
    }
}

/// `true` when `radius_m` is a usable flasher reach: finite, positive and
/// at most [`MAX_FLASHER_RANGE_M`].
pub fn lamp_radius_is_valid(radius_m: f32) -> bool {
    radius_m.is_finite() && radius_m > 0.0 && radius_m <= MAX_FLASHER_RANGE_M
}

/// The reach (m) of a lamp of `kind`: [`INSERT_LIGHT_RANGE_M`],
/// [`GI_LIGHT_RANGE_M`], or for a flasher its `radius_m` when
/// [valid](lamp_radius_is_valid), else [`FLASHER_DEFAULT_RANGE_M`]
/// (`radius_m` is ignored for other kinds). Always finite and positive.
pub fn lamp_range_m(kind: LampKind, radius_m: Option<f32>) -> f32 {
    match kind {
        LampKind::Insert => INSERT_LIGHT_RANGE_M,
        LampKind::Gi => GI_LIGHT_RANGE_M,
        LampKind::Flasher => radius_m
            .filter(|r| lamp_radius_is_valid(*r))
            .unwrap_or(FLASHER_DEFAULT_RANGE_M),
    }
}

/// `true` when `p` (table frame, m) is a usable lamp position: every
/// coordinate finite and within [`MAX_LAMP_COORD_M`].
pub fn lamp_position_is_valid(p: [f32; 3]) -> bool {
    p.iter()
        .all(|c| c.is_finite() && c.abs() <= MAX_LAMP_COORD_M)
}

/// The room-frame light of `source` at full level (REQ-VIS-004): its
/// position through `room_from_table`, its colour (each channel clamped to
/// `0..=1`, non-finite as 0), [`lamp_intensity`] and [`lamp_range_m`] of
/// its kind, its bulb ([`pin_render::pbr::LampKind`]) from
/// [`LampSource::incandescent`], GI strings marked for the snapshot's GI
/// tint. `None` (no light) for an invalid position
/// ([`lamp_position_is_valid`]), a black colour, or a position that is not
/// finite in the room frame.
pub fn lamp_light(source: &LampSource, room_from_table: &Mat4) -> Option<LampLight> {
    if !lamp_position_is_valid(source.position) {
        return None;
    }
    let position = transform_point(room_from_table, source.position);
    if !position.iter().all(|c| c.is_finite()) {
        return None;
    }
    let color = source.color.map(|c| {
        if c.is_finite() {
            c.clamp(0.0, 1.0)
        } else {
            0.0
        }
    });
    if color.iter().all(|c| *c <= 0.0) {
        return None;
    }
    Some(LampLight {
        lamp: source.lamp,
        position,
        color,
        intensity: lamp_intensity(source.kind),
        range: lamp_range_m(source.kind, source.radius_m),
        kind: if source.incandescent {
            pin_render::pbr::LampKind::Incandescent
        } else {
            pin_render::pbr::LampKind::Led
        },
        gi: source.kind == LampKind::Gi,
    })
}

/// The table's lamps as lights of the PBR frame (REQ-VIS-004): the
/// room-frame [`LampLight`] of every usable [`LampSource`] (lamp-index
/// order), the warm-up of every lamp ([`LampBank`]: incandescent bulbs per
/// [`LampSource::incandescent`], every other lamp an LED, the `led`
/// default of `[[lamps]] response`), and the per-frame light list: the
/// fixed lights first, then the lit lamps, at most
/// [`MAX_LIGHTS`](pin_render::pbr::MAX_LIGHTS) in all (the rest dropped in
/// lamp order and counted, never a panic).
///
/// Allocation-free after [`new`](Self::new) (fixed-capacity lists).
#[derive(Clone, Debug)]
pub struct LampLighting {
    lamps: Vec<LampLight>,
    rails: Vec<PointLight>,
    gi: [bool; pin_core::snapshot::MAX_LAMPS],
    bank: LampBank,
    lamp_lights: LightList,
    lights: LightList,
    /// Tick and commanded levels of the last [`update`](Self::update).
    last: Option<(u64, [f32; pin_core::snapshot::MAX_LAMPS])>,
    /// Bulb kind per lamp (re-applied when the bank is rebuilt).
    kinds: [pin_render::pbr::LampKind; pin_core::snapshot::MAX_LAMPS],
}

impl LampLighting {
    /// The lighting of `sources` (table frame) placed by `room_from_table`.
    /// Sources without a usable light ([`lamp_light`] `None`) still set
    /// their lamp's bulb kind; the lights are ordered by lamp index (stable
    /// for equal indices).
    pub fn new(sources: &[LampSource], room_from_table: &Mat4) -> LampLighting {
        let mut kinds = [pin_render::pbr::LampKind::Led; pin_core::snapshot::MAX_LAMPS];
        let mut gi = [false; pin_core::snapshot::MAX_LAMPS];
        for s in sources {
            if let Some(k) = kinds.get_mut(s.lamp) {
                gi[s.lamp] = s.kind == LampKind::Gi;
                *k = if s.incandescent {
                    pin_render::pbr::LampKind::Incandescent
                } else {
                    pin_render::pbr::LampKind::Led
                };
            }
        }
        let mut lamps: Vec<LampLight> = sources
            .iter()
            .filter_map(|s| lamp_light(s, room_from_table))
            .collect();
        lamps.sort_by_key(|l| l.lamp);
        LampLighting {
            lamps,
            rails: Vec::new(),
            gi,
            bank: Self::bank_of(&kinds),
            lamp_lights: LightList::new(),
            lights: LightList::new(),
            last: None,
            kinds,
        }
    }

    /// Recessed washes below the glass along both inside rails. The
    /// front pair illuminates the flippers. Use a warmer light at the
    /// slings and a cool return over the upper lanes. All dimensions in m.
    pub(super) fn fit_rails(
        &mut self,
        (min, max): ([f32; 2], [f32; 2]),
        room_from_table: &Mat4,
        socket: impl FnMut([f32; 3], f32),
    ) {
        self.install_rails((min, max), room_from_table, false, socket);
    }

    /// Early cabinets retain their original warm, indirect GI behind the
    /// wooden side mouldings without exposed LEDs.
    pub(super) fn incandescent_rails(&mut self, plan: ([f32; 2], [f32; 2]), model: &Mat4) {
        self.install_rails(plan, model, true, |_, _| {});
    }

    fn install_rails(
        &mut self,
        (min, max): ([f32; 2], [f32; 2]),
        room_from_table: &Mat4,
        incandescent: bool,
        mut socket: impl FnMut([f32; 3], f32),
    ) {
        self.rails.clear();
        let width = max[0] - min[0];
        let length = max[1] - min[1];
        // The last 42 mm lens needs 21 mm clear to the rear edge.
        if width < 0.15 || length < 0.70 {
            return;
        }
        let warm = [1.0, 0.31, 0.088];
        let ice = [0.085, 0.49, 1.0];
        let pearl = [0.83, 0.88, 1.0];
        // Offset the sockets down each side. Overlapping pools follow the
        // slings, orbits and rear return rather than evenly spaced pairs.
        // (fraction along the rail, height, colour, intensity at one metre)
        let left = [
            (0.177, 0.048, ice, 0.012),
            (0.259, 0.054, warm, 0.005),
            (0.468, 0.058, warm, 0.021),
            (0.633, 0.052, pearl, 0.005),
            (0.791, 0.046, ice, 0.018),
            (0.949, 0.054, pearl, 0.009),
        ];
        let right = [
            (0.197, 0.054, warm, 0.014),
            (0.342, 0.047, warm, 0.006),
            (0.426, 0.053, ice, 0.019),
            (0.654, 0.058, ice, 0.012),
            (0.838, 0.053, warm, 0.007),
            (0.931, 0.048, pearl, 0.018),
        ];
        let indirect = [0.175, 0.295, 0.495, 0.705, 0.90, 0.97];
        for ((l, r), y) in left.into_iter().zip(right).zip(indirect) {
            for (x, inward, socket_light) in [(min[0], 1., l), (max[0], -1., r)] {
                let (along, height, color, intensity) = if incandescent {
                    (y, 0.054, [1.0, 0.54, 0.22], 0.009)
                } else {
                    socket_light
                };
                let pos = [x + 0.013 * inward, min[1] + along * length, height];
                socket(pos, inward);
                self.rails.push(PointLight::new(
                    transform_point(room_from_table, pos),
                    color,
                    intensity,
                    if incandescent { 0.275 } else { 0.34 },
                ));
            }
        }
    }

    fn bank_of(kinds: &[pin_render::pbr::LampKind]) -> LampBank {
        let mut bank = LampBank::new();
        for (i, &k) in kinds.iter().enumerate() {
            bank.set_kind(i, k);
        }
        bank
    }

    /// The lamp lights at full level (room frame, lamp-index order).
    pub fn lamp_lights(&self) -> &[LampLight] {
        &self.lamps
    }

    /// Move an inferred point light in room space. A black or invalid
    /// source can have an emission binding without casting light.
    pub(super) fn move_source(&mut self, lamp: usize, position: [f32; 3]) {
        if let Ok(i) = self.lamps.binary_search_by_key(&lamp, |light| light.lamp) {
            self.lamps[i].position = position;
        }
    }

    /// Advances the warm-up to `snap` (1 tick = 1 ms): the first update
    /// only records the tick (lamps start dark); a later tick moves every
    /// lamp toward its commanded level along its bulb's curve; a tick that
    /// goes backwards (a replay seek) snaps every lamp to its commanded
    /// level; the same tick with the same commanded levels changes nothing.
    /// The same tick with different commanded levels cannot come from a
    /// running simulation (levels change only as ticks advance), so it is
    /// a discontinuity like a seek and snaps too.
    pub fn update(&mut self, snap: &FrameStateSnapshot) {
        if let Some((tick, levels)) = &self.last
            && *tick == snap.tick
            && levels != &snap.lamps
        {
            // Snap: a fresh bank moved backwards to `snap.tick`.
            self.bank = Self::bank_of(&self.kinds);
            self.bank.update_levels(u64::MAX, &snap.lamps);
            self.bank.update_levels(0, &snap.lamps);
            self.bank.update_levels(snap.tick, &snap.lamps);
        } else {
            self.bank.update(snap);
        }
        self.last = Some((snap.tick, snap.lamps));
    }

    /// The warmed-up level (`0..=1`) of lamp `lamp`; 0 past
    /// [`MAX_LAMPS`](pin_core::snapshot::MAX_LAMPS).
    pub fn level(&self, lamp: usize) -> f32 {
        self.bank.level(lamp)
    }

    /// Match the bulb to its light, including a GI blackout. Fold the
    /// per-channel tint into emission, leaving the unlit lens colour intact.
    pub(super) fn illuminate(
        &self,
        lamp: usize,
        gi: [f32; 4],
        draw: &mut pin_render::pbr::DrawItem,
    ) {
        draw.emission = self.level(lamp);
        if self.gi.get(lamp).copied().unwrap_or(false) {
            let m = &mut draw.material;
            let power = m.lamp_emissive * draw.emission * gi[3];
            for ((channel, base), tint) in m.emissive.iter_mut().zip(m.base_color).zip(gi) {
                *channel += base * tint * power;
            }
            m.lamp_emissive = 0.0;
        }
    }

    /// Rebuilds the frame's light list: `fixed` first (the key lights),
    /// then each lamp light at its warmed-up level (lamps below
    /// [`LIGHT_OFF_LEVEL`](pin_render::pbr::LIGHT_OFF_LEVEL) skipped), GI
    /// strings tinted by `gi` (`rgb · a`). Rail washes use any free slots.
    pub fn build(&mut self, fixed: &[PointLight], gi: [f32; 4]) {
        build_light_list(&self.lamps, &self.bank, gi, &mut self.lamp_lights);
        self.lights.clear();
        for l in fixed.iter().chain(self.lamp_lights.as_slice()) {
            self.lights.push(*l);
        }
        // Scripted lights have priority over decorative rail lighting.
        for mut light in self.rails.iter().copied() {
            if self.lights.is_full() {
                break;
            }
            for (v, c) in light.color.iter_mut().zip(gi) {
                *v *= c * gi[3];
            }
            if light.is_active() {
                self.lights.push(light);
            }
        }
    }

    /// The lights of the last [`build`](Self::build).
    pub fn lights(&self) -> &[PointLight] {
        self.lights.as_slice()
    }

    /// Lights of the last [`build`](Self::build) dropped because the frame
    /// already held [`MAX_LIGHTS`](pin_render::pbr::MAX_LIGHTS).
    pub fn rejected(&self) -> u64 {
        self.lights
            .rejected()
            .saturating_add(self.lamp_lights.rejected())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn incandescent_rails_provide_only_warm_fill() {
        let mut lights = LampLighting::new(&[], &IDENTITY);
        lights.incandescent_rails(([0., 0.], [0.5, 1.]), &IDENTITY);
        assert!(!lights.rails.is_empty());
        for light in lights.rails {
            let [red, green, blue] = light.color;
            assert!(red > green && green > blue && blue > 0. && light.intensity > 0.);
        }
    }

    #[test]
    fn req_vis_004_rail_pools_overlap_while_lenses_clear_on_short_tables() {
        let mut lamps = LampLighting::new(&[], &IDENTITY);
        for length in [0.70, 1.07, 1.20] {
            let mut lenses = Vec::new();
            let plan = ([0., 0.], [0.514, length]);
            lamps.fit_rails(plan, &IDENTITY, |pos, _| lenses.push(pos));
            assert_eq!(lenses.len(), 12);
            for (light, pos) in lamps.rails.iter().zip(&lenses) {
                assert_eq!(light.position, *pos);
                assert!(pos[1] >= 0.021 && pos[1] + 0.021 <= length);
            }
            for row in lamps.rails.windows(3) {
                let gap = row[2].position[1] - row[0].position[1];
                assert!(gap > 0.042 && gap < row[0].range + row[2].range);
            }
            lamps.incandescent_rails(plan, &IDENTITY);
            for pair in lamps.rails.chunks_exact(2) {
                assert_eq!(pair[0].position[1], pair[1].position[1]);
                assert_eq!((pair[0].range, pair[0].intensity), (0.275, 0.009));
            }
        }
    }

    use super::*;

    use pin_core::snapshot::MAX_LAMPS;
    use pin_render::pbr::MAX_LIGHTS;
    use pin_render::pbr::math::IDENTITY;

    fn source(lamp: usize, kind: LampKind, position: [f32; 3]) -> LampSource {
        LampSource {
            lamp,
            kind,
            position,
            color: [1.0, 0.0, 0.0],
            radius_m: None,
            incandescent: false,
        }
    }

    fn snap_at(tick: u64, lamps: &[(usize, f32)]) -> FrameStateSnapshot {
        let mut s = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
        for &(l, v) in lamps {
            s.lamps[l] = v;
        }
        s
    }

    /// REQ-VIS-004: the lamp light constants are the values of the #102
    /// brief, and a flasher is the strongest light, then GI, then inserts.
    #[test]
    fn req_vis_004_lamp_constants() {
        assert_eq!(LAMP_INSERT_LIFT_M, 0.004);
        assert_eq!(INSERT_LIGHT_RANGE_M, 0.25);
        assert_eq!(GI_LIGHT_RANGE_M, 0.6);
        assert_eq!(FLASHER_DEFAULT_RANGE_M, 0.3);
        const {
            assert!(FLASHER_LIGHT_INTENSITY > GI_LIGHT_INTENSITY);
            assert!(GI_LIGHT_INTENSITY > INSERT_LIGHT_INTENSITY && INSERT_LIGHT_INTENSITY > 0.0);
        }
        assert_eq!(lamp_intensity(LampKind::Insert), INSERT_LIGHT_INTENSITY);
        assert_eq!(lamp_intensity(LampKind::Gi), GI_LIGHT_INTENSITY);
        assert_eq!(lamp_intensity(LampKind::Flasher), FLASHER_LIGHT_INTENSITY);
        // An insert tints within 0.1 m without white-out at 5 cm: the
        // irradiance at 5 cm is below a key light's 0.35 / 0.5^2 = 1.4.
        let e = |i: f32, d: f32| i / (d * d);
        assert!(e(INSERT_LIGHT_INTENSITY, 0.05) < 1.4 && e(INSERT_LIGHT_INTENSITY, 0.1) > 0.1);
        assert_eq!(lamp_default_color(LampKind::Insert), DEFAULT_LAMP_COLOR);
        assert_eq!(lamp_default_color(LampKind::Gi), DEFAULT_LAMP_COLOR);
        assert_eq!(lamp_default_color(LampKind::Flasher), DEFAULT_FLASHER_COLOR);
        // The flasher default is a cool white: blue ≥ green ≥ red.
        let c = DEFAULT_FLASHER_COLOR;
        assert!(c[2] >= c[1] && c[1] >= c[0] && c[0] > 0.5);
    }

    /// Lamp calibration against the studio key in cabinet lighting: on a
    /// mid-grey print (diffuse albedo 0.4) at the key's incidence, a lit
    /// insert's pool 3 cm away is at least 0.8 of the key-lit radiance (so
    /// a ball blocking it darkens its shadow by over 15 % even when it
    /// hides only 40 % of the glow) and at most 0.1 of it 8 cm away (a
    /// local pool, not a wash); a GI lamp at 10 cm adds at least 2 %; right
    /// beside an insert (1 cm) the pool and key together stay below 4 times
    /// the key alone on a bright print (albedo 0.8), short of a blow-out
    /// through the tonemapper's shoulder.
    #[test]
    fn lamp_pool_calibration_against_the_key() {
        use pin_render::pbr::lamp_pool_radiance;
        let key = |albedo: f32| {
            let l = STUDIO_DIRECTION;
            let n_dot_l = -l[2] / (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
            STUDIO_IRRADIANCE * n_dot_l * albedo / std::f32::consts::PI
        };
        let pool = |i: f32, range: f32, lateral: f32, lift: f32, albedo: f32| {
            let d = lateral.hypot(lift);
            lamp_pool_radiance(i, range, d, lift / d, albedo)
        };
        let insert = |lateral: f32, albedo: f32| {
            pool(
                INSERT_LIGHT_INTENSITY,
                INSERT_LIGHT_RANGE_M,
                lateral,
                LAMP_INSERT_LIFT_M,
                albedo,
            )
        };
        let near = insert(0.03, 0.4) / key(0.4);
        let far = insert(0.08, 0.4) / key(0.4);
        let gi = pool(GI_LIGHT_INTENSITY, GI_LIGHT_RANGE_M, 0.10, 0.01, 0.4) / key(0.4);
        let beside = (insert(0.01, 0.8) + key(0.8)) / key(0.8);
        assert!(near >= 0.8, "insert pool at 3 cm: {near} of the key");
        assert!(far <= 0.1, "insert pool at 8 cm: {far} of the key");
        assert!(gi >= 0.02, "GI pool at 10 cm: {gi} of the key");
        assert!(beside < 4.0, "beside an insert: {beside} times the key");
        // A ball hiding 40 % of the glow 3 cm away darkens by over 15 %.
        assert!(0.4 * near / (1.0 + near) > 0.15);
    }

    /// REQ-VIS-004: `#rrggbb` (sRGB) to linear RGB; anything else is `None`.
    #[test]
    fn req_vis_004_lamp_colour_parsing() {
        assert_eq!(lamp_parse_color("#ff0000"), Some([1.0, 0.0, 0.0]));
        assert_eq!(lamp_parse_color("#FFFFFF"), Some([1.0, 1.0, 1.0]));
        let g = lamp_parse_color("#808080").unwrap();
        assert!((g[0] - 0.2158605).abs() < 1e-5, "{g:?}");
        let lo = lamp_parse_color("#0a0a0a").unwrap();
        assert!((lo[0] - 10.0 / 255.0 / 12.92).abs() < 1e-7);
        assert_eq!(lamp_srgb_to_linear(0), 0.0);
        assert_eq!(lamp_srgb_to_linear(255), 1.0);
        for bad in [
            "", "#", "#fff", "ff0000", "#ff00000", "#gg0000", " #ff0000", "#ff 000", "#ff00é",
            "red", "#-10000",
        ] {
            assert_eq!(lamp_parse_color(bad), None, "{bad:?}");
        }
    }

    /// REQ-VIS-004: a flasher's reach is its valid radius, else the default;
    /// other kinds ignore the radius.
    #[test]
    fn req_vis_004_lamp_range_selection() {
        assert_eq!(lamp_range_m(LampKind::Flasher, Some(0.12)), 0.12);
        assert_eq!(
            lamp_range_m(LampKind::Flasher, Some(MAX_FLASHER_RANGE_M)),
            5.0
        );
        for bad in [
            None,
            Some(0.0),
            Some(-0.1),
            Some(f32::NAN),
            Some(f32::INFINITY),
            Some(MAX_FLASHER_RANGE_M * 2.0),
        ] {
            assert_eq!(
                lamp_range_m(LampKind::Flasher, bad),
                FLASHER_DEFAULT_RANGE_M,
                "{bad:?}"
            );
        }
        assert_eq!(
            lamp_range_m(LampKind::Insert, Some(1.0)),
            INSERT_LIGHT_RANGE_M
        );
        assert_eq!(lamp_range_m(LampKind::Gi, Some(1.0)), GI_LIGHT_RANGE_M);
        assert!(lamp_position_is_valid([0.0, 1.0, -2.0]));
        assert!(!lamp_position_is_valid([f32::NAN, 0.0, 0.0]));
        assert!(!lamp_position_is_valid([0.0, 1e30, 0.0]));
    }

    /// REQ-VIS-004: a source becomes a room-frame light of its kind's
    /// intensity and reach; unusable sources give none.
    #[test]
    fn req_vis_004_lamp_light_of_a_source() {
        let mut m = IDENTITY;
        m[3] = [1.0, 2.0, 3.0, 1.0];
        let mut s = source(7, LampKind::Gi, [0.1, 0.2, 0.0]);
        s.incandescent = true;
        let l = lamp_light(&s, &m).unwrap();
        assert_eq!(l.lamp, 7);
        assert_eq!(l.position, [1.1, 2.2, 3.0]);
        assert_eq!(
            (l.intensity, l.range),
            (GI_LIGHT_INTENSITY, GI_LIGHT_RANGE_M)
        );
        assert_eq!(l.kind, pin_render::pbr::LampKind::Incandescent);
        assert!(l.gi);
        s.kind = LampKind::Flasher;
        s.radius_m = Some(0.2);
        s.incandescent = false;
        let l = lamp_light(&s, &m).unwrap();
        assert_eq!((l.range, l.gi), (0.2, false));
        assert_eq!(l.kind, pin_render::pbr::LampKind::Led);
        s.color = [f32::NAN, 2.0, -1.0];
        assert_eq!(lamp_light(&s, &m).unwrap().color, [0.0, 1.0, 0.0]);
        s.color = [0.0; 3];
        assert_eq!(lamp_light(&s, &m), None);
        s.color = [1.0; 3];
        s.position = [f32::INFINITY, 0.0, 0.0];
        assert_eq!(lamp_light(&s, &m), None);
        s.position = [0.0; 3];
        m[3][0] = f32::NAN;
        assert_eq!(lamp_light(&s, &m), None);
    }

    /// REQ-VIS-004 warm-up: an incandescent lamp commanded to 1.0 is dimmer
    /// after 1 ms than after 20 ms and within 1 % of 1.0 after 100 ms
    /// (τ 4.5 ms); an LED is there much sooner; a backwards tick snaps to
    /// the commanded level; the same tick twice changes nothing.
    #[test]
    fn req_vis_004_lamp_warm_up() {
        let mut bulb = source(3, LampKind::Insert, [0.0; 3]);
        bulb.incandescent = true;
        let led = source(4, LampKind::Insert, [0.1, 0.0, 0.0]);
        let mut l = LampLighting::new(&[bulb, led], &IDENTITY);
        l.update(&snap_at(1000, &[]));
        assert_eq!(l.level(3), 0.0);
        let on = [(3, 1.0), (4, 1.0)];
        l.update(&snap_at(1001, &on));
        let (b1, d1) = (l.level(3), l.level(4));
        l.update(&snap_at(1001, &on));
        assert_eq!(
            (l.level(3), l.level(4)),
            (b1, d1),
            "same tick changes nothing"
        );
        l.update(&snap_at(1020, &on));
        let b20 = l.level(3);
        l.update(&snap_at(1100, &on));
        let b100 = l.level(3);
        assert!(b1 < b20 && b20 < b100, "{b1} {b20} {b100}");
        assert!((b1 - 0.199).abs() < 0.01, "{b1}");
        assert!((b100 - 1.0).abs() <= 0.01, "{b100}");
        assert!(d1 > 0.95 && d1 > 4.0 * b1, "LED {d1} vs bulb {b1}");
        // Switch off, cool a little, then seek backwards: snap.
        l.update(&snap_at(1102, &[]));
        assert!(l.level(3) > 0.5 && l.level(4) < 0.01);
        l.update(&snap_at(500, &[(3, 1.0)]));
        assert_eq!((l.level(3), l.level(4)), (1.0, 0.0));
        // The same tick with other commanded levels is a discontinuity.
        l.update(&snap_at(500, &[(4, 1.0)]));
        assert_eq!((l.level(3), l.level(4)), (0.0, 1.0));
        l.update(&snap_at(0, &[(3, 0.5)]));
        l.update(&snap_at(0, &[(3, 0.25)]));
        assert_eq!(l.level(3), 0.25);
        assert_eq!(l.level(MAX_LAMPS), 0.0);
        assert_eq!(l.level(usize::MAX), 0.0);
    }

    #[test]
    fn req_vis_004_cabinet_rails_follow_gi_after_scripted_lamps() {
        let mut lights = LampLighting::new(&[source(3, LampKind::Insert, [0.; 3])], &IDENTITY);
        lights.fit_rails(([0., 0.], [0.5, 1.]), &IDENTITY, |_, _| {});
        lights.update(&snap_at(0, &[]));
        lights.update(&snap_at(50, &[(3, 1.)]));
        lights.build(&[], [0.; 4]);
        assert_eq!(lights.lights().len(), 1);
        let insert = lights.lights()[0];
        lights.build(&[], [0., 0., 1., 0.5]);
        assert_eq!(lights.lights()[0], insert);
        let rails = &lights.lights()[1..];
        assert_eq!(rails.len(), 12);
        for light in rails {
            assert_eq!(&light.color[..2], &[0.; 2]);
            assert!(light.color[2] > 0. && light.color[2] <= 0.5);
            let [x, y, z] = light.position;
            assert!((0.0..0.5).contains(&x) && (0.0..1.0).contains(&y));
            assert!((0.0..0.09).contains(&z));
        }
        lights.build(&[insert; pin_render::pbr::MAX_LIGHTS - 1], [1.; 4]);
        assert_eq!(lights.lights().last(), Some(&insert));
        assert_eq!(lights.rejected(), 0);
    }

    /// REQ-VIS-004: the frame's lights are the fixed lights, then the lit
    /// lamps in lamp order; GI is tinted by `gi` and vanishes at zero;
    /// never more than MAX_LIGHTS, the rest counted.
    #[test]
    fn req_vis_004_lamp_light_list() {
        let fixed = [PointLight::new([0.0, 0.0, 2.0], [1.0; 3], 0.5, 5.0); 2];
        let mut gi = source(9, LampKind::Gi, [0.0; 3]);
        gi.color = [1.0; 3];
        let ins = source(2, LampKind::Insert, [0.2, 0.0, 0.0]);
        let mut l = LampLighting::new(&[gi, ins], &IDENTITY);
        assert_eq!(
            l.lamp_lights().iter().map(|x| x.lamp).collect::<Vec<_>>(),
            [2, 9]
        );
        l.update(&snap_at(0, &[]));
        l.update(&snap_at(50, &[(2, 1.0), (9, 1.0)]));
        l.build(&fixed, [0.0; 4]);
        assert_eq!(l.lights().len(), 3, "GI with gi = 0 casts nothing");
        assert_eq!(&l.lights()[..2], &fixed);
        assert_eq!(l.lights()[2].color, [1.0, 0.0, 0.0]);
        l.build(&fixed, [1.0, 0.5, 0.25, 0.8]);
        assert_eq!(l.lights().len(), 4);
        let g = l.lights()[3];
        assert_eq!(g.color, [0.8, 0.4, 0.2]);
        assert!((g.intensity - GI_LIGHT_INTENSITY).abs() < 1e-6);
        assert_eq!(l.rejected(), 0);
        // 200 lit inserts: 128 lights in all, the rest counted.
        let many: Vec<_> = (0..200)
            .map(|i| source(i, LampKind::Insert, [i as f32 * 0.01, 0.0, 0.0]))
            .collect();
        let mut l = LampLighting::new(&many, &IDENTITY);
        let lit: Vec<_> = (0..200).map(|i| (i, 1.0)).collect();
        l.update(&snap_at(0, &[]));
        l.update(&snap_at(100, &lit));
        l.build(&fixed, [1.0; 4]);
        assert_eq!(l.lights().len(), MAX_LIGHTS);
        assert_eq!(l.rejected(), 200 + 2 - MAX_LIGHTS as u64);
        // Dropped in lamp order: the last kept light is lamp 125.
        assert_eq!(l.lights()[MAX_LIGHTS - 1].position[0], 125.0 * 0.01);
    }

    fn arb_source() -> impl proptest::strategy::Strategy<Value = LampSource> {
        use proptest::prelude::*;
        let coord = prop_oneof![
            6 => -2.0f32..2.0,
            1 => proptest::num::f32::ANY,
            1 => Just(f32::NAN),
            1 => Just(1e30f32),
        ];
        let kind =
            proptest::sample::select(vec![LampKind::Insert, LampKind::Gi, LampKind::Flasher]);
        let colour = prop_oneof![
            3 => any::<[u8; 3]>().prop_map(|c| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])),
            1 => ".{0,9}",
        ];
        let radius = proptest::option::of(prop_oneof![
            3 => 0.0f32..3.0,
            1 => proptest::num::f32::ANY,
        ]);
        (
            0usize..300,
            kind,
            [coord.clone(), coord.clone(), coord],
            colour,
            radius,
            any::<bool>(),
        )
            .prop_map(
                |(lamp, kind, position, text, radius_m, incandescent)| LampSource {
                    lamp,
                    kind,
                    position,
                    color: lamp_parse_color(&text).unwrap_or(lamp_default_color(kind)),
                    radius_m,
                    incandescent,
                },
            )
    }

    proptest::proptest! {
        /// REQ-VIS-004 / R11: for arbitrary sources (any positions, radii,
        /// colour text), levels, GI tints and ticks the lamp-light builder
        /// never panics, never emits an inactive or NaN light, never
        /// exceeds MAX_LIGHTS, and orders the lamp lights by lamp index.
        #[test]
        fn req_vis_004_lamp_light_builder_is_total(
            sources in proptest::collection::vec(arb_source(), 0..200),
            levels in proptest::collection::vec(
                (0usize..MAX_LAMPS, proptest::num::f32::ANY), 0..64),
            gi in proptest::array::uniform4(proptest::num::f32::ANY),
            ticks in proptest::collection::vec(0u64..1000, 1..4),
        ) {
            let mut m = IDENTITY;
            m[3] = [0.0, 0.0, 0.8, 1.0];
            let mut l = LampLighting::new(&sources, &m);
            let order: Vec<usize> = l.lamp_lights().iter().map(|x| x.lamp).collect();
            proptest::prop_assert!(order.windows(2).all(|w| w[0] <= w[1]));
            let fixed = key_lights([0.0; 3], [0.52, 1.07, 0.0]);
            for t in ticks {
                l.update(&snap_at(t, &levels));
                l.build(&fixed, gi);
                let lights = l.lights();
                proptest::prop_assert!(lights.len() <= MAX_LIGHTS);
                proptest::prop_assert_eq!(&lights[..fixed.len()], &fixed[..]);
                for p in lights {
                    proptest::prop_assert!(p.is_active(), "{:?}", p);
                    proptest::prop_assert!(!p.position.iter().any(|c| c.is_nan()));
                }
                // The lamp lights are the lit lamps in lamp order.
                let lit: Vec<[f32; 3]> = l
                    .lamp_lights()
                    .iter()
                    .filter(|x| l.level(x.lamp) >= pin_render::pbr::LIGHT_OFF_LEVEL)
                    .map(|x| x.position)
                    .collect();
                let got: Vec<[f32; 3]> =
                    lights[fixed.len()..].iter().map(|p| p.position).collect();
                proptest::prop_assert!(got.len() <= lit.len());
                let mut it = lit.iter();
                for g in &got {
                    proptest::prop_assert!(it.any(|p| p == g), "light out of lamp order");
                }
            }
        }

        /// REQ-VIS-004: colour parsing and range selection are total and
        /// bounded for any input.
        #[test]
        fn req_vis_004_lamp_helpers_total(
            text in ".{0,12}",
            bytes in proptest::array::uniform3(proptest::num::u8::ANY),
            r in proptest::num::f32::ANY,
        ) {
            if let Some(c) = lamp_parse_color(&text) {
                proptest::prop_assert!(c.iter().all(|v| (0.0..=1.0).contains(v)));
            }
            let hex = format!("#{:02X}{:02x}{:02x}", bytes[0], bytes[1], bytes[2]);
            let c = lamp_parse_color(&hex).unwrap();
            for k in 0..3 {
                proptest::prop_assert_eq!(c[k], lamp_srgb_to_linear(bytes[k]));
            }
            for kind in [LampKind::Insert, LampKind::Gi, LampKind::Flasher] {
                let range = lamp_range_m(kind, Some(r));
                proptest::prop_assert!(range.is_finite() && range > 0.0);
                proptest::prop_assert!(range <= MAX_FLASHER_RANGE_M);
            }
        }
    }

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
