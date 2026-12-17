//! Pressed corner steel for the stock cabinet legs, assembled at scene
//! upload. Reuse the shaft, bracket and leveller draws for the three
//! finishes. All points are in metres in the cabinet frame.

use super::{CabinetGeometry, VisualMesh, cabinet, cross, normalize, sub};
use pin_core::schema::cabinet::{CrossSectionShape, Leg, LegMaterial};

type Point = [f32; 3];

pub(super) fn quad(mesh: &mut VisualMesh, p: [Point; 4]) {
    let start = mesh.positions.len() as u32;
    let n = normalize(cross(sub(p[1], p[0]), sub(p[3], p[0])));
    mesh.positions.extend(p);
    mesh.normals.extend([n; 4]);
    mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| start + i));
}

/// Turn a (height, radius) profile around z for feet or the outward y
/// axis for hardware. Round parts share the same normal across the seam.
/// Shoulder cuts retain two rings so a highlight stops at the crease.
pub(super) fn spindle(
    mesh: &mut VisualMesh,
    at: Point,
    facing: f32,
    profile: &[(f32, f32)],
    sides: usize,
) {
    let orient = |[x, y, z]: Point| {
        if facing == 0. {
            [x, y, z]
        } else {
            [x, facing * z, -facing * y]
        }
    };
    let point = |(h, r): (f32, f32), [s, c]: [f32; 2]| {
        let p = orient([r * c, r * s, h]);
        std::array::from_fn(|i| at[i] + p[i])
    };
    let directions: Vec<_> = (0..sides)
        .map(|i| {
            let (s, c) = (i as f32 * std::f32::consts::TAU / sides as f32).sin_cos();
            [s, c]
        })
        .collect();
    if sides <= 8 {
        // Hex fasteners need flat wrench faces.
        for p in profile.windows(2) {
            for i in 0..sides {
                let (a, b) = (directions[i], directions[(i + 1) % sides]);
                quad(
                    mesh,
                    [
                        point(p[0], a),
                        point(p[0], b),
                        point(p[1], b),
                        point(p[1], a),
                    ],
                );
            }
        }
        return;
    }
    let slope = |i: usize| {
        let (h, r) = profile[i];
        let (z, t) = profile[i + 1];
        normalize([z - h, r - t, 0.])
    };
    let mut last = None;
    for i in 0..profile.len() {
        let next = slope(i.min(profile.len() - 2));
        let prev = slope(i.saturating_sub(1));
        let sharp = prev[0] * next[0] + prev[1] * next[1] < 0.75;
        let mut ring = |[radial, axial, _]: Point| {
            let first = mesh.positions.len() as u32;
            for &[s, c] in &directions {
                mesh.positions.push(point(profile[i], [s, c]));
                mesh.normals.push(orient([radial * c, radial * s, axial]));
            }
            first
        };
        let base = ring(if sharp {
            prev
        } else {
            normalize([next[0] + prev[0], next[1] + prev[1], 0.])
        });
        if let Some(a) = last {
            for j in 0..sides as u32 {
                let k = (j + 1) % sides as u32;
                mesh.indices
                    .extend([a + j, a + k, base + k, a + j, base + k, base + j]);
            }
        }
        last = Some(if sharp { ring(next) } else { base });
    }
}

struct Corner {
    side: f32,
    end: f32,
    anchor: Point,
    floor: f32,
    ankle: f32,
    overlap: f32,
}

impl Corner {
    fn new(g: &CabinetGeometry, name: &str, leg: &Leg) -> Self {
        let side = if name.ends_with("left") { -1. } else { 1. };
        let end = if name.starts_with("front") { -1. } else { 1. };
        let x = side * g.body.width * 0.0005;
        let y = if end < 0. { 0. } else { g.body.length * 0.001 };
        let z = g.body_bottom_height_mm(f64::from(x) * 1000., f64::from(y) * 1000.) as f32 * 0.001;
        let floor = -cabinet::room_from_cabinet(g)[3][2];
        Self {
            side,
            end,
            anchor: [x, y, z],
            floor,
            ankle: floor + 0.044 + leg.leveler.extension * 0.001,
            overlap: g.body.leg_overlap * 0.0008,
        }
    }

    fn foot(&self) -> Point {
        [
            self.anchor[0] + self.side * 0.042,
            self.anchor[1] + self.end * 0.042,
            self.floor,
        ]
    }

