//! The centre return is a continuation of the folded card trays. The
//! underside clears the ball until its centre crosses a trough switch.
use super::{BLACK, Kit, Model, STEEL};

impl Kit {
    /// On Circuit the two 62 mm detectors reach y=77 mm. Follow their
    /// shoulders, with a setback under the closing zipper tips. Keep the
    /// transverse chrome band and painted louvres on the existing apron.
    pub(super) fn centre_return(&mut self, model: Model) {
        let (edge, throat) = if model == Model::Circuit {
            (94., 82.)
        } else {
            (75., 68.)
        };
        for side in [-1., 1.] {
            let x = 257. + 61. * side;
            let mut section = [[257., 2.], [x, 2.], [x, edge], [257., throat]];
            if side < 0. {
                section.reverse();
            }
            self.slab(BLACK, 35., 5., &section);
            // Hem turned over the outer edge, below the surface of the
            // neighbouring card trays. Finish the mitre on the centre line.
            let mut hem = [
                [257., throat - 2., 40.15],
                [x, edge - 2., 40.15],
                [x, edge, 40.15],
                [257., throat, 40.15],
            ];
            if side < 0. {
                hem.reverse();
            }
            self.face(STEEL, &hem);
        }
    }

    /// On the stock 514 mm layouts without side scenery the two print
    /// holders are themselves the apron. Join their inner edges. Coordinates
    /// are relative to the 12 mm lockdown setback of the holders.
    pub(super) fn tray_return(&mut self) {
        self.block(BLACK, [242., 34., 34.], [130., 58., 5.]);
        self.block(STEEL, [242., 61., 39.], [130., 3., 1.5]);
        for y in [32., 39., 46.] {
            self.block(STEEL, [242., y, 39.], [62., 1.5, 0.8]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centre_return_covers_troughs_without_covering_bat_tips() {
        for (model, zones) in [
            (Model::Circuit, [(200., 15., 62.), (320., 15., 62.)]),
            (Model::Deck, [(117.5, -160., 216.), (352.5, -160., 216.)]),
            (Model::Lab, [(149., -208., 264.), (405., -202., 258.)]),
        ] {
            let mut kit = Kit::new([0.; 3]);
            kit.centre_return(model);
            let roof = &kit.parts[BLACK];
            assert!(
                roof.positions
                    .iter()
                    .all(|p| p[2] >= 0.0349 && p[1] <= 0.0941)
            );
            // A 27 mm ball can enter the trough at any point on the
            // switch circle. The top face must cover even its far edge.
            for x in 196..=318 {
                let x = x as f32;
                let mut back = 0_f32;
                for tri in roof.indices.chunks_exact(3) {
                    for i in 0..3 {
                        let a = roof.positions[tri[i] as usize];
                        let b = roof.positions[tri[(i + 1) % 3] as usize];
                        if (a[0] - b[0]).abs() < 0.001 {
                            continue;
                        }
                        let t = (x * 0.001 - a[0]) / (b[0] - a[0]);
                        if (-0.0001..=1.0001).contains(&t) {
                            back = back.max((a[1] + (b[1] - a[1]) * t) * 1000.);
                        }
                    }
                }
                for (cx, cy, r) in zones {
                    let d = (r + 13.5_f32).powi(2) - (cx - x).powi(2);
                    if d >= 0. {
                        assert!(back >= cy + d.sqrt(), "x={x}, back={back}");
                    }
                }
            }
        }
    }
}
