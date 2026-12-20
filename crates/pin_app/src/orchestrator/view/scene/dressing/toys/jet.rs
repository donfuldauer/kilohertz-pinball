//! Sky Deck's cantilever-mounted miniature and runway hardware.
//! All dimensions are millimetres in the static scenery batches.
use super::*;

impl Kit {
    pub(in super::super) fn jet(&mut self) {
        self.bracket(87., 864., 58.);
        self.prism::<8>(STEEL, 6., [87., 864., 54.], [87., 864., 61.]);
        self.airframe();
        self.bridge();
    }

    fn airframe(&mut self) {
        // Each station gives distance up-table, semi-beam and vertical radius.
        self.loft(
            IVORY,
            87.,
            68.,
            &[
                [792., 0.6, 0.6],
                [802., 5., 4.],
                [823., 10., 8.],
                [850., 12., 11.],
                [871., 11., 10.],
                [901., 6., 6.],
                [913., 3., 3.],
            ],
        );
        self.face(IVORY, &Self::ring(87., 68., 792., 0.6));
        let mut tail = Self::ring(87., 68., 913., 3.);
        tail.reverse();
        self.face(IVORY, &tail);
        // Bubble canopy on its raised spine. Split the blue reflection at the
        // transverse hoop rather than painting a highlight on the fuselage.
        self.loft(
            BLACK,
            87.,
            75.,
            &[
                [814., 1., 1.],
                [824., 6.8, 7.5],
                [835., 7.8, 10.],
                [847., 7.1, 9.],
                [863., 1., 1.],
            ],
        );
        self.loft(STEEL, 87., 75., &[[831., 8., 10.1], [832.5, 8., 10.1]]);
        // A tapered painted dorsal spine follows the upper fuselage.
        for (y1, y2, z1, z2, w1, w2) in [
            (850., 871., 79., 78., 3., 4.),
            (871., 901., 78., 74., 4., 2.),
            (901., 913., 74., 71., 2., 1.),
        ] {
            for s in [-1., 1.] {
                self.face(
                    PAINT,
                    &[
                        [87., y1, z1 + 0.3],
                        [87. + w1 * s, y1, z1 - 0.15 * w1],
                        [87. + w2 * s, y2, z2 - 0.15 * w2],
                        [87., y2, z2 + 0.3],
                    ],
                );
            }
        }
        for s in [-1., 1.] {
            let x = |d: f32| 87. + s * d;
            // Reflection strips hug the canopy's faceted shell.
            for (y, z, w, v, h, d) in [
                (820., 80., 4.4, 824., 82.5, 6.8),
                (824., 82.5, 6.8, 831., 84.1, 7.4),
                (833., 84.6, 7.6, 835., 85., 7.8),
                (835., 85., 7.8, 847., 84., 7.1),
                (847., 84., 7.1, 855., 80., 4.),
            ] {
                let glint = |y: f32, z: f32, w: f32, u: f32| {
                    [x(u * w), y, z + 0.22 - u * (z - 75.) * 0.268]
                };
                self.face(
                    LENS,
                    &[
                        glint(y, z, w, 0.12),
                        glint(y, z, w, 0.49),
                        glint(v, h, d, 0.49),
                        glint(v, h, d, 0.12),
                    ],
                );
            }
            // A rolled leading edge, anti-glare stripe and outer aileron.
            let root = [x(7.), 834., 67.];
            let tip = [x(58.), 870., 72.];
            let section = |[x, y, z]: Point, length: f32| {
                [
                    (0., 0.),
                    (0.05, 1.4),
                    (0.14, 2.6),
                    (0.33, 2.8),
                    (0.71, 1.8),
                    (0.74, 1.7),
                    (1., 0.4),
                    (1., -0.7),
                    (0.25, -2.),
                ]
                .map(|(t, h)| [x, y + t * length, z + h])
            };
            let a = section(root, 56.);
            let b = section(tip, 23.);
            for (i, c) in [
                STEEL, IVORY, PAINT, IVORY, STEEL, IVORY, STEEL, IVORY, IVORY,
            ]
            .into_iter()
            .enumerate()
            {
                let j = (i + 1) % a.len();
                let mut panel = [a[i], b[i], b[j], a[j]];
                if s < 0. {
                    panel.reverse();
                }
                self.face(c, &panel);
            }
            self.rod(PAINT, 2.7, [x(58.), 870., 72.], [x(58.), 893., 72.]);
            self.rod(
                if s < 0. { AMBER } else { LENS },
                2.2,
                [x(58.), 868., 72.],
                [x(58.), 870., 72.],
            );

            // Recessed intake, nacelle, and stepped exhaust nozzle.
            let axis = x(16.);
            self.loft(STEEL, axis, 66., &[[842., 8., 8.], [846., 9., 9.]]);
            self.loft(PAINT, axis, 66., &[[846., 9., 9.], [855., 9., 9.]]);
            self.loft(
                IVORY,
                axis,
                66.,
                &[[855., 9., 9.], [869., 9., 9.], [887., 8., 8.]],
            );
            self.loft(STEEL, axis, 66., &[[887., 8., 8.], [906., 6.3, 6.3]]);
            self.loft(BLACK, axis, 66., &[[906., 6.3, 6.3], [914., 5.4, 5.4]]);
            let mut exhaust = Self::ring(axis, 66., 914., 5.4);
            exhaust.reverse();
            self.face(BLACK, &exhaust);
            self.intake(axis);

            // Canted tailplanes and swept vertical fins on the engine fairings.
            let mut tail = [[x(3.), 891.], [x(33.), 913.], [x(33.), 921.], [x(3.), 911.]];
            if s < 0. {
                tail.reverse();
            }
            self.slab(IVORY, 69., 2., &tail);
            for d in [15., 17.] {
                self.face(
                    PAINT,
                    &[
                        [x(d), 875., 73.],
                        [x(d + 6.), 906., 95.],
                        [x(d + 6.), 915., 95.],
                        [x(d), 909., 70.],
                    ],
                );
            }
            self.face(
                IVORY,
                &[
                    [x(15.), 875., 73.],
                    [x(17.), 875., 73.],
                    [x(23.), 906., 95.],
                    [x(21.), 906., 95.],
                ],
            );
            self.face(
                PAINT,
                &[
                    [x(15.), 909., 70.],
                    [x(21.), 915., 95.],
                    [x(23.), 915., 95.],
                    [x(17.), 909., 70.],
                ],
            );
            self.face(
                AMBER,
                &[
                    [x(21.), 906., 95.],
                    [x(23.), 906., 95.],
                    [x(23.), 915., 95.],
                    [x(21.), 915., 95.],
                ],
            );
        }
    }

