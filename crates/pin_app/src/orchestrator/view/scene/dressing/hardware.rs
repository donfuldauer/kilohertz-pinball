//! Moulded trim on the reference mechanisms. The original printed
//! covers, moving rubber, skirts, rings and lamps remain in place.
//! Batch the trim in the existing six finishes at table load.
use super::*;
use pin_core::schema::table::MechKind;

pub(super) const DECK_WIRE: [Point; 9] = [
    [175., 560., -6.],
    [175., 615., 0.],
    [175., 670., 8.],
    [175., 725., 20.],
    [175., 780., 36.],
    [175., 835., 51.],
    [175., 870., 61.],
    [175., 900., 66.3],
    [175., 925., 66.7],
];

impl Kit {
    pub(super) fn hardware(&mut self, table: &TableManifest) {
        // These named assemblies belong to the opted-in scenery layouts.
        // Read the pivots and orientations from the mechanisms themselves.
        for m in &table.mechs {
            let Some([x, y, 0.]) = m.position else {
                continue;
            };
            match (m.kind, m.id.as_str()) {
                (MechKind::Sling, "sling_left" | "sling_right") => {
                    if let Some(angle) = m.angle_deg {
                        self.sling(x, y, angle);
                    }
                }
                (MechKind::Bumper, "bumper_1" | "bumper_2" | "bumper_3") => {
                    self.turbine(x, y);
                }
                _ => {}
            }
        }
    }

    fn sling(&mut self, x: f32, y: f32, angle: f32) {
        // Local u runs down the band. Positive v faces the ball.
        let (s, c) = angle.to_radians().sin_cos();
        let hand = c.signum();
        let p = |u: f32, v: f32| [x + hand * s * u + c * v, y - hand * c * u + s * v];
        let point = |u: f32, v: f32, z: f32| {
            let [x, y] = p(u, v);
            [x, y, z]
        };
        let outline = |pts: &[[f32; 2]]| {
            let mut path: Vec<_> = pts.iter().map(|&[u, v]| p(u, v)).collect();
            if hand < 0. {
                path.reverse();
            }
            path
        };
        // A second fan-shaped plate under the printed blade. Leave the
        // kick edge exposed. The lowest face clears the 27 mm ball and
        // the 35 mm guide lip, including at the chamfered tail.
        let wing = [
            [-47., -30.],
            [-14., -46.],
            [13., -43.],
            [42., -22.],
            [42., -11.],
            [-47., -11.],
        ];
        self.slab(STEEL, 35.6, 0.8, &outline(&wing));
        self.slab(BLACK, 36.5, 1.9, &outline(&wing));
        let stripe = [
            [-43., -30.],
            [-13., -43.],
            [12., -40.],
            [30., -27.],
            [-43., -27.],
        ];
        self.slab(PAINT, 38.5, 0.9, &outline(&stripe));
        // Three inset light windows in a polished surround, aligned to
        // the table's printed diagonal stripes.
        for i in -1..=1 {
            let u = i as f32 * 10. - 6.;
            let v = if i == 0 { -36. } else { -34. };
            // The surround sits on the stripe, so only its upper rim is closed.
            let [_, top] = self.tube::<10>(BLACK, 5., point(u, v, 39.5), point(u, v, 40.8));
            self.face(BLACK, &top);
            self.rod(
                if i == 0 { AMBER } else { LENS },
                3.5,
                point(u, v, 40.9),
                point(u, v, 42.3),
            );
        }
        for u in [-38., 34.] {
            // Tie the elevated wing to the stationary 25.3 mm cover
            // below. The shoe slides under the cover. Each standoff
            // ends 0.2 mm short of the guide lip and the folded strap
            // clears its 35 mm crown before crossing to the screw.
            self.rod(STEEL, 2.3, point(u, -2., 25.3), point(u, -2., 35.6));
            self.slab(
                STEEL,
                35.3,
                1.3,
                &outline(&[[u - 3., -19.], [u + 3., -19.], [u + 3., 0.5], [u - 3., 0.5]]),
            );
            let [a, b] = p(u, -19.);
            let [_, top] = self.tube::<10>(BLACK, 6.5, [a, b, 38.4], [a, b, 40.7]);
            self.face(BLACK, &top);
            self.stud(a, b, 40.7);
        }
        // A fine rolled edge with exposed rubber below. It moves only
        // with the fixed cover, independent of the active kicker.
        self.rod(STEEL, 2.35, point(-47., -9., 39.4), point(47., -9., 39.4));
        self.slab(
            IVORY,
            38.4,
            1.,
            &outline(&[[-46., -16.], [41., -16.], [41., -11.], [-46., -11.]]),
        );
    }

