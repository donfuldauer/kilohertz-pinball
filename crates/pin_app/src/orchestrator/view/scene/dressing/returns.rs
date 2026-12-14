//! Fixed, open-ended return housings on Feature Lab. The rolling floor,
//! sensors and ball lifetime are unchanged. The cover bolts to the guide
//! above each pickup rather than tracking the ball.
use super::{BLACK, IVORY, Kit, PAINT, STEEL, TableManifest};
use pin_core::schema::table::SwitchKind;

impl Kit {
    pub(super) fn lab_returns(&mut self, table: &TableManifest) {
        // Stock scenery opt-in alone doesn't guarantee these drains are
        // still present on an edited layout. Omit each moved assembly.
        let pickup = |id: &str, xy: [f32; 2], radius| {
            table.switches.iter().any(|s| {
                s.id == id
                    && s.kind == SwitchKind::Trough
                    && s.layer == 0
                    && s.position == Some([xy[0], xy[1], 0.])
                    && s.radius == Some(radius)
            })
        };
        if pickup("xl_trough", [90.3, 96.5], 45.) {
            self.xl_return();
        }
        if pickup("outlane_left", [19., 317.], 18.) {
            self.outlane(0., 1., 38., 304.);
        }
        if pickup("outlane_right", [520., 320.], 18.) {
            self.outlane(540., -1., 40., 308.);
        }
    }

    // The XL bay has its own full-height return hood. Keep the feed
    // (55,210), the lane opto and the entire rolling path clear beneath it.
    fn xl_return(&mut self) {
        // Leave a 5 mm strip of exposed flange between the paint ending
        // at y=157 and the 4 mm rolled edge. This separates the finishes
        // in distant views and keeps 3.3 mm clear of the XL feed sphere.
        let outline = [
            [3., 82.],
            [131., 55.],
            [131., 153.],
            [115., 167.],
            [25., 167.],
            [3., 145.],
        ];
        self.slab(BLACK, 84., 4., &outline);
        // Side wall of the hood continues the vertical XL divider at x=130.
        // Put its thickness on the outside so even the V's rest point
        // (90.3 + 39.7 = 130 mm) still has the full chamber width.
        self.block(STEEL, [130.5, 104., 35.], [1., 96., 49.]);
        self.block(STEEL, [4., 95., 35.], [2., 14., 49.]);
        self.block(PAINT, [69., 119., 88.], [105., 76., 1.]);
        for x in [26., 112.] {
            self.stud(x, 92., 89.);
        }
        self.rod(STEEL, 2., [26., 164., 88.], [114., 164., 88.]);
        self.arrows(69., 99., 89., 2.);
    }

    // Folded drain cover between the perimeter (or launch divider)
    // and the rubber post. The rolled edge sits on the 35 mm guide.
    fn outlane(&mut self, wall: f32, sign: f32, width: f32, post_y: f32) {
        let x = |u| wall + sign * u;
        let mut outline = [
            [x(2.), post_y - 5.],
            [x(width + 6.), post_y - 5.],
            [x(width + 15.), post_y + 9.],
            [x(width + 15.), post_y + 27.],
            [x(width), post_y + 47.],
            [x(2.), post_y + 47.],
        ];
        if sign < 0. {
            outline.reverse();
        }
        self.slab(BLACK, 37., 4., &outline);
        // Short turned-down inner lip, with clearance for the 27 mm
        // rolling ball on the inlane side of the divider.
        self.block(BLACK, [x(width + 14.), post_y + 18., 30.], [2., 18., 7.]);
        self.block(
            PAINT,
            [x(0.5 * width + 2.), post_y + 21., 41.],
            [width - 5., 40., 0.8],
        );
        // Ferrule and bolts over the divider post and the outside flange.
        self.rod(STEEL, 4., [x(width), post_y, 35.], [x(width), post_y, 37.]);
        self.stud(x(width - 5.), post_y + 7., 41.8);
        self.stud(x(11.), post_y + 33., 41.8);
        self.rod(
            STEEL,
            1.6,
            [x(3.), post_y + 45., 41.],
            [x(width), post_y + 45., 41.],
        );
        self.rod(
            STEEL,
            1.4,
            [x(width + 13.), post_y + 26., 41.],
            [x(width), post_y + 45., 41.],
        );
        self.arrows(x(width * 0.5 + 5.), post_y + 13., 41.8, 1.);
    }

    fn arrows(&mut self, mid: f32, base: f32, z: f32, scale: f32) {
        for y in [base, base + 9. * scale] {
            for dx in [-11. * scale, 11. * scale] {
                let mut p = [
                    [mid, y],
                    [mid + dx, y + 6. * scale],
                    [mid + dx, y + 10. * scale],
                    [mid, y + 4. * scale],
                ];
                if dx < 0. {
                    p.reverse();
                }
                self.slab(IVORY, z, 0.25, &p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test the actual load-time triangles, not a second set of outlines.
    fn under_roof(kit: &Kit, x: f32, y: f32, z: f32) -> bool {
        let mesh = &kit.parts[BLACK];
        mesh.indices.chunks_exact(3).any(|t| {
            (0..3).all(|i| {
                let point = |j: usize| mesh.positions[t[j % 3] as usize].map(|n| n * 1000.);
                let [ax, ay, az] = point(i);
                let [bx, by, _] = point(i + 1);
                // Undersides are clockwise.
                (az - z).abs() < 0.001 && (bx - ax) * (y - ay) <= (by - ay) * (x - ax)
            })
        })
    }

    #[test]
    fn req_vis_007_throats_cover_last_centres_but_leave_adjacent_paths_open() {
        let mut table = TableManifest::from_toml_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tables/feature_lab/table.toml"
        )))
        .unwrap();
        let mut kit = Kit::new([1.; 3]);
        kit.lab_returns(&table);
        // 1 kHz real drains, last centres in mm. (seed, period, drain tick):
        // (0x4b485a,319,8276), (8,283,9477), (11,310,10201), (24,415,18505).
        for (x, y, z) in [
            (36.16, 322.90, 37.),
            (508.46, 334.80, 37.),
            (526.50, 336.85, 37.),
            (80.81, 132.18, 84.),
        ] {
            assert!(under_roof(&kit, x, y, z));
        }
        // The entire rolled edge sits over the flange. Preserve the full
        // feed clearance across its width, including both bevels.
        for x in [26., 55., 90., 114.] {
            assert!(under_roof(&kit, x, 166., 84.));
            assert!(!under_roof(&kit, x, 170., 84.));
        }
        // Seed 6 period 265 t8909 stays in play. Leave both inlanes,
        // shooter and the full XL feed (centre y210, r39.7) uncovered.
        for (x, y, z) in [
            (54., 319.6, 37.),
            (480., 320., 37.),
            (562., 325., 37.),
            (55., 170., 84.),
        ] {
            assert!(!under_roof(&kit, x, y, z));
        }
        for [x, _, z] in kit.parts.iter().flat_map(|p| &p.positions) {
            assert!(*z >= 0.030);
            if *x > 0.056 && *x < 0.130 {
                assert!(*z >= 0.084);
            }
        }

        // Opted-in layouts with custom pickups mustn't inherit stale hoods.
        for s in &mut table.switches {
            match s.id.as_str() {
                "outlane_left" => s.layer = 1,
                "outlane_right" => s.position = Some([530., 300., 0.]),
                "xl_trough" => s.radius = Some(50.),
                _ => {}
            }
        }
        let mut custom = Kit::new([1.; 3]);
        custom.lab_returns(&table);
        assert!(custom.parts.iter().all(|p| p.positions.is_empty()));
    }
}