    /// Folded angle with rolled edges, a raised stiffening rib and a
    /// bevel wrapping around the mitred corner. The upper part follows
    /// the case. Below it the web tapers and splays out to the leveler.
    fn steel(&self, m: &mut VisualMesh) {
        let [x, y, z] = self.anchor;
        let profile = [
            (-0.044, -0.003),
            (-0.044, 0.003),
            (-0.040, 0.007),
            (-0.034, 0.007),
            (-0.030, 0.004),
            (-0.013, 0.004),
            (-0.009, 0.007),
            (-0.002, 0.007),
            (0.007, -0.002),
            (0.007, -0.009),
            (0.004, -0.013),
            (0.004, -0.030),
            (0.007, -0.034),
            (0.007, -0.040),
            (0.003, -0.044),
            (-0.003, -0.044),
        ];
        let section = |height, width: f32, offset| {
            profile.map(|(u, v)| {
                [
                    x + self.side * (u * width + offset),
                    y + self.end * (v * width + offset),
                    height,
                ]
            })
        };
        let rings = [
            section(self.ankle, 0.72, 0.053),
            section(self.ankle + 0.012, 0.74, 0.053),
            section(z - 0.018, 1., 0.),
            section(z + self.overlap - 0.008, 1., 0.),
            section(z + self.overlap, 0.86, 0.),
        ];
        for pair in rings.windows(2) {
            for i in 0..profile.len() - 1 {
                let mut q = [pair[0][i], pair[1][i], pair[1][i + 1], pair[0][i + 1]];
                if self.side != self.end {
                    q.reverse();
                }
                quad(m, q);
            }
        }
        // Dark rubber isolator under the bright foot.
        spindle(
            m,
            self.foot(),
            0.,
            &[(0., 0.022), (0.003, 0.022), (0.005, 0.019)],
            16,
        );
    }

    fn bolts(&self, m: &mut VisualMesh) {
        let [x, y, z] = self.anchor;
        for h in [0.034, self.overlap - 0.029] {
            spindle(
                m,
                [x - self.side * 0.021, y, z + h],
                self.end,
                &[
                    (0.003, 0.012),
                    (0.006, 0.012),
                    (0.007, 0.010),
                    (0.0115, 0.007),
                    (0.014, 0.0001),
                ],
                20,
            );
        }
        let h = self.ankle - self.floor;
        spindle(
            m,
            self.foot(),
            0.,
            &[(h - 0.010, 0.011), (h - 0.008, 0.013), (h, 0.013)],
            6,
        );
    }

    fn leveler(&self, m: &mut VisualMesh) {
        // Hex jam nut against the rubber cup and rolled collars on the
        // exposed screw, below the zinc-plated levelling bracket.
        let foot = self.foot();
        spindle(
            m,
            foot,
            0.,
            &[
                (0.015, 0.009),
                (0.017, 0.011),
                (0.023, 0.011),
                (0.025, 0.009),
                (0.025, 0.006),
            ],
            6,
        );
        for i in 0..3 {
            let z = 0.026 + 0.0025 * i as f32;
            spindle(
                m,
                foot,
                0.,
                &[(z, 0.006), (z + 0.001, 0.007), (z + 0.002, 0.006)],
                12,
            );
        }

        let h = self.ankle - self.floor;
        spindle(
            m,
            self.foot(),
            0.,
            &[
                (0.004, 0.019),
                (0.009, 0.019),
                (0.014, 0.015),
                (0.016, 0.006),
                (h, 0.006),
                (h, 0.021),
                (h + 0.005, 0.021),
                (h + 0.007, 0.019),
                (h + 0.007, 0.0001),
            ],
            16,
        );
    }
}

pub(super) fn finish(m: &VisualMesh, g: &CabinetGeometry) -> Option<VisualMesh> {
    let node = m.name.strip_prefix("cabinet.leg.")?;
    let (name, part) = node.split_once('.').unwrap_or((node, "shaft"));
    let (_, leg) = g.legs.all().into_iter().find(|(id, _)| *id == name)?;
    // Leave customised dimensions, materials and imported meshes alone.
    if leg.section.shape != CrossSectionShape::Tapered
        || leg.material != LegMaterial::Steel
        || leg.section.top != 76.
        || leg.section.bottom != 57.
        || leg.corner_inset != [38., 38.]
        || leg.leveler.foot_diameter != 38.
        || g.body.leg_overlap < 150.
        || m.is_textured()
        || m.model != super::IDENTITY
    {
        return None;
    }
    let corner = Corner::new(g, name, leg);
    if corner.ankle + 0.1 > corner.anchor[2] {
        return None;
    }
    let mut out = m.clone();
    out.positions.clear();
    out.indices.clear();
    out.normals.clear();
    out.uvs.clear();
    let (base, metallic, roughness) = match part {
        "shaft" => {
            corner.steel(&mut out);
            out.double_sided = true;
            // The steel form may be powder coated, painted, brushed or
            // plated. Use the actual finish and tint of the GLB. Treating
            // dark paint as bare metal also tints away its reflections.
            if m.material.metallic < 0.5 {
                out.material.clearcoat = 0.50;
                out.material.clearcoat_roughness = 0.34;
            }
            (
                m.material.base_color,
                m.material.metallic,
                m.material.roughness,
            )
        }
        "bracket" => {
            corner.bolts(&mut out);
            ([0.72, 0.78, 0.85, 1.], 0.84, 0.23)
        }
        "leveler" => {
            corner.leveler(&mut out);
            ([0.39, 0.47, 0.58, 1.], 0.77, 0.33)
        }
        _ => return None,
    };
    out.material.base_color = base;
    out.material.metallic = metallic;
    out.material.roughness = roughness;
    Some(out)
}
