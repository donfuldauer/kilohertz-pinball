//! Pressed cap channels and entrance hardware for the enclosed right ramp.
//! The older open ramp uses its own supports. Dimensions in millimetres.
use super::{AMBER, BLACK, IVORY, Kit, LENS, PAINT, PartKind, STEEL, TableManifest};
use pin_core::schema::table::SplineKind;

// Anchor each support directly under a knot, including on the steeper
// last climb. Together with the folded lip these span the complete wire.
const WIRE: [[f32; 3]; 8] = [
    [445., 595., -6.],
    [445., 650., 0.],
    [445., 705., 5.],
    [445., 760., 12.],
    [445., 815., 21.],
    [445., 850., 27.5],
    [445., 880., 31.5],
    [445., 905., 31.8],
];

pub(super) fn fitted(table: &TableManifest) -> bool {
    table
        .part_styles
        .iter()
        .any(|s| s.kind == PartKind::Wall && s.id == "apex_ramp_wall" && s.height == Some(65.))
        && ["walls[9]", "walls[10]", "walls[11]"]
            .into_iter()
            .all(|wall| {
                table.parts.iter().any(|p| {
                    p.kind == PartKind::Wall
                        && p.bind.as_deref() == Some(wall)
                        && p.style.as_deref() == Some("apex_ramp_wall")
                        && p.overrides.is_none()
                })
            })
        && table.splines.iter().any(|s| {
            s.id == "ramp_entry_arch"
                && s.kind == SplineKind::Guide
                && s.layer == 0
                && s.points == [[425., 594.5, 31.], [445., 594.5, 31.], [465., 594.5, 31.]]
        })
        && super::stock_wire(table, 2, &WIRE)
}

impl Kit {
    pub(super) fn enclosure(&mut self) {
        self.threshold([445., 560.]);
        self.wire_slots([445., 650.]);
        for side in [-1., 1.] {
            // Weld the outer half of each wire to the wall below
            // the running surface, at actual spline control points.
            for &[x, y, z] in &WIRE[2..7] {
                let brace = |d| [x + side * d, y, z - 2.2];
                self.rod(STEEL, 1.2, brace(6.5), brace(20.));
            }
            // The enclosure itself carries the trim. Keep the lane
            // between the caps open, including over the clear covers.
            let x = 445. + side * 20.;
            self.block(BLACK, [x, 742., 64.8], [5., 394., 1.2]);
            let edge = x + side * 1.5;
            self.rod(STEEL, 1.35, [edge, 545., 66.], [edge, 939., 66.]);
            for j in 0..6 {
                let y = 553. + j as f32 * 64.;
                self.block(PAINT, [x - side, y + 20., 66.], [2.5, 39., 0.7]);
                self.block(LENS, [x - side, y + 50., 66.], [2.5, 14., 0.7]);
            }
            for y in [550., 594.5, 700., 800., 936.] {
                self.rod(STEEL, 3.2, [x, y, 65.], [x, y, 68.]);
                self.rod(BLACK, 1.4, [x, y, 68.], [x, y, 68.4]);
            }
        }
        // Mark both edges of the aperture on the face of the arch.
        // Its 31 mm underside passes a rolling 27 mm ball.
        self.block(BLACK, [445., 594.5, 31.], [40., 0.8, 35.]);
        for x in [429., 461.] {
            self.block(AMBER, [x, 594., 33.], [2.6, 0.4, 30.]);
        }
        self.rod(STEEL, 1.2, [425., 594., 32.3], [465., 594., 32.3]);
        // Opaque enamel on a single folded sheet. Only draw the light
        // squares, so neighbouring black squares have no internal faces.
        self.block(BLACK, [445., 594.5, 65.8], [35., 5., 0.6]);
        for row in 0..3 {
            for i in (row % 2..6).step_by(2) {
                let x = 430. + i as f32 * 5.;
                let z = 50. + row as f32 * 5.;
                self.face(
                    IVORY,
                    &[
                        [x, 593.9, z],
                        [x + 5., 593.9, z],
                        [x + 5., 593.9, z + 5.],
                        [x, 593.9, z + 5.],
                    ],
                );
            }
        }
        for x in [435., 445., 455.] {
            self.face(
                IVORY,
                &[
                    [x, 592., 66.55],
                    [x + 5., 592., 66.55],
                    [x + 5., 597., 66.55],
                    [x, 597., 66.55],
                ],
            );
        }
    }
}
