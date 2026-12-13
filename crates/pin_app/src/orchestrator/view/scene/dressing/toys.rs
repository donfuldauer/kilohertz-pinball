//! Sculpted playfield ornaments. The cantilever over the orbit carries a
//! miniature racer, aircraft or robot while leaving the ball lane open.
use super::*;

impl Kit {
    fn bracket(&mut self, x: f32, y: f32, z: f32) {
        self.block(BLACK, [x * 0.5, y, z - 6.], [x, 24., 6.]);
        self.rod(STEEL, 3., [4., y, 21.], [x, y, z - 4.]);
        self.block(PAINT, [x * 0.5, y - 12., z - 5.], [x, 1., 3.]);
        self.stud(8., y, z);
    }
    pub(super) fn car(&mut self) {
        self.bracket(125., 888., 47.);
        self.block(BLACK, [125., 887., 47.], [42., 85., 7.]);
        self.slab(
            PAINT,
            54.,
            12.,
            &[
                [119., 828.],
                [131., 828.],
                [151., 880.],
                [145., 927.],
                [105., 927.],
                [99., 880.],
            ],
        );
        self.block(IVORY, [125., 850., 66.], [5., 40., 1.]);
        self.block(PAINT, [125., 832., 53.], [81., 14., 5.]);
        self.block(IVORY, [125., 830., 58.], [81., 3., 1.]);
        self.block(STEEL, [125., 925., 65.], [12., 7., 10.]);
        self.block(PAINT, [125., 925., 75.], [78., 12., 5.]);
        self.block(IVORY, [125., 925., 80.], [78., 4., 1.]);
        self.rod(BLACK, 13., [125., 883., 66.], [125., 883., 69.]);
        self.rod(LENS, 9., [125., 883., 69.], [125., 883., 74.]);
        self.rod(IVORY, 7., [125., 883., 74.], [125., 883., 77.]);
        for s in [-1., 1.] {
            self.block(PAINT, [125. + s * 39., 832., 51.], [3., 20., 11.]);
            self.block(IVORY, [125. + s * 21., 884., 66.], [4., 19., 1.]);
            for y in [856., 911.] {
                let x = |d: f32| 125. + s * d;
                self.rod(STEEL, 3., [125., y, 61.], [x(40.), y, 61.]);
                self.rod(BLACK, 14., [x(26.), y, 61.], [x(43.), y, 61.]);
                self.rod(AMBER, 14.4, [x(40.), y, 61.], [x(42.), y, 61.]);
                self.rod(STEEL, 8., [x(43.), y, 61.], [x(45.), y, 61.]);
            }
        }
    }
    pub(super) fn jet(&mut self) {
        self.bracket(87., 864., 58.);
        self.slab(
            IVORY,
            65.,
            5.,
            &[
                [27., 895.],
                [29., 870.],
                [87., 823.],
                [145., 870.],
                [147., 895.],
            ],
        );
        for s in [-1., 1.] {
            let x = |d: f32| 87. + s * d;
            self.rod(PAINT, 4., [x(14.), 843., 71.], [x(56.), 878., 71.]);
            self.rod(
                if s < 0. { AMBER } else { LENS },
                3.,
                [x(58.), 872., 70.],
                [x(58.), 894., 70.],
            );
            self.rod(STEEL, 7., [x(12.), 866., 64.], [x(12.), 913., 64.]);
            self.rod(AMBER, 5., [x(12.), 912., 64.], [x(12.), 917., 64.]);
            self.rod(PAINT, 4., [x(4.), 905., 72.], [x(31.), 921., 72.]);
        }
        self.slab(
            IVORY,
            58.,
            17.,
            &[
                [87., 792.],
                [100., 837.],
                [96., 910.],
                [78., 910.],
                [74., 837.],
            ],
        );
        self.rod(BLACK, 8., [87., 825., 75.], [87., 856., 75.]);
        self.rod(LENS, 6., [87., 826., 78.], [87., 853., 78.]);
        self.rod(IVORY, 2., [84., 830., 83.], [84., 847., 83.]);
        self.rod(PAINT, 4., [87., 880., 75.], [87., 917., 100.]);
        self.bridge();
    }
    fn bridge(&mut self) {
        // The load-bearing feet are on the shooter divider. Across
        // the lower loop use a suspended truss with 43 mm headroom.
        // Machined fascia on the suspended acrylic. The channel and
        // return sit below the ball surface. A continuous narrow lip
        // catches the key and shorter diffusers mark the runway ends.
        for (x, y, length) in [(251., 840., 140.), (464., 904., 268.), (151., 964., 76.)] {
            self.block(BLACK, [x, y, 54.], [8., length, 7.]);
            self.block(PAINT, [x, y, 61.], [7., length, 5.]);
            self.rod(
                STEEL,
                1.4,
                [x, y - length * 0.5, 64.],
                [x, y + length * 0.5, 64.],
            );
            for side in [-1., 1.] {
                self.block(
                    IVORY,
                    [x, y + side * (length * 0.5 - 12.), 65.4],
                    [5., 18., 0.5],
                );
            }
        }
        // Laminated bridge lip and two recessed, illuminated end stops.
        for y in [912., 1000.] {
            self.block(BLACK, [221., y, 56.], [65., 6., 7.]);
            self.block(IVORY, [221., y, 63.], [65., 3., 2.]);
            self.block(LENS, [221., y, 65.], [45., 2., 1.]);
        }
        for y in [775., 1035.] {
            // The flange mounts to the divider instead of projecting
            // into the shooter. The black gasket grounds the chrome foot.
            self.rod(BLACK, 10., [466., y, 0.2], [466., y, 2.]);
            self.rod(STEEL, 9., [466., y, 2.], [466., y, 5.]);
            self.rod(PAINT, 7., [466., y, 5.], [466., y, 9.]);
            self.rod(STEEL, 8., [466., y, 54.], [466., y, 63.]);
            self.rod(STEEL, 5., [466., y, 0.], [466., y, 64.]);
            self.rod(PAINT, 6., [466., y, 37.], [466., y, 52.]);
            let start = if y < 800. { 251. } else { 271. };
            self.block(
                BLACK,
                [(start + 466.) * 0.5, y, 53.],
                [466. - start, 8., 8.],
            );
            self.block(
                LENS,
                [(start + 466.) * 0.5, y - 4., 58.],
                [466. - start, 2., 3.],
            );
            self.rod(STEEL, 2., [start, y - 4., 62.], [466., y - 4., 62.]);
            for i in 0..6 {
                let x = start + 12. + i as f32 * 32.;
                self.stud(x, y, 65.);
                self.rod(STEEL, 2., [x, y, 52.], [x + 14., y, 45.]);
                self.rod(STEEL, 2., [x + 14., y, 45.], [x + 28., y, 52.]);
            }
        }
        // An opaque printed landing strip leaves the clear wing panels
        // open for sight of the lower loop, even under the top-down camera.
        self.block(BLACK, [326., 899., 65.05], [76., 236., 0.18]);
        for x in [286., 366.] {
            self.block(PAINT, [x, 899., 65.06], [8., 236., 0.19]);
        }
        self.block(PAINT, [357., 776., 58.], [214., 11., 6.]);
        // Cyan outer edge and a polished steel underside. Both faces
        // remain visible above the lower VUK and below the drop bank.
        self.block(LENS, [357., 767., 54.], [214., 8., 10.]);
        self.rod(STEEL, 2., [251., 763., 52.], [465., 763., 52.]);
        self.rod(IVORY, 1., [251., 763., 64.], [465., 763., 64.]);
        self.rod(STEEL, 4., [195., 725., 40.], [251., 775., 59.]);
        self.rod(PAINT, 4., [195., 745., 41.], [251., 775., 50.]);
        self.rod(STEEL, 4., [466., 707., 14.], [466., 775., 59.]);
        self.block(PAINT, [466., 774., 33.], [13., 16., 8.]);
        for x in [253., 461.] {
            self.block(BLACK, [x, 767., 53.], [11., 12., 11.]);
            self.stud(x, 767., 64.);
        }
        for i in 0..9 {
            let x = 262. + i as f32 * 23.;
            self.block(AMBER, [x, 776., 65.1], [10., 6., 0.6]);
        }
        // Runway centreline, interrupted at the bridge and upper bat.
        for i in 0..7 {
            let y = 803. + i as f32 * 27.;
            self.block(IVORY, [326., y, 65.3], [3., 14., 0.45]);
            for x in [286., 366.] {
                self.block(LENS, [x, y, 65.3], [4., 7., 0.45]);
            }
        }
        for i in -2..=2 {
            self.block(IVORY, [326. + i as f32 * 12., 1004., 65.3], [7., 18., 0.45]);
        }
        for x in [195., 250.] {
            self.rod(STEEL, 2., [x, 910., 59.], [x, 997., 59.]);
        }
        for y in [910., 1000.] {
            self.rod(PAINT, 3., [185., y, 60.], [250., y, 60.]);
        }
    }
    pub(super) fn robot(&mut self) {
        self.bracket(168., 936., 49.);
        self.rod(STEEL, 17., [168., 936., 49.], [168., 936., 60.]);
        self.block(PAINT, [168., 936., 60.], [91., 56., 29.]);
        self.block(IVORY, [168., 936., 89.], [84., 51., 3.]);
        self.block(BLACK, [168., 936., 92.], [74., 44., 2.]);
        self.block(BLACK, [168., 908., 66.], [58., 2., 15.]);
        for i in -3..=3 {
            self.block(LENS, [168. + i as f32 * 7., 906., 69.], [3., 2., 8.]);
        }
        for s in [-1., 1.] {
            let x = 168. + s * 19.;
            self.rod(LENS, 10., [x, 940., 94.], [x, 940., 95.]);
            self.rod(BLACK, 6., [x, 940., 95.], [x, 940., 96.]);
            self.rod(IVORY, 3., [x - 2., 942., 96.], [x - 2., 942., 97.]);
            self.rod(AMBER, 2., [168., 920., 96.], [168. + s * 9., 924., 96.]);
            self.rod(
                STEEL,
                12.,
                [168. + s * 44., 936., 76.],
                [168. + s * 52., 936., 76.],
            );
            self.rod(
                AMBER,
                8.,
                [168. + s * 52., 936., 76.],
                [168. + s * 55., 936., 76.],
            );
        }
        self.rod(STEEL, 2., [168., 963., 77.], [168., 986., 96.]);
        self.rod(AMBER, 7., [168., 986., 93.], [168., 986., 102.]);
    }
}
