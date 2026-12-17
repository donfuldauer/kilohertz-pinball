//! Sky Deck's slotted landing rail and the slide behind it. Distances
//! are in millimetres along the stroke (u), along the face (v) and up.
use super::{
    BLACK, IDENTITY, IVORY, Kit, PAINT, PartKind, Point, STEEL, TableManifest, VisualMesh,
};
use pin_core::schema::table::{MechKind, SplineKind};
use std::f32::consts::FRAC_1_SQRT_2 as C;

fn xyz(u: f32, v: f32, z: f32) -> Point {
    [137.3 + (u + v) * C, 989.7 + (v - u) * C, z]
}

fn plate(lo: f32, hi: f32, radius: f32) -> [[f32; 2]; 4] {
    [(lo, -radius), (hi, -radius), (hi, radius), (lo, radius)].map(|(u, v)| {
        let [x, y, _] = xyz(u, v, 0.);
        [x, y]
    })
}

// A replacement blade, rail, material or drive has its own clearances.
// Require the actual geometry as well as the scenery opt-in.
pub(super) fn fitted(table: &TableManifest) -> bool {
    table.mechs.iter().any(|m| {
        m.id == "bridge_blade"
            && m.kind == MechKind::Kickback
            && m.layer == Some(1)
            && m.position == Some([137.3, 989.7, 78.])
            && m.angle_deg == Some(315.)
            && m.length == Some(28.)
            && m.height == Some(12.)
            && m.thickness == Some(12.)
            && m.stroke == Some(36.)
    }) && [("landing_left", 65., 12.), ("landing_crown", 91., 9.)]
        .into_iter()
        .all(|(rail, z, h)| {
            table.splines.iter().any(|s| {
                s.id == rail
                    && s.layer == 1
                    && s.kind == SplineKind::Guide
                    && s.points
                        == [
                            [155., 905., z],
                            [157., 925., z],
                            [157., 950., z],
                            [157., 975., z],
                            [157., 1000., z],
                        ]
            }) && table.parts.iter().any(|p| {
                p.kind == PartKind::LaneGuide
                    && p.bind.as_deref().and_then(|b| b.strip_prefix("splines:")) == Some(rail)
                    && p.overrides.as_ref().and_then(|o| o.height) == Some(h)
            })
        })
        && !table
            .materials
            .iter()
            .any(|m| matches!(m.id.as_str(), "steel" | "plastic_black" | "chrome"))
}

fn bare(m: &VisualMesh) -> bool {
    m.model == IDENTITY
        && m.base_color_image.is_none()
        && m.emissive_image.is_none()
        && m.lamp.is_none()
        && m.uvs.is_empty()
        && m.double_sided
        && !m.transparent
}

fn near(p: Point, mm: Point) -> bool {
    (0..3).all(|i| (1000. * p[i] - mm[i]).abs() < 0.002)
}

// The generated ribbon is the running face, including every knot. A
// rolled back can span several consecutive panels when the chord stays
// within 0.08 mm of the original at the same y. Both lines are piecewise
// linear, so bounding the internal vertices bounds the whole span.
fn chord_end(points: &[Point]) -> usize {
    let a = points[0];
    for (j, b) in points.iter().enumerate().skip(2) {
        let dy = b[1] - a[1];
        if !points[1..j].iter().all(|p| {
            let t = (p[1] - a[1]) / dy;
            let delta = |i: usize| a[i] + t * (b[i] - a[i]) - p[i];
            let (dx, dz) = (delta(0), delta(2));
            dx * dx + dz * dz <= 0.08 * 0.08
        }) {
            return j - 1;
        }
    }
    points.len() - 1
}

impl Kit {
    /// Flush ferrule at the far end of the concealed lift. A solid
    /// backing here would hide the main-deck plunge through the acrylic.
    pub(super) fn outlet(&mut self, table: &TableManifest) {
        if !table.mechs.iter().any(|m| {
            m.id == "vuk"
                && m.kind == MechKind::Vuk
                && m.layer == Some(0)
                && m.position == Some([257., 692., 0.])
                && m.exit_layer == Some(1)
                && m.exit_offset == Some([193., 268., 80.])
        }) || !table.splines.iter().any(|s| {
            s.id == "deck_rail_right"
                && s.kind == SplineKind::Guide
                && s.layer == 1
                && s.points == [[465., 1040., 65.], [465., 950., 65.], [465., 860., 65.]]
        }) {
            return;
        }
        // Inscribed radius clears the 13.5 mm ball and 3 mm of
        // lateral scatter. Keep even the rolled edge below the surface.
        let ring = |i: usize| {
            let (s, c) = (std::f32::consts::TAU / 24. * i as f32).sin_cos();
            [(16.7, 63.7), (16.7, 64.1), (17.25, 64.8), (17.5, 64.5)]
                .map(|(r, z)| [450. + r * c, 960. + r * s, z])
        };
        let mut a = ring(0);
        for i in 1..=24 {
            let b = ring(i % 24);
            for (k, material) in [BLACK, STEEL, STEEL].into_iter().enumerate() {
                self.face(material, &[a[k], a[k + 1], b[k + 1], b[k]]);
            }
            a = b;
        }
    }

