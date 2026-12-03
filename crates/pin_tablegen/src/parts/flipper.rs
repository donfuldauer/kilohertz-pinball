//! The flipper kit: bat, rubber and shaft meshes at the exact
//! [`FlipperShape`] of the solver (REQ-VIS-001, REQ-VIS-002).
//!
//! The geometry is built in the solver's bat frame (origin at the pivot,
//! `x` along the bat, `z` the rotation axis, `y = z × x`) from the same
//! parameters the solver uses, then carried into the playfield frame:
//!
//! * the **outline** is the bat's plan outline (tapered capsule, or the
//!   circular-arc tube of a banana), every vertex exactly on the physics
//!   surface, its chords within [`FACET_TOLERANCE_M`] of it;
//! * the **bat** is the outline extruded over the collider's height
//!   `[0, bat_height_m]` (30 mm), except a band around half height where
//!   the **rubber** is: a skin on the same outline over
//!   `[h/2 − section, h/2 + section]` (`section` from the `flipper_rubber`
//!   style), so bat and rubber together are the collider's outer surface;
//! * the **shaft** is a bushing on the pivot, `0.4 ×` the base (or tube)
//!   radius, from the mounting plane to [`SHAFT_PROUD_M`] above the bat's
//!   top face (inside the 0.5 mm agreement).
//!
//! The built-in `flipper_bat` style's `height` (22 mm) does not shorten
//! the visual: the collider is 30 mm tall, and what is drawn is what is hit
//! (DECISIONS.md "#104 — Flipper visual height follows the collider").

use super::{PartMesh, PartsError};
use crate::layout::mesh::{FACET_TOLERANCE_M, Mesh};
use glam::{DVec3, Vec3};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::PartLibrary;
use pin_core::{FlipperConfig, FlipperShape};
use pin_physics::flipper::{BatPoint, BatShape, FlipperTuning, StraightCapsule, plane_axes};
use pin_physics::flipper_banana::CurvedBanana;
use std::sync::OnceLock;

/// How far the shaft's top stands proud of the bat's top face, m.
pub const SHAFT_PROUD_M: f64 = 2.0e-4;
/// Shaft radius as a fraction of the base (or tube) radius.
const SHAFT_RADIUS_FRACTION: f64 = 0.4;
/// Fewest segments of one outline arc.
const MIN_ARC_SEGMENTS: usize = 16;
/// Most segments of one outline arc.
const MAX_ARC_SEGMENTS: usize = 1024;
/// Rubber section when no style gives one, mm (the built-in style's).
const DEFAULT_RUBBER_SECTION_MM: f32 = 4.8;

/// The visual of one flipper (see [`flipper_visual`]).
#[derive(Clone, Debug, PartialEq)]
pub struct FlipperVisual {
    /// The bat body (library material of the `flipper_bat` style).
    pub bat: PartMesh,
    /// The rubber band on the outer edge (material of the `flipper_rubber`
    /// style).
    pub rubber: PartMesh,
    /// Pivot shaft / bushing.
    pub shaft: PartMesh,
    /// Closed outline of the OUTER surface of bat + rubber in the mounting
    /// plane, playfield frame, mm (3-D points on the plane through the
    /// pivot with normal `surface_normal`), counter-clockwise about
    /// `surface_normal`; at least 32 vertices for a straight capsule and at
    /// least 48 for a banana.
    pub silhouette_mm: Vec<[f32; 3]>,
}

/// Materials and rubber section of a flipper's visual.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FlipperStyle {
    /// Library id of the bat body.
    pub bat_material: String,
    /// Library id of the rubber.
    pub rubber_material: String,
    /// Library id of the shaft.
    pub shaft_material: String,
    /// Rubber section, mm.
    pub rubber_section_mm: f32,
}