    fn turbine(&mut self, x: f32, y: f32) {
        // The moving ring is 30 mm in radius. Keep this 29 mm stationary
        // bezel on top of the plastic cap, clear of the travel envelope.
        const N: usize = 24;
        let at = |i: usize, r: f32, z: f32| {
            let (s, c) = (i as f32 * std::f32::consts::TAU / N as f32).sin_cos();
            [x + r * c, y + r * s, z]
        };
        for i in 0..N {
            let j = i + 1;
            for (color, r0, z0, r1, z1) in [
                (STEEL, 29., 32.6, 27., 35.),
                (if i % 3 == 0 { BLACK } else { LENS }, 27., 35., 24., 36.5),
                (IVORY, 24., 36.5, 23., 32.6),
            ] {
                self.face(
                    color,
                    &[at(i, r0, z0), at(j, r0, z0), at(j, r1, z1), at(i, r1, z1)],
                );
            }
        }
        self.rod(STEEL, 6.5, [x, y, 32.5], [x, y, 36.]);
        self.rod(AMBER, 4.6, [x, y, 36.1], [x, y, 38.]);
    }
}

impl Kit {
    // Flush retaining lip around the generated lenses. The inside edge
    // lies outside the full extent of both the arrow and disc cutouts.
    // The emitter stays on the original switched insert, never its bezel.
    pub(super) fn ferrules(&mut self, meshes: &[VisualMesh]) {
        for m in meshes
            .iter()
            .filter(|m| {
                m.name.starts_with("inserts[")
                    && m.lamp.is_some()
                    && m.model == IDENTITY
                    && !m.is_textured()
                    && matches!(m.positions.len(), 7 | 48)
            })
            .take(8)
        {
            let mut lo = [f32::MAX; 2];
            let mut hi = [f32::MIN; 2];
            for p in &m.positions {
                for i in 0..2 {
                    lo[i] = lo[i].min(p[i] * 1000.);
                    hi[i] = hi[i].max(p[i] * 1000.);
                }
            }
            let x = (lo[0] + hi[0]) * 0.5;
            let y = (lo[1] + hi[1]) * 0.5;
            let r = (hi[1] - lo[1]) * 0.5 + 0.4;
            if !(8.0..12.0).contains(&r)
                || !(16.0..461.0).contains(&x)
                || !(251.0..1054.0).contains(&y)
                || m.positions.iter().any(|p| {
                    (p[2] - 0.0001).abs() > 1e-6 || (p[0] * 1000. - x).hypot(p[1] * 1000. - y) > r
                })
            {
                continue;
            }
            let point = |i: usize, outer: bool| {
                let (s, c) = (i as f32 * std::f32::consts::TAU / 16.).sin_cos();
                let d = if outer { r + 1.7 } else { r };
                [x + c * d, y + s * d, if outer { 0.13 } else { 0.65 }]
            };
            for i in 0..16 {
                self.face(
                    STEEL,
                    &[
                        point(i, false),
                        point(i, true),
                        point(i + 1, true),
                        point(i + 1, false),
                    ],
                );
            }
        }
    }
}

