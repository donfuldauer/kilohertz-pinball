//! Generator-side shapes of the parts kit: post decoration, rollover wire
//! loops, library materials and the geometry-only flipper configuration of
//! a `[[flippers]]` entry. Metres, playfield frame.

use crate::layout::glb::FlatMaterial;
use crate::layout::materials::srgb_to_linear;
use crate::layout::mesh::{self, Mesh};
use pin_core::schema::parts::{MaterialDef, parse_color};
use pin_core::schema::table::FlipperDef;
use pin_core::{
    CabinetInput, CoilId, FlipperConfig, FlipperId, FlipperShape, FlipperStagingMode, SwitchId,
};

/// Rubber section of a `rubber = true` layout post without a ring style,
/// mm (the built-in ring sizes' smaller section).
pub(crate) const POST_RUBBER_SECTION_MM: f32 = 3.2;
/// Height of a ball's centre above its floor for the standard ball, mm:
/// where a post's rubber ring sits (kept inside the post).
pub(crate) const RING_HEIGHT_MM: f32 = 13.5;
/// Thickness of a star-post plate on the post's top, mm.
pub(crate) const STAR_PLATE_MM: f32 = 1.0;
/// Height of a post's metal cap above its top, mm.
pub(crate) const CAP_HEIGHT_MM: f32 = 1.5;
/// Cap radius as a fraction of the post radius.
pub(crate) const CAP_RADIUS_FRACTION: f64 = 0.6;
/// Inner radius of a star as a fraction of its outer radius.
const STAR_INNER_FRACTION: f64 = 0.5;
/// Sides of a ring's or rollover wire's cross-section.
const SECTION_SIDES: usize = 8;
/// Half length of a rollover wire loop along `y`, mm.
const ROLLOVER_HALF_LENGTH_MM: f64 = 12.0;
/// Height of a rollover wire loop's crown, mm.
const ROLLOVER_HEIGHT_MM: f64 = 5.0;
/// Wire radius of a rollover loop, mm.
const ROLLOVER_WIRE_MM: f32 = 0.8;
/// Library material of a rollover wire.
pub(crate) const WIRE_MATERIAL: &str = "chrome";
/// Samples along a rollover loop.
const ROLLOVER_SAMPLES: usize = 17;

/// The flat-colour glTF material of a library material: its id, base
/// colour (sRGB to linear) with its `alpha`, metallic and roughness.
pub(crate) fn flat_material(def: &MaterialDef) -> FlatMaterial {
    let rgb = parse_color(&def.base_color).unwrap_or([255, 255, 255]);
    let clamp01 = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    FlatMaterial {
        name: def.id.clone(),
        base_color: [
            srgb_to_linear(rgb[0]),
            srgb_to_linear(rgb[1]),
            srgb_to_linear(rgb[2]),
            clamp01(def.alpha),
        ],
        metallic: clamp01(def.metallic),
        roughness: clamp01(def.roughness),
    }
}

