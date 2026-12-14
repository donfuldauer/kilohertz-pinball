//! Edge tooling for pin_tablegen's extruded flippers. Reuse the three
//! moving meshes and their sampled outlines (including curved bats).
//! Work in the extrusion frame, before projection of stock finish UVs.
use super::{Point, VisualMesh, normalize, sub};

// Height as a fraction of the original strip, inset in mm. All cuts
// stay inside the original silhouette. No change to the rubber's broad
// striking face or the contacts between the three parts.
type Section = &'static [[f32; 2]];
const SHELL: Section = &[
    [0., 0.],
    [0.09, 0.25],
    [0.68, 0.25],
    [0.88, 0.57],
    [1., 1.28],
    [1., 2.27],
    [0.87, 2.68],
    [0.87, 3.09],
    [0.95, 3.58],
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
    [0., 0.],
    [0.988, 0.],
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
    // Reuse the kit quads as the first strip. Further strips share
    // vertices around each curve, but keep crisp normals across the lip.
    let top: Vec<_> = (0..n).map(|k| p[start + 4 * k + 3]).collect();
    let mut lower: Vec<_> = (0..n).map(|k| p[start + 4 * k]).collect();
    let mut row = Vec::with_capacity(n);
    let extra = (section.len() - 2) * n;
    m.positions.reserve(2 * extra);
    m.normals.reserve(2 * extra);
    m.indices.reserve(6 * extra);
    for (step, pair) in section.windows(2).enumerate() {
        let [t0, inset0] = pair[0];
        let [t, inset] = pair[1];
        row.clear();
        for (k, normal) in outward.iter().enumerate() {
            let bottom = m.positions[start + 4 * k];
            row.push(std::array::from_fn(|a| {
                top[k][a] + (1. - t) * (bottom[a] - top[k][a]) - inset * 0.001 * normal[a]
            }));
        }
        let dy = (t - t0) * h;
        let dr = (inset - inset0) * 0.001;
        let normal = |k: usize| normalize(std::array::from_fn(|a| outward[k][a] * dy + up[a] * dr));
        let base = m.positions.len() as u32;
        for k in 0..n {
            let j = (k + 1) % n;
            let u = normal(k);
            if step == 0 {
                let i = start + 4 * k;
                let v = normal(j);
                m.positions[i + 2] = row[j];
                m.positions[i + 3] = row[k];
                m.normals[i..i + 4].copy_from_slice(&[u, v, v, u]);
            } else {
                let (a, b) = (base + 2 * k as u32, base + 2 * j as u32);
                m.positions.extend([lower[k], row[k]]);
                m.normals.extend([u, u]);
                m.indices.extend([a, b, b + 1, a, b + 1, a + 1]);
            }
        }
        std::mem::swap(&mut row, &mut lower);
    }
    if cap < len {
        m.positions[cap..cap + n].copy_from_slice(&lower);
        let centres = if strip == 1 { (len - cap) / 2 - n } else { 1 };
        let dz = 1. - section[section.len() - 1][0];
        for p in &mut m.positions[cap + n..cap + n + centres] {
            *p = std::array::from_fn(|a| p[a] - dz * rise[a]);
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
                    if suffix == "#rubber" {
                        // The uncompressed part of the band still reaches
                        // every sampled edge at ball-centre height.
                        for (k, quad) in before.chunks_exact(4).enumerate() {
                            let p = m.positions[before.len() + k * 2 + 1];
                            assert_eq!(
                                m.positions[m.positions.len() - before.len() / 2 + k * 2 + 1],
                                quad[3]
                            );
                            let axis = normalize(sub(quad[3], quad[0]));
                            let d = super::super::cross(sub(p, quad[0]), axis);
                            assert!(dot(d, d) < 1e-12);
                        }
                    }
                }
            }
        }
    }
}