    pub(super) fn slide(&mut self, table: &TableManifest, meshes: &mut [VisualMesh]) {
        if !fitted(table) {
            return;
        }
        let Some(base) = meshes.iter().position(|m| {
            m.name == "visual:mech:bridge_blade#base"
                && bare(m)
                && m.positions.len() == 4
                && m.indices == [0, 1, 2, 0, 2, 3]
                && m.positions
                    .iter()
                    .zip(plate(-9., 45., 17.))
                    .all(|(&p, [x, y])| near(p, [x, y, 78.1]))
        }) else {
            return;
        };
        let Some(arm) = meshes.iter_mut().find(|m| {
            m.name == "mech:bridge_blade.arm"
                && bare(m)
                && m.positions.len() == 24
                && m.indices.len() == 36
                && m.positions.iter().all(|&p| {
                    plate(-6., 0., 14.)
                        .iter()
                        .any(|&[x, y]| near(p, [x, y, 78.]) || near(p, [x, y, 90.]))
                })
        }) else {
            return;
        };
        // The shaft slides in the sleeve. Append to the existing arm's
        // draw and slot so recoil and spring return need no second clock.
        let mut moving = Kit::new([0.; 3]);
        moving.prism::<10>(STEEL, 2.8, xyz(-49., 0., 84.), xyz(-5.9, 0., 84.));
        let shaft = &moving.parts[STEEL];
        let first = arm.positions.len() as u32;
        arm.positions.extend_from_slice(&shaft.positions);
        arm.normals.extend_from_slice(&shaft.normals);
        arm.indices.extend(shaft.indices.iter().map(|i| first + i));

        // The generic kicker has a flush footprint at its base. Here
        // the actuator sits 13 mm above the acrylic. Bed its base on the
        // carrier, entirely behind the rail, out of the running lane.
        let sheet = plate(-51., 10., 12.);
        for (p, [x, y]) in meshes[base].positions.iter_mut().zip(sheet) {
            *p = [x * 0.001, y * 0.001, 0.0651];
        }
        self.slab(STEEL, 62., 3., &sheet);
        for u in [-45., -13.] {
            self.slab(PAINT, 65., 17., &plate(u - 3., u + 3., 7.));
            for v in [-9.5, 9.5] {
                let [_, head] = self.tube::<6>(STEEL, 1.7, xyz(u, v, 65.), xyz(u, v, 66.5));
                self.face(STEEL, &head);
            }
        }
        // One sleeve with painted bands between the bushings. Only the
        // two ends and the proud collars have a visible axial face.
        self.prism::<12>(BLACK, 7.5, xyz(-50., 0., 84.), xyz(-8., 0., 84.));
        for u in [-47., -12.] {
            self.prism::<12>(STEEL, 8.4, xyz(u - 1.4, 0., 84.), xyz(u + 1.4, 0., 84.));
        }
        for (lo, hi, finish) in [
            (-45.6, -39.4, PAINT),
            (-39.4, -36.6, IVORY),
            (-36.6, -20.4, PAINT),
            (-20.4, -17.6, IVORY),
            (-17.6, -13.4, PAINT),
        ] {
            self.tube::<12>(finish, 8., xyz(lo, 0., 84.), xyz(hi, 0., 84.));
        }

        for name in [
            "landing_left",
            "landing_crown",
            "ramp_return_left",
            "ramp_return_right",
        ] {
            if let Some(m) = meshes
                .iter()
                .find(|m| m.name.strip_prefix("visual:") == Some(name))
            {
                self.return_rail(
                    m,
                    if name.ends_with("right") { 1. } else { -1. },
                    name.starts_with("ramp_return_"),
                );
            }
        }

        // Secure both strips to the landing flange on opposite sides
        // of the opening. Keep the fasteners away from the moving face.
        for (x, y) in [(155.3, 934.), (154.8, 998.)] {
            self.block(STEEL, [x, y, 63.], [4.8, 4., 37.]);
            let [_, seat] = self.tube::<8>(BLACK, 1.8, [x, y, 100.], [x, y, 100.5]);
            self.face(BLACK, &seat);
            let [_, head] = self.tube::<6>(STEEL, 1.3, [x, y, 100.5], [x, y, 101.2]);
            self.face(STEEL, &head);
        }
    }