impl Kit {
    // At z = 0.1 mm the two 2.5 mm wires emerge between y = 605.2
    // and 625.9 mm. Press a shallow rolled lip into the entry plate
    // around each cutout. Leave the centre of the plate unobstructed.
    pub(super) fn wire_slots(&mut self, [centre, zero]: [f32; 2]) {
        for x in [centre - 6.5, centre + 6.5] {
            let rim = |a: f32, b: f32, z: f32| -> [Point; 12] {
                std::array::from_fn(|i| {
                    let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_6).sin_cos();
                    [x + a * c, zero + 0.5 + b * s, z]
                })
            };
            let slot = rim(1.9, 12.5, 0.15);
            let edge = rim(2.6, 13.5, 0.34);
            self.face(BLACK, &slot);
            for i in 0..12 {
                let j = (i + 1) % 12;
                self.face(STEEL, &[slot[i], edge[i], edge[j], slot[j]]);
            }
        }
    }

    // Spot-weld the elevated tracks to shallow, folded saddles. The
    // outer tabs land on the side guides. The 3.4 mm jog in the centre
    // clears the 1.7 mm of ball that hangs below the running lines.
    pub(super) fn saddles(&mut self) {
        let profile = [
            (-19.6, 1.1),
            (-6.5, 1.1),
            (-4., 3.4),
            (4., 3.4),
            (6.5, 1.1),
            (19.6, 1.1),
        ];
        for span in DECK_WIRE[3..].windows(3) {
            let [x, y, z] = span[1];
            let grade = (span[2][2] - span[0][2]) / (span[2][1] - span[0][1]);
            let fold = |(u, v): (f32, f32), d: f32, h: f32| [x + u, y + d, z - v + d * grade - h];
            for segment in profile.windows(2) {
                let (a, b) = (segment[0], segment[1]);
                self.face(
                    STEEL,
                    &[
                        fold(a, -3., 0.),
                        fold(b, -3., 0.),
                        fold(b, 3., 0.),
                        fold(a, 3., 0.),
                    ],
                );
                for d in [-3., 3.] {
                    let (a, b) = if d < 0. { (a, b) } else { (b, a) };
                    self.face(
                        STEEL,
                        &[
                            fold(a, d, 0.7),
                            fold(b, d, 0.7),
                            fold(b, d, 0.),
                            fold(a, d, 0.),
                        ],
                    );
                }
            }
        }
    }

    pub(super) fn threshold(&mut self, [centre, entry]: [f32; 2]) {
        // Two pressed channels and a flush leading rebate. The wires rise
        // out of this sheet; keep the intervening contact area clear.
        for x in [centre - 14., centre + 14.] {
            for (dx, w, c) in [(-1., 2., BLACK), (1., 0.8, IVORY)] {
                let a = x + dx;
                self.face(
                    c,
                    &[
                        [a, entry + 9., 0.2],
                        [a + w, entry + 9., 0.2],
                        [a + w, entry + 124., 0.2],
                        [a, entry + 124., 0.2],
                    ],
                );
            }
            for y in [entry + 4., entry + 128.] {
                let cap: [Point; 8] = std::array::from_fn(|i| {
                    let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                    [x + c * 2.4, y + s * 2.4, 0.23]
                });
                self.face(BLACK, &cap);
                self.face(
                    STEEL,
                    &[
                        [x - 1.8, y - 0.45, 0.25],
                        [x + 1.8, y - 0.45, 0.25],
                        [x + 1.8, y + 0.45, 0.25],
                        [x - 1.8, y + 0.45, 0.25],
                    ],
                );
            }
        }
        self.face(
            STEEL,
            &[
                [centre - 19.5, entry, 0.11],
                [centre + 19.5, entry, 0.11],
                [centre + 19.5, entry + 1.8, 0.24],
                [centre - 19.5, entry + 1.8, 0.24],
            ],
        );
    }
    pub(super) fn guard(&mut self) {
        // The closed loop shield is 100 mm high. Its sealed interior
        // carries an inset scriptless wing panel and two countersunk
        // fasteners. Stay inside the polygon clear of the orbit.
        let wing = [
            [74., 663.],
            [87., 716.],
            [91., 732.],
            [58., 749.],
            [61., 714.],
            [67., 678.],
        ];
        self.slab(BLACK, 96., 4., &wing);
        self.slab(STEEL, 100., 1., &wing);
        self.slab(
            PAINT,
            101.,
            1.,
            &[
                [74., 672.],
                [88., 730.],
                [61., 744.],
                [64., 714.],
                [69., 680.],
            ],
        );
        self.face(
            BLACK,
            &[[74., 684., 102.1], [85., 725., 102.1], [69., 734., 102.1]],
        );
        for (x, y) in [(75., 701.), (79., 722.)] {
            self.stud(x, y, 102.2);
        }
        for (a, b) in [
            ([73.54, 658.23], [111.5, 724.]),
            ([111.5, 724.], [55.70, 752.34]),
        ] {
            for (z, c, r) in [(35., STEEL, 1.6), (89., PAINT, 2.2), (98., STEEL, 2.)] {
                self.rod(c, r, [a[0], a[1], z], [b[0], b[1], z]);
            }
        }
    }
}