impl FlipperStyle {
    /// The built-in `flipper_bat` and `flipper_rubber` styles.
    pub(crate) fn builtin() -> FlipperStyle {
        static STYLE: OnceLock<FlipperStyle> = OnceLock::new();
        STYLE
            .get_or_init(|| {
                let lib = PartLibrary::builtin().ok();
                let field = |style: &str| {
                    lib.as_ref()
                        .and_then(|l| l.resolve_style(style).ok())
                        .map(|s| s.fields)
                        .unwrap_or_default()
                };
                let bat = field("flipper_bat");
                let rubber = field("flipper_rubber");
                FlipperStyle {
                    bat_material: bat.material.unwrap_or_else(|| "plastic_white".into()),
                    rubber_material: rubber.material.unwrap_or_else(|| "rubber_black".into()),
                    shaft_material: "chrome".into(),
                    rubber_section_mm: rubber.section.unwrap_or(DEFAULT_RUBBER_SECTION_MM),
                }
            })
            .clone()
    }
}

/// The solver's bat height (m): `FlipperTuning::default().bat_height_m`.
pub(crate) fn bat_height_m() -> f32 {
    static H: OnceLock<f32> = OnceLock::new();
    *H.get_or_init(|| FlipperTuning::default().bat_height_m)
}

/// The physics bat of a flipper.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Bat {
    /// Tapered capsule.
    Straight(StraightCapsule),
    /// Circular-arc tube.
    Banana(CurvedBanana),
}

impl Bat {
    /// The solver's closest-point query in the bat frame (m).
    pub(crate) fn closest_point(&self, local: Vec3) -> BatPoint {
        match self {
            Bat::Straight(b) => b.closest_point(local),
            Bat::Banana(b) => b.closest_point(local),
        }
    }

    /// Largest distance of the surface from the pivot axis, m.
    #[cfg(test)]
    pub(crate) fn reach(&self) -> f32 {
        match self {
            Bat::Straight(b) => b.reach(),
            Bat::Banana(b) => b.reach(),
        }
    }
}

/// The bat frame at one pose, in metres (f64).
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct BatFrame {
    /// Pivot, m.
    pub pivot: DVec3,
    /// Along the bat.
    pub x: DVec3,
    /// `z × x`.
    pub y: DVec3,
    /// Rotation axis (mounting-plane normal).
    pub z: DVec3,
}

impl BatFrame {
    /// Bat frame → playfield, m.
    pub(crate) fn world(self, p: [f64; 3]) -> DVec3 {
        self.pivot + self.x * p[0] + self.y * p[1] + self.z * p[2]
    }

    /// Playfield → bat frame, m.
    pub(crate) fn local(self, w: DVec3) -> DVec3 {
        let d = w - self.pivot;
        DVec3::new(d.dot(self.x), d.dot(self.y), d.dot(self.z))
    }
}

/// A plan profile in the bat frame (m): the outline, counter-clockwise
/// about `+z`, plus extra interior points, triangulated (counter-clockwise
/// triangles over `outline ++ extra`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Profile {
    /// Outline, counter-clockwise, every vertex on the shape's boundary.
    pub outline: Vec<[f64; 2]>,
    /// Interior points used by the triangulation.
    pub extra: Vec<[f64; 2]>,
    /// Counter-clockwise triangles.
    pub tris: Vec<[u32; 3]>,
}

impl Profile {
    fn point(&self, i: u32) -> [f64; 2] {
        let i = i as usize;
        if i < self.outline.len() {
            self.outline[i]
        } else {
            self.extra[i - self.outline.len()]
        }
    }

    /// Mirrors `y` (keeps the outline counter-clockwise and the
    /// triangles' winding).
    fn mirrored(&self) -> Profile {
        let n = self.outline.len();
        let flip = |p: &[f64; 2]| [p[0], -p[1]];
        // Reversing the outline keeps it counter-clockwise after the flip.
        let outline: Vec<[f64; 2]> = self.outline.iter().rev().map(flip).collect();
        let remap = |i: u32| -> u32 {
            let i = i as usize;
            if i < n { (n - 1 - i) as u32 } else { i as u32 }
        };
        Profile {
            outline,
            extra: self.extra.iter().map(flip).collect(),
            tris: self
                .tris
                .iter()
                .map(|t| [remap(t[0]), remap(t[2]), remap(t[1])])
                .collect(),
        }
    }
}