    fn ring(x: f32, z: f32, y: f32, r: f32) -> [Point; 12] {
        std::array::from_fn(|i| {
            let (s, t) = (i as f32 * std::f32::consts::TAU / 12.).sin_cos();
            [x + r * t, y, z + r * s]
        })
    }

    fn intake(&mut self, x: f32) {
        let lip = Self::ring(x, 66., 842., 8.);
        let throat = Self::ring(x, 66., 844., 6.6);
        let hub = Self::ring(x, 66., 844., 2.4);
        self.face(BLACK, &throat);
        for i in 0..12 {
            let j = (i + 1) % 12;
            self.face(STEEL, &[lip[i], lip[j], throat[j], throat[i]]);
            self.face(STEEL, &[hub[i], hub[j], [x, 841., 66.]]);
        }
    }

    // Rings in the XZ plane with shared, slope-corrected normals. Adjacent
    // stations are strictly increasing in y. Leave internal joint faces open.
    fn loft(&mut self, c: usize, x: f32, z: f32, sections: &[Point]) {
        const N: u32 = 12;
        let mesh = &mut self.parts[c];

        let start = mesh.positions.len() as u32;
        for (i, &[y, w, h]) in sections.iter().enumerate() {
            let [dy, dw, dh] = sub(
                sections[(i + 1).min(sections.len() - 1)],
                sections[i.saturating_sub(1)],
            );
            for j in 0..N {
                let (s, t) = (j as f32 * std::f32::consts::TAU / N as f32).sin_cos();
                let p = [x + w * t, y, z + h * s];

                mesh.positions.push(p.map(|v| v * 0.001));
                mesh.normals.push(normalize([
                    t / w,
                    -(dw * t * t / w + dh * s * s / h) / dy,
                    s / h,
                ]));
                if i > 0 {
                    let a = start + (i as u32 - 1) * N + j;
                    let b = start + (i as u32 - 1) * N + (j + 1) % N;
                    mesh.indices.extend([a, a + N, b, b, a + N, b + N]);
                }
            }
        }
    }