/// A rubber ring around a post of radius `r` (m) centred at `center`: a
/// torus of cross-section `section` (m, at most `r`) whose outer radius is
/// `r` (the collider's), its centre line at height `z` (m).
pub(crate) fn post_ring(center: [f64; 2], r: f64, section: f64, z: f64) -> Mesh {
    let s = section.clamp(1.0e-5, r);
    let rho = 0.5 * s;
    let big = r - rho;
    let n = mesh::circle_sides(r);
    let mut m = Mesh::default();
    for i in 0..n {
        let u = mesh::ring(i, n);
        for j in 0..SECTION_SIDES {
            let w = mesh::ring(j, SECTION_SIDES);
            let plan = big + rho * w[0];
            m.vertex(
                [
                    (center[0] + plan * u[0]) as f32,
                    (center[1] + plan * u[1]) as f32,
                    (z + rho * w[1]) as f32,
                ],
                [(w[0] * u[0]) as f32, (w[0] * u[1]) as f32, w[1] as f32],
            );
        }
    }
    let (n, k) = (n as u32, SECTION_SIDES as u32);
    for i in 0..n {
        let i1 = (i + 1) % n;
        for j in 0..k {
            let j1 = (j + 1) % k;
            let (a, b, c, d) = (i * k + j, i1 * k + j, i1 * k + j1, i * k + j1);
            m.indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    m
}

/// A star plate of `points` points (outer radius `r`, inner `r / 2`, one
/// point toward `+y`) centred at `center`, from `z0` to `z1` (m).
pub(crate) fn post_star(center: [f64; 2], r: f64, points: u32, z0: f32, z1: f32) -> Mesh {
    let n = points.clamp(3, 24) as usize;
    let outline: Vec<[f64; 2]> = (0..2 * n)
        .map(|k| {
            let a = core::f64::consts::FRAC_PI_2 + core::f64::consts::PI * k as f64 / n as f64;
            let rad = if k % 2 == 0 {
                r
            } else {
                STAR_INNER_FRACTION * r
            };
            [
                center[0] + rad * libm::cos(a),
                center[1] + rad * libm::sin(a),
            ]
        })
        .collect();
    let mut m = Mesh::default();
    let len = outline.len();
    for k in 0..len {
        let (a, b) = (outline[k], outline[(k + 1) % len]);
        let p = |q: [f64; 2], z: f32| [q[0] as f32, q[1] as f32, z];
        m.quad(p(a, z0), p(b, z0), p(b, z1), p(a, z1));
    }
    let mut cap = outline.clone();
    cap.push(center);
    let tris: Vec<[usize; 3]> = (0..len).map(|k| [len, k, (k + 1) % len]).collect();
    m.flat(&cap, &tris, z1);
    m
}

/// A metal cap on a post of radius `r` (m): a disc of
/// [`CAP_RADIUS_FRACTION`]` × r` from `z0` to `z1`.
pub(crate) fn post_cap(center: [f64; 2], r: f64, z0: f32, z1: f32) -> Mesh {
    mesh::post(center, CAP_RADIUS_FRACTION * r, z0, z1)
}

/// A rollover's wire loop at `position` (m): a round wire arching along
/// `y` over the switch, [`ROLLOVER_HEIGHT_MM`] high.
pub(crate) fn rollover_loop(position: [f64; 3]) -> Mesh {
    let half = ROLLOVER_HALF_LENGTH_MM * 1.0e-3;
    let crown = ROLLOVER_HEIGHT_MM * 1.0e-3;
    let mut centre = Vec::with_capacity(ROLLOVER_SAMPLES);
    let mut frames = Vec::with_capacity(ROLLOVER_SAMPLES);
    for k in 0..ROLLOVER_SAMPLES {
        let s = 2.0 * k as f64 / (ROLLOVER_SAMPLES - 1) as f64 - 1.0;
        let (y, z) = (s * half, crown * (1.0 - s * s));
        centre.push([
            position[0] as f32,
            (position[1] + y) as f32,
            (position[2] + z) as f32,
        ]);
        // Tangent (0, half, −2 crown s) per unit s; v = tangent × x.
        let (ty, tz) = (half, -2.0 * crown * s);
        let len = libm::hypot(ty, tz);
        let v = [0.0, (tz / len) as f32, (-ty / len) as f32];
        frames.push(([1.0, 0.0, 0.0], v));
    }
    mesh::tube(&centre, &frames, ROLLOVER_WIRE_MM * 1.0e-3, SECTION_SIDES)
}

/// The geometry of a `[[flippers]]` entry as a [`FlipperConfig`]: pivot,
/// normal, angles, shape, collision layer and zipper axis as written;
/// ids, torques and staging are placeholders the visual never reads.
pub(crate) fn flipper_config(def: &FlipperDef) -> FlipperConfig {
    FlipperConfig {
        id: FlipperId(0),
        coil: CoilId(0),
        eos_switch: SwitchId(0),
        collision_layer: def.collision_layer,
        base_position_mm: def.base_position,
        surface_normal: def.surface_normal,
        rest_angle_deg: def.rest_angle_deg,
        sweep_angle_deg: def.sweep_angle_deg,
        eos_angle_fraction: def.eos_angle_fraction,
        shape: FlipperShape::from(def.shape),
        inertia_kg_m2: 0.0,
        power_torque_nm: 0.0,
        hold_torque_nm: 0.0,
        return_spring_torque_nm: 0.0,
        stop_restitution: 0.0,
        rubber_restitution: 0.0,
        rubber_damping: 0.0,
        staging: FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
        zipper_slide_axis_mm: def.zipper_slide_axis,
        zipper_slide_speed_mm_s: 0.0,
    }
}
