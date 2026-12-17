//! Edge tooling for pin_tablegen's extruded flippers. Reuse the three
//! moving meshes and their sampled outlines (including curved bats).
//! Work in the extrusion frame, before projection of stock finish UVs.
use super::{Point, VisualMesh, normalize, sub};

/// Stock drain dividers are authored to the pivot centre. Terminate their
/// visible webs clear of the moving rubber *before* forming the steel edge
/// and the under-card notch. Keep the rolling contact line unchanged.
///
/// For a rolling ball (R=13.5 mm) to touch the side of a rail through a
/// pivot (r=11), the contact must lie at least sqrt(r² + 2Rr) = 20.45 mm
/// down that rail. The curved right bat has r=9, giving 18 mm instead.
/// The Sky Deck inlane approaches the pivot from above and terminates
/// 2.07 mm inside its rubber. Only its last 3.5 mm need to be cut back.
pub(in super::super) fn relieve(m: &mut VisualMesh, t: &super::TableManifest, period: bool) {
    let [a, b, c, d] = m.positions.as_mut_slice() else {
        return;
    };
    if !m.name.starts_with("visual:walls[")
        || a[..2] != d[..2]
        || b[..2] != c[..2]
        || c[2] != d[2]
        || m.indices != [0, 1, 2, 0, 2, 3]
        || m.model != super::IDENTITY
    {
        return;
    }
    let motif = t.theme.as_ref().and_then(|t| t.motif.as_deref());
    let (side, cut) = match (t.meta.id.as_str(), motif, m.name.as_str()) {
        ("sky_deck", Some("dots"), "visual:walls[4]")
            if (b[0] - 0.368).abs() < 1e-6 && (b[1] - 0.1574).abs() < 1e-6 =>
        {
            (1, -0.0035)
        }
        ("greybox", None, "visual:walls[5]") => (0, 0.0204),
        ("apex_circuit", Some("circuit"), "visual:walls[5]")
        | ("feature_lab", Some("atomic"), "visual:walls[5]") => (0, 0.0204),
        ("apex_circuit", Some("circuit"), "visual:walls[6]")
        | ("feature_lab", Some("atomic"), "visual:walls[6]") => (1, 0.017),
        (_, _, "visual:walls[6]") if period => (0, 0.017),
        (_, _, "visual:walls[7]") if period => (1, 0.017),
        _ => return,
    };
    let Some(f) = t.flippers.get(side) else {
        return;
    };
    let [x, y, z] = f.base_position;
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    if y != 150. || z != 0. || a[2] != 0. || b[2] != 0. || dy >= -0.1 {
        return;
    }
    let k = cut / (dx * dx + dy * dy).sqrt();
    if cut < 0. {
        if x != 363. {
            return;
        }
        b[0] += k * dx;
        b[1] += k * dy;
        c[..2].copy_from_slice(&b[..2]);
    } else if (a[0] - x * 0.001).abs() < 1e-6 && (a[1] - 0.15).abs() < 1e-6 && b[1] <= 0.01001 {
        a[0] += k * dx;
        a[1] += k * dy;
        d[..2].copy_from_slice(&a[..2]);
        c[2] = c[2].min(0.032);
        d[2] = c[2];
    }
}

// Height as a fraction of the original strip, inset in mm. All cuts
// stay inside the original silhouette. No change to the rubber's broad
// striking face or the contacts between the three parts.
type Section = &'static [[f32; 2]];
// The body retains *all* original solver vertices. Cut two narrow
// channels into the top face, returning to the cap plane on both lands.
const SHELL: Section = &[
    [1., 0.],
    [0.93, 0.48],
    [0.93, 0.88],
    [1., 1.28],
    [1., 2.27],
    [0.87, 2.68],
    [0.87, 3.09],
    [1., 3.58],
];
const RUBBER: Section = &[
    [0., 0.],
    [0.035, 0.16],
    [0.11, 0.],
    [0.72, 0.],
    [0.745, 0.08],
    [0.77, 0.],
    [0.89, 0.],
    [0.965, 0.16],
    [1., 0.],
];
// Recessed washer, then the turned edge of the cross-head fastener.
// The head remains 0.2 mm proud at its original centre.
const STUD: Section = &[
    [1., 0.],
    [0.995, 0.2],
    [1., 0.33],
    [1., 0.64],
    [0.99, 0.81],
    [1., 1.12],
];

fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(in super::super) fn mould(m: &mut VisualMesh) {
    let Some(id) = m.name.strip_prefix("visual:flipper:") else {
        return;
    };
    let len = m.positions.len();
    if m.transparent || m.is_textured() || m.lamp.is_some() || len != m.normals.len() {
        return;
    }
    // pin_tablegen::parts::flipper emits four vertices per side quad,
    // then each cap's outline plus one fan centre (two for bananas).
    let (n, strip, per_edge, section) = match id.split_once('#') {
        None if matches!(len % 10, 2 | 4) => (len / 10, 1, 18, SHELL),
        Some((_, "rubber")) if len.is_multiple_of(4) => (len / 4, 0, 6, RUBBER),
        Some((_, "shaft")) if len % 5 == 1 => (len / 5, 0, 9, STUD),
        _ => return,
    };
    // Bound tessellation and leave non-kit meshes alone.
    if !(16..=128).contains(&n) || m.indices.len() != n * per_edge {
        return;
    }
    let start = strip * 4 * n;
    let cap = start + 4 * n;
    let base = start / 4 * 6;
    let p = &m.positions;
    let rise = sub(p[start + 3], p[start]);
    let up = normalize(rise);
    let h = dot(up, rise);
    let mut outward = Vec::with_capacity(n);
    for k in 0..n {
        let i = start + 4 * k;
        let j = start + 4 * ((k + 1) % n);
        let a = i as u32;
        if p[i + 1] != p[j]
            || p[i + 2] != p[j + 3]
            || m.indices[base + k * 6..base + k * 6 + 6] != [a, a + 1, a + 2, a, a + 2, a + 3]
            || (cap < len && p[cap + k] != p[i + 3])
            || dot(sub(p[i + 3], p[i]), up) < 0.001
        {
            return;
        }
        let prev = m.normals[start + 4 * ((k + n - 1) % n)];
        let next = m.normals[i];
        outward.push(normalize(std::array::from_fn(|a| prev[a] + next[a])));
    }
    // Reject a section too small for the tool: a parallel offset must
    // preserve the direction of every edge even at the narrow tip.
    let depth = section.iter().map(|s| s[1]).fold(0., f32::max) * 0.001;
    for k in 0..n {
        let edge = sub(p[start + 4 * k + 1], p[start + 4 * k]);
        let bend = sub(outward[(k + 1) % n], outward[k]);
        if dot(edge, edge) <= 1.1 * depth * dot(edge, bend) {
            return;
        }
    }
    let tyre = cap == len;
    // Tool the plastic and stud from the outside of the original top
    // fan inwards. The rubber wraps the side instead, starting and
    // ending on its existing quad vertices. Retain every source vertex.
    // At each crease use two coincident rows with distinct normals.
    let extra = 2 * n * (section.len() - 1 - usize::from(tyre));
    if !tyre {
        let inner = len + extra - n;
        for index in &mut m.indices[base + 6 * n..] {
            let i = *index as usize;
            if (cap..cap + n).contains(&i) {
                *index = (inner + i - cap) as u32;
            }
        }
    }
    m.positions.reserve(extra);
    m.normals.reserve(extra);
    m.indices.reserve(3 * extra);
    let mut lower = cap;
    for (step, pair) in section.windows(2).enumerate() {
        let [t0, r0] = pair[0];
        let [t, r] = pair[1];
        let upper = m.positions.len();
        let first = tyre && step == 0;
        let last = tyre && step + 2 == section.len();
        let normal = |k: usize| {
            normalize(std::array::from_fn(|i| {
                outward[k][i] * (t - t0) * h + up[i] * (r - r0) * 0.001
            }))
        };
        for (k, direction) in outward.iter().enumerate() {
            let j = (k + 1) % n;
            let (u, v) = (normal(k), normal(j));
            let (a, b) = if first {
                m.normals[4 * k] = u;
                m.normals[4 * k + 1] = v;
                (4 * k, 4 * k + 1)
            } else {
                m.normals[lower + k] = u;
                (lower + k, lower + j)
            };
            let (c, d) = if last {
                m.normals[4 * k + 2] = v;
                m.normals[4 * k + 3] = u;
                (4 * k + 2, 4 * k + 3)
            } else {
                let top = m.positions[start + 4 * k + 3];
                m.positions.push(std::array::from_fn(|i| {
                    top[i] + (t - 1.) * rise[i] - 0.001 * r * direction[i]
                }));
                m.normals.push(u);
                (upper + j, upper + k)
            };
            let quad = [a, b, c, a, c, d].map(|v| v as u32);
            if first {
                m.indices[k * 6..k * 6 + 6].copy_from_slice(&quad);
            } else {
                m.indices.extend(quad);
            }
        }
        if !last {
            m.positions.extend_from_within(upper..upper + n);
            m.normals.resize(m.positions.len(), up);
            lower = upper + n;
        }
    }
    // The last row belongs to the inner cap fan, with a separate normal
    // from the groove. Crown the screw more strongly than the moulded
    // plastic. The end of a moving bat now carries the reflection with it.
    if !tyre {
        let bevel = if strip == 1 { 0.10 } else { 0.55 };
        for (normal, edge) in m.normals[lower..].iter_mut().zip(outward) {
            *normal = normalize(std::array::from_fn(|i| up[i] + bevel * edge[i]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::{CabinetInput, FlipperConfig, FlipperId, FlipperShape, FlipperStagingMode};
    use pin_tablegen::parts::flipper_visual;

    #[test]
    fn moulds_keep_winding_and_contact_through_stroke() {
        let mut cfg = FlipperConfig {
            id: FlipperId(0),
            coil: pin_core::CoilId(1),
            eos_switch: pin_core::SwitchId(2),
            collision_layer: 0,
            base_position_mm: [414., 922., 77.],
            surface_normal: [0.0, 0.6, 0.8],
            rest_angle_deg: 0.0,
            sweep_angle_deg: 50.0,
            eos_angle_fraction: 0.9,
            shape: pin_core::FlipperShape::StraightCapsule {
                length_mm: 80.0,
                base_radius_mm: 10.0,
                tip_radius_mm: 6.0,
            },
            inertia_kg_m2: 1.0e-4,
            power_torque_nm: 1.2,
            hold_torque_nm: 0.15,
            return_spring_torque_nm: 0.03,
            stop_restitution: 0.15,
            rubber_restitution: 0.65,
            rubber_damping: 0.35,
            staging: FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
            zipper_slide_axis_mm: None,
            zipper_slide_speed_mm_s: 0.0,
        };
        for shape in [
            cfg.shape,
            FlipperShape::StraightCapsule {
                length_mm: 49.,
                base_radius_mm: 9.,
                tip_radius_mm: 5.,
            },
            FlipperShape::CurvedBanana {
                length_mm: 60.,
                arc_radius_mm: 60.,
                arc_sweep_deg: 60.,
                tube_radius_mm: 7.,
            },
        ] {
            cfg.shape = shape;
            for angle in [-28., -3., 22., 208., 183., 158.] {
                let f = flipper_visual(&cfg, angle, 0.).unwrap();
                for (suffix, source) in [("", f.bat), ("#rubber", f.rubber), ("#shaft", f.shaft)] {
                    let mut m = super::super::Kit::new([0.; 3])
                        .parts
                        .into_iter()
                        .next()
                        .unwrap();
                    m.name = format!("visual:flipper:test{suffix}");
                    m.positions = source.positions;
                    m.normals = source.normals;
                    m.indices = source.indices;
                    let before = m.positions.clone();
                    m.uvs = vec![[0., 0.]; m.positions.len()];
                    m.base_color_image = Some(0);
                    mould(&mut m);
                    assert_eq!(m.positions, before);
                    m.base_color_image = None;
                    m.uvs.clear();
                    mould(&mut m);
                    assert!(m.positions.len() > before.len(), "{suffix}");
                    assert_eq!(m.normals.len(), m.positions.len());
                    for tri in m.indices.chunks_exact(3) {
                        let [a, b, c] = [0, 1, 2].map(|k| m.positions[tri[k] as usize]);
                        let normal = super::super::cross(sub(b, a), sub(c, a));
                        for &i in tri {
                            assert!(
                                dot(normal, m.normals[i as usize]) > 0.,
                                "{suffix} {angle} {tri:?}"
                            );
                        }
                    }
                    {
                        assert_eq!(&m.positions[..before.len()], before);
                        let mut drawn = vec![false; m.positions.len()];
                        for &index in &m.indices {
                            drawn[index as usize] = true;
                        }
                        assert!(drawn.into_iter().all(|v| v));
                    }
                    if suffix == "#rubber" {
                        // The uncompressed part of the band still reaches
                        // every sampled edge at ball-centre height.
                        for (k, quad) in before.chunks_exact(4).enumerate() {
                            let axis = normalize(sub(quad[3], quad[0]));
                            let n = before.len() / 4;
                            for row in [2, 4] {
                                let p = m.positions[before.len() + n * row + k];
                                let d = super::super::cross(sub(p, quad[0]), axis);
                                assert!(dot(d, d) < 1e-12);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod clearance;