    // Printed runway marks are single layers of ink, not raised obstacles.
    pub(super) fn ink(&mut self, c: usize, x: f32, y: f32, z: f32, w: f32, d: f32) {
        let (w, d) = (w * 0.5, d * 0.5);
        self.face(
            c,
            &[
                [x - w, y - d, z],
                [x + w, y - d, z],
                [x + w, y + d, z],
                [x - w, y + d, z],
            ],
        );
    }

    // Machined shoulder and collars, adjoining faces omitted.
    pub(super) fn pillar(&mut self, y: f32) {
        let ring = |r: f32, z: f32| -> [Point; 10] {
            std::array::from_fn(|i| {
                let (s, c) = (i as f32 * std::f32::consts::TAU / 10.).sin_cos();
                [466. + r * c, y + r * s, z]
            })
        };
        let mut a = ring(10., 0.2);
        for (r, z, finish) in [
            (10., 2., BLACK),
            (8., 5., STEEL),
            (5., 9., PAINT),
            (5., 37., STEEL),
            (6., 52., PAINT),
            (8., 55., STEEL),
            (8., 63., STEEL),
        ] {
            let b = ring(r, z);
            for i in 0..10 {
                let j = (i + 1) % 10;
                self.face(finish, &[a[i], a[j], b[j], b[i]]);
            }
            a = b;
        }
        self.face(STEEL, &a);
    }

    pub(super) fn socket(&mut self, x: f32, y: f32, z: f32) {
        let ring = |r: f32, d: f32| -> [Point; 12] {
            std::array::from_fn(|i| {
                let (s, c) = (i as f32 * std::f32::consts::TAU / 12.).sin_cos();
                [x + r * c, y + r * s, z + d]
            })
        };
        self.face(BLACK, &ring(4.7, 0.12));
        let base = ring(4., 0.);
        let head = ring(3., 0.92);
        for i in 0..12 {
            let j = (i + 1) % 12;
            self.face(STEEL, &[base[i], base[j], head[j], head[i]]);
        }
        self.face(STEEL, &head);
        let hex = ring(1.6, 1.);
        self.face(BLACK, &[hex[0], hex[2], hex[4], hex[6], hex[8], hex[10]]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_deck_airframe_clears_orbit_and_wireform() {
        let mut model = Kit::new([1.; 3]);
        model.airframe();
        // The lower loop needs 27 mm and the deck's left guide is
        // x=155 mm. Allow at least 5 mm of visible air to that guide.
        for mesh in &model.parts {
            for &[x, _, z] in &mesh.positions {
                assert!(x < 0.150 && (0.055..0.100).contains(&z));
            }
            for t in mesh.indices.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| mesh.positions[i as usize]);
                let n = cross(sub(b, a), sub(c, a));
                assert!(
                    n.iter().any(|v| v.abs() > 1e-9),
                    "degenerate airframe triangle"
                );
            }
        }
    }
}