/// Segments of an arc of radius `r` (m) spanning `span` radians whose
/// chords stay within [`FACET_TOLERANCE_M`] of it; even, at least
/// [`MIN_ARC_SEGMENTS`].
fn arc_segments(r: f64, span: f64) -> usize {
    let c = 1.0 - FACET_TOLERANCE_M / r;
    let step = if c.is_finite() && c > -1.0 && c < 1.0 {
        2.0 * libm::acos(c)
    } else {
        span
    };
    let n = (span / step).ceil();
    let n = if n.is_finite() && n > 0.0 {
        n as usize
    } else {
        MIN_ARC_SEGMENTS
    };
    n.clamp(MIN_ARC_SEGMENTS, MAX_ARC_SEGMENTS)
        .next_multiple_of(2)
}

fn polar(c: [f64; 2], r: f64, a: f64) -> [f64; 2] {
    [c[0] + r * libm::cos(a), c[1] + r * libm::sin(a)]
}

/// The tapered capsule (m): base circle `rb` on the pivot, tip circle `rt`
/// at `(length, 0)`, joined by the outer tangents. Convex, so it is fanned
/// from `(length / 2, 0)`.
pub(crate) fn capsule_profile(length: f64, rb: f64, rt: f64) -> Profile {
    let s = (rb - rt) / length;
    let c = libm::sqrt(max_f64(1.0 - s * s, 0.0));
    // Angle of the upper side's outward normal.
    let beta = libm::atan2(c, s);
    let tip = [length, 0.0];
    let nt = arc_segments(rt, 2.0 * beta);
    let nb = arc_segments(rb, core::f64::consts::TAU - 2.0 * beta);
    let mut outline = Vec::with_capacity(nt + nb + 2);
    for k in 0..=nt {
        outline.push(polar(tip, rt, -beta + 2.0 * beta * k as f64 / nt as f64));
    }
    let back = core::f64::consts::TAU - 2.0 * beta;
    for k in 0..=nb {
        outline.push(polar([0.0, 0.0], rb, beta + back * k as f64 / nb as f64));
    }
    let n = outline.len() as u32;
    let tris = (0..n).map(|k| [n, k, (k + 1) % n]).collect();
    Profile {
        outline,
        extra: vec![[0.5 * length, 0.0]],
        tris,
    }
}

/// The banana tube (m) curling toward `+y` (centre of curvature
/// `(0, r)`): chord `length`, centre-line radius `r`, tube radius `t`. A
/// strip of quads between the convex and concave faces plus a fan on each
/// end cap.
pub(crate) fn banana_profile(length: f64, r: f64, t: f64) -> Profile {
    let half = libm::asin(min_f64(0.5 * length / r, 1.0));
    let phi = 2.0 * half;
    let centre = |a: f64| {
        let s = libm::sin(0.5 * a);
        [r * libm::sin(a), 2.0 * r * s * s]
    };
    let tip = centre(phi);
    let nf = arc_segments(r + t, phi);
    let nc = arc_segments(t, core::f64::consts::PI);
    let mut outline = Vec::with_capacity(2 * (nf + nc));
    // Convex face, pivot to tip.
    for k in 0..=nf {
        let a = phi * k as f64 / nf as f64;
        let p = centre(a);
        outline.push([p[0] + t * libm::sin(a), p[1] - t * libm::cos(a)]);
    }
    // Tip cap interior.
    let cap0 = phi - core::f64::consts::FRAC_PI_2;
    for j in 1..nc {
        outline.push(polar(
            tip,
            t,
            cap0 + core::f64::consts::PI * j as f64 / nc as f64,
        ));
    }
    // Concave face, tip to pivot.
    for k in (0..=nf).rev() {
        let a = phi * k as f64 / nf as f64;
        let p = centre(a);
        outline.push([p[0] - t * libm::sin(a), p[1] + t * libm::cos(a)]);
    }
    // Pivot cap interior.
    for j in 1..nc {
        outline.push(polar(
            [0.0, 0.0],
            t,
            core::f64::consts::FRAC_PI_2 + core::f64::consts::PI * j as f64 / nc as f64,
        ));
    }
    let n = outline.len() as u32;
    let (nf, nc) = (nf as u32, nc as u32);
    let convex = |k: u32| k;
    let tip_first = nf + 1;
    let concave = |k: u32| tip_first + (nc - 1) + (nf - k);
    let pivot_first = tip_first + (nc - 1) + nf + 1;
    let (tip_centre, pivot_centre) = (n, n + 1);
    let mut tris = Vec::new();
    for k in 0..nf {
        tris.push([convex(k), convex(k + 1), concave(k + 1)]);
        tris.push([convex(k), concave(k + 1), concave(k)]);
    }
    // Tip fan: convex(nf), tip cap, concave(nf).
    let mut ring: Vec<u32> = vec![convex(nf)];
    ring.extend(tip_first..tip_first + nc - 1);
    ring.push(concave(nf));
    for w in ring.windows(2) {
        tris.push([tip_centre, w[0], w[1]]);
    }
    // Pivot fan: concave(0), pivot cap, convex(0).
    let mut ring: Vec<u32> = vec![concave(0)];
    ring.extend(pivot_first..pivot_first + nc - 1);
    ring.push(convex(0));
    for w in ring.windows(2) {
        tris.push([pivot_centre, w[0], w[1]]);
    }
    Profile {
        outline,
        extra: vec![tip, [0.0, 0.0]],
        tris,
    }
}

