//! Moulded trim on the reference mechanisms. The original printed
//! covers, moving rubber, skirts, rings and lamps remain in place.
//! Batch the trim in the existing six finishes at table load.
use super::*;
use pin_core::schema::table::MechKind;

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
            self.rod(BLACK, 5., point(u, v, 39.5), point(u, v, 40.8));
            self.rod(
                if i == 0 { AMBER } else { LENS },
                3.5,
                point(u, v, 40.9),
                point(u, v, 42.3),
            );
        }
        for u in [-39., 39.] {
            let [a, b] = p(u, -19.);
            self.rod(BLACK, 6.5, [a, b, 39.1], [a, b, 40.7]);
            self.stud(a, b, 40.8);
        }
        // A fine rolled edge with exposed rubber below. It moves only
        // with the fixed cover, independent of the active kicker.
        self.rod(STEEL, 1.6, point(-47., -9., 39.4), point(47., -9., 39.4));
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