    // Roll the non-contact side of each thin pressed rail. The original
    // ribbon remains the exact running face. Read the generated vertices
    // so the rolled edges and brackets follow the spline between knots.
    fn return_rail(&mut self, m: &VisualMesh, side: f32, braces: bool) {
        if m.model != IDENTITY
            || m.material.base_color != [0.7, 0.74, 0.81, 1.]
            || m.transparent
            || !m.double_sided
            || m.lamp.is_some()
            || m.emissive_image.is_some()
            || m.positions.is_empty()
            || m.positions.len() > 256
            || !m.positions.len().is_multiple_of(4)
        {
            return;
        }
        let height = 1000. * (m.positions[3][2] - m.positions[0][2]);
        let h = if braces { 1.99..=4.01 } else { 8.99..=12.01 };
        let x = if side < 0. {
            0.154..=0.159
        } else {
            0.194..=0.195
        };
        // Only press the stock vertical ribbon. A replacement mesh may
        // share its name and material without having a rollable edge.
        if !h.contains(&height)
            || !m.positions.chunks_exact(4).all(|q| {
                let upright = |a: Point, b: Point| {
                    x.contains(&a[0])
                        && (0.629..=1.001).contains(&a[1])
                        && (0.045..=0.107).contains(&a[2])
                        && near(b, [1000. * a[0], 1000. * a[1], 1000. * a[2] + height])
                };
                q[1][1] > q[0][1] && upright(q[0], q[3]) && upright(q[1], q[2])
            })
        {
            return;
        }
        // At most 64 faces (the bound on m.positions above). Do not
        // span a break or a corner between two disjoint strips.
        let mm = |p: Point| p.map(|v| v * 1000.);
        let mut points = [[0.; 3]; 65];
        points[0] = mm(m.positions[3]);
        for (i, q) in m.positions.chunks_exact(4).enumerate() {
            if !near(q[3], points[i]) || q[2][1] * 1000. - points[i][1] < 0.01 {
                return;
            }
            points[i + 1] = mm(q[2]);
        }
        let radius = if braces { 0.5 * height } else { 2. };
        let mut section = [[0.; 2]; 5];
        for (j, pair) in section.iter_mut().enumerate() {
            let (s, c) = (j as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            *pair = [s * side, c];
        }
        let at = |[x, y, z]: Point, [u, v]: [f32; 2]| [x + radius * u, y, z + radius * (v - 1.)];
        let mut span = &points[..=m.positions.len() / 4];
        while span.len() > 1 {
            let end = chord_end(span);
            let (a, b) = (span[0], span[end]);
            span = &span[end..];
            let dy = b[1] - a[1];
            let normal = |[u, v]: [f32; 2]| {
                super::normalize([u, -(u * (b[0] - a[0]) + v * (b[2] - a[2])) / dy, v])
            };
            for pair in section.windows(2) {
                let (s, t) = if side < 0. {
                    (pair[0], pair[1])
                } else {
                    (pair[1], pair[0])
                };
                self.face(STEEL, &[at(a, s), at(b, s), at(b, t), at(a, t)]);
                let n = &mut self.parts[STEEL].normals;
                let last = n.len() - 4;
                n[last..].copy_from_slice(&[normal(s), normal(s), normal(t), normal(t)]);
            }
            if braces {
                // Each stay reaches down past the top of the side sheet
                // below. The gap reaches 24.1 mm at y=736.
                for y in [631., 680., 730., 780., 830., 880., 904.] {
                    if (a[1]..b[1]).contains(&y) {
                        let f = (y - a[1]) / dy;
                        let x = a[0] + (b[0] - a[0]) * f + side;
                        let z = a[2] + (b[2] - a[2]) * f;
                        let [foot, _] =
                            self.tube::<5>(STEEL, 1., [x, y, z - 28.], [x, y, z - radius]);
                        self.face(STEEL, &foot);
                    }
                }
            }
        }
    }
}