/// A regular polygon of `n` sides inscribed in a circle of radius `r`
/// about the origin, fanned from its centre.
fn circle_profile(r: f64) -> Profile {
    let n = arc_segments(r, core::f64::consts::TAU);
    let outline: Vec<[f64; 2]> = (0..n)
        .map(|k| polar([0.0, 0.0], r, core::f64::consts::TAU * k as f64 / n as f64))
        .collect();
    let m = n as u32;
    Profile {
        outline,
        extra: vec![[0.0, 0.0]],
        tris: (0..m).map(|k| [m, k, (k + 1) % m]).collect(),
    }
}

fn bad(field: &str, message: impl Into<String>) -> PartsError {
    PartsError::InvalidFlipper {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn finite(field: &str, v: f32) -> Result<f64, PartsError> {
    if v.is_finite() {
        Ok(f64::from(v))
    } else {
        Err(bad(field, format!("is not a finite number ({v})")))
    }
}

/// Everything about one flipper at one pose: its physics bat, the bat
/// frame, its outer profile and the bat height (m).
#[derive(Clone, Debug)]
pub(crate) struct Pose {
    /// The solver's bat.
    pub bat: Bat,
    /// The bat frame.
    pub frame: BatFrame,
    /// The outer profile in the bat frame.
    pub profile: Profile,
    /// Bat height, m.
    pub height: f64,
    /// Base (straight) or tube (banana) radius, m.
    pub base_radius: f64,
}

/// The pose of `config` at bat angle `angle_deg` with the zipper slid
/// `slide_mm` (see [`flipper_visual`]).
pub(crate) fn pose(
    config: &FlipperConfig,
    angle_deg: f32,
    slide_mm: f32,
) -> Result<Pose, PartsError> {
    let height = bat_height_m();
    let (bat, profile, base_radius) = match config.shape {
        FlipperShape::StraightCapsule {
            length_mm,
            base_radius_mm,
            tip_radius_mm,
        } => {
            let l = finite("shape.length_mm", length_mm)? * 1.0e-3;
            let rb = finite("shape.base_radius_mm", base_radius_mm)? * 1.0e-3;
            let rt = finite("shape.tip_radius_mm", tip_radius_mm)? * 1.0e-3;
            let capsule = StraightCapsule::new(l as f32, rb as f32, rt as f32, 0.0, height)
                .ok_or_else(|| {
                    bad(
                        "shape",
                        format!(
                            "is not a valid straight capsule (length {length_mm} mm, base radius \
                             {base_radius_mm} mm, tip radius {tip_radius_mm} mm)"
                        ),
                    )
                })?;
            // The profile from the solver's own (f32) numbers.
            let (l, rb, rt) = (
                f64::from(capsule.length()),
                f64::from(capsule.base_radius()),
                f64::from(capsule.tip_radius()),
            );
            (Bat::Straight(capsule), capsule_profile(l, rb, rt), rb)
        }
        FlipperShape::CurvedBanana { .. } => {
            let banana = CurvedBanana::from_config(config, height)
                .map_err(|e| bad("shape", e.to_string()))?;
            let p = banana_profile(
                f64::from(banana.length()),
                f64::from(banana.arc_radius()),
                f64::from(banana.tube_radius()),
            );
            let p = if banana.concave_side().sign() < 0.0 {
                p.mirrored()
            } else {
                p
            };
            (Bat::Banana(banana), p, f64::from(banana.tube_radius()))
        }
    };
    let n = Vec3::from_array(config.surface_normal);
    if !n.is_finite() {
        return Err(bad("surface_normal", "is not finite"));
    }
    let n = n
        .try_normalize()
        .ok_or_else(|| bad("surface_normal", "has no direction"))?;
    let (zero, quarter) = plane_axes(n);
    let a = finite("bat_angle_deg", angle_deg)?.to_radians();
    let d = zero.as_dvec3() * libm::cos(a) + quarter.as_dvec3() * libm::sin(a);
    let z = n.as_dvec3();
    let slide = finite("slide_mm", slide_mm)?;
    let axis = match config.zipper_slide_axis_mm {
        Some(v) => {
            let v = DVec3::from_array(v.map(f64::from));
            if !v.is_finite() {
                return Err(bad("zipper_slide_axis_mm", "is not finite"));
            }
            v
        }
        None => DVec3::ZERO,
    };
    let travel = axis.length();
    if slide < 0.0 || slide > travel * (1.0 + 1.0e-6) + 1.0e-9 {
        return Err(bad(
            "slide_mm",
            format!("{slide_mm} is outside 0 ..= {travel} (the zipper travel)"),
        ));
    }
    let offset = if travel > 0.0 {
        axis * (slide / travel)
    } else {
        DVec3::ZERO
    };
    let base = DVec3::from_array(config.base_position_mm.map(f64::from));
    if !base.is_finite() {
        return Err(bad("base_position_mm", "is not finite"));
    }
    let frame = BatFrame {
        pivot: (base + offset) * 1.0e-3,
        x: d,
        y: z.cross(d),
        z,
    };
    Ok(Pose {
        bat,
        frame,
        profile,
        height: f64::from(height),
        base_radius,
    })
}

fn f32s(p: DVec3) -> [f32; 3] {
    [p.x as f32, p.y as f32, p.z as f32]
}

/// Side wall of `profile` from `z0` to `z1` (bat frame, m), outward.
fn side(mesh: &mut Mesh, profile: &Profile, frame: &BatFrame, z0: f64, z1: f64) {
    let n = profile.outline.len();
    for k in 0..n {
        let (a, b) = (profile.outline[k], profile.outline[(k + 1) % n]);
        let w = |p: [f64; 2], z: f64| f32s(frame.world([p[0], p[1], z]));
        mesh.quad(w(a, z0), w(b, z0), w(b, z1), w(a, z1));
    }
}

/// Flat cap of `profile` at `z` (bat frame, m), facing `+z` when `up`.
fn cap(mesh: &mut Mesh, profile: &Profile, frame: &BatFrame, z: f64, up: bool) {
    let normal = f32s(if up { frame.z } else { -frame.z });
    let base = mesh.positions.len() as u32;
    let count = (profile.outline.len() + profile.extra.len()) as u32;
    for i in 0..count {
        let p = profile.point(i);
        mesh.vertex(f32s(frame.world([p[0], p[1], z])), normal);
    }
    for t in &profile.tris {
        let t = if up { *t } else { [t[0], t[2], t[1]] };
        mesh.indices.extend(t.iter().map(|k| base + k));
    }
}

fn part_mesh(mesh: Mesh, material: &str) -> PartMesh {
    PartMesh {
        positions: mesh.positions,
        normals: mesh.normals,
        indices: mesh.indices,
        material: material.to_owned(),
    }
}

/// The rubber band `(z0, z1)` (m) on a bat `height` tall: `section` either
/// side of half height, kept inside `[0.1, 0.9] × height`.
pub(crate) fn rubber_band(height: f64, section_mm: f32) -> (f64, f64) {
    let s = if section_mm.is_finite() && section_mm > 0.0 {
        f64::from(section_mm) * 1.0e-3
    } else {
        f64::from(DEFAULT_RUBBER_SECTION_MM) * 1.0e-3
    };
    let mid = 0.5 * height;
    (
        max_f64(mid - s, 0.1 * height),
        min_f64(mid + s, 0.9 * height),
    )
}

/// [`flipper_visual`] with explicit materials and rubber section.
pub(crate) fn flipper_visual_styled(
    config: &FlipperConfig,
    bat_angle_deg: f32,
    slide_mm: f32,
    style: &FlipperStyle,
) -> Result<FlipperVisual, PartsError> {
    let p = pose(config, bat_angle_deg, slide_mm)?;
    let (h, frame, profile) = (p.height, &p.frame, &p.profile);
    let (r0, r1) = rubber_band(h, style.rubber_section_mm);
    let mut bat = Mesh::default();
    side(&mut bat, profile, frame, 0.0, r0);
    side(&mut bat, profile, frame, r1, h);
    cap(&mut bat, profile, frame, h, true);
    cap(&mut bat, profile, frame, 0.0, false);
    let mut rubber = Mesh::default();
    side(&mut rubber, profile, frame, r0, r1);
    let shaft_profile = circle_profile(SHAFT_RADIUS_FRACTION * p.base_radius);
    let mut shaft = Mesh::default();
    side(&mut shaft, &shaft_profile, frame, 0.0, h + SHAFT_PROUD_M);
    cap(&mut shaft, &shaft_profile, frame, h + SHAFT_PROUD_M, true);
    let silhouette_mm = profile
        .outline
        .iter()
        .map(|q| f32s(frame.world([q[0], q[1], 0.0]) * 1.0e3))
        .collect();
    Ok(FlipperVisual {
        bat: part_mesh(bat, &style.bat_material),
        rubber: part_mesh(rubber, &style.rubber_material),
        shaft: part_mesh(shaft, &style.shaft_material),
        silhouette_mm,
    })
}

/// Visual of one flipper at bat angle `bat_angle_deg` (the same frame as
/// `FlipperConfig::rest_angle_deg`, degrees) with the zipper base slid
/// `slide_mm` (`0.0 ..= |zipper_slide_axis_mm|`; pass `0.0` for a
/// non-zipper flipper) along the unit direction of `zipper_slide_axis_mm`.
/// Uses the built-in `flipper_bat` / `flipper_rubber` styles.
///
/// Frame (the solver's): `n = unit(surface_normal)`, `(zero, quarter) =
/// plane_axes(n)`, bat direction `d(a) = zero·cos a + quarter·sin a`; bat
/// frame origin at the pivot `base_position_mm + slide_mm ·
/// unit(zipper_slide_axis_mm)`, `x = d(a)`, `z = n`, `y = n × d(a)`. The
/// meshes are in metres in the playfield frame and lie on or inside the
/// physics bat (`StraightCapsule` / `CurvedBanana` at
/// `FlipperTuning::default().bat_height_m`), within 0.5 mm; see the
/// [module docs](self).
///
/// # Errors
/// [`PartsError::InvalidFlipper`] naming the field when the shape is not
/// one the solver builds, the normal is zero or not finite, the angle or
/// slide is not finite, or the slide is outside the zipper travel.
pub fn flipper_visual(
    config: &FlipperConfig,
    bat_angle_deg: f32,
    slide_mm: f32,
) -> Result<FlipperVisual, PartsError> {
    flipper_visual_styled(config, bat_angle_deg, slide_mm, &FlipperStyle::builtin())
}
