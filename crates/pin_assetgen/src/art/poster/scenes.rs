//! Built-in silkscreen plates. Coordinates use the top left as the origin.
use super::*;

impl Plate {
    fn skyline(&mut self, edge: i64, ink: Ink, windows: Ink) {
        for i in 0..32 {
            let x = i * 16;
            let h = 18 + (i * 37 + i * i * 3) % 83;
            let y = edge - h;
            self.rect(ink, x, y, 17, h + 1);
            self.rect(ink, x + 4, y - 5, 8, 6);
            if i % 4 == 0 {
                self.rect(ink, x + 8, y - 24, 2, 24);
            }
            for floor in 0..h / 8 {
                if (i * 3 + floor) % 5 < 3 {
                    self.rect(windows, x + 3, y + floor * 8 + 3, 3, 2);
                    self.rect(windows, x + 9, y + floor * 8 + 3, 3, 2);
                }
            }
        }
    }
    pub(super) fn race(&mut self) {
        let Palette {
            dark,
            shade,
            key,
            spot,
            light,
        } = self.pal;
        let red = mix(key, [177, 8, 29], 148);
        let glint = mix(spot, WHITE, 165);
        self.sky(dark, red, 248);
        for i in 0..12 {
            let x = i * 54 - 110;
            self.poly(
                mix(key, red, 80),
                &[(x, 230), (x + 9, 230), (350 + x / 5, 0)],
            );
        }
        self.disc(light, 318, 171, 110);
        for i in 0..12 {
            self.rect(red, 207, 141 + 11 * i, 222, 2 + i / 2);
        }
        self.poly(
            shade,
            &[
                (0, 209),
                (55, 161),
                (89, 177),
                (136, 141),
                (231, 220),
                (382, 189),
                (514, 109),
                (514, 298),
                (0, 298),
            ],
        );
        self.skyline(255, dark, key);
        // Wind-blown finishing flag.
        for r in 0..5 {
            for c in 0..26 {
                let corner = |x: i64, y: i64| {
                    let curl = ((x % 10) - 5).pow(2);
                    (x * 22 - y * 6, 85 + curl + 11 * y + x / 2)
                };
                let ink = if (r + c) % 2 == 0 {
                    dark
                } else {
                    mix(WHITE, shade, (c % 5 * 20) as u8)
                };
                self.poly(
                    ink,
                    &[
                        corner(c, r),
                        corner(c + 1, r),
                        corner(c + 1, r + 1),
                        corner(c, r + 1),
                    ],
                );
            }
        }
        self.rect(shade, 0, 260, 512, 125);
        for i in -10..14 {
            let x = 248 + i * 46;
            self.poly(
                if i % 3 == 0 { key } else { spot },
                &[(264, 248), (x, 384), (x + 13, 384)],
            );
        }
        for (x, y) in [
            (4, 227),
            (22, 239),
            (0, 268),
            (400, 224),
            (429, 244),
            (404, 261),
        ] {
            self.poly(light, &[(x, y), (x + 96, y - 17), (x + 95, y - 13)]);
        }
        // Racing coupe viewed over the right front wheel.
        self.ellipse(dark, 250, 337, 227, 28);
        self.poly(
            dark,
            &[
                (377, 162),
                (462, 153),
                (483, 162),
                (459, 178),
                (453, 212),
                (436, 219),
                (438, 177),
                (383, 179),
            ],
        );
        self.line(key, 4, &[(381, 164), (460, 157), (475, 162)]);
        self.poly(
            dark,
            &[
                (32, 314),
                (47, 261),
                (80, 238),
                (136, 225),
                (201, 171),
                (245, 157),
                (352, 154),
                (388, 162),
                (424, 195),
                (462, 201),
                (480, 224),
                (480, 282),
                (418, 322),
                (341, 349),
                (92, 358),
                (35, 340),
            ],
        );
        self.poly(
            key,
            &[
                (40, 313),
                (56, 262),
                (86, 244),
                (144, 228),
                (204, 177),
                (255, 162),
                (358, 159),
                (386, 168),
                (419, 200),
                (458, 206),
                (474, 229),
                (466, 278),
                (319, 337),
                (79, 351),
            ],
        );
        self.poly(
            red,
            &[
                (194, 268),
                (352, 216),
                (467, 216),
                (473, 235),
                (466, 275),
                (309, 325),
                (234, 335),
            ],
        );
        self.poly(dark, &[(322, 219), (351, 169), (382, 174), (415, 201)]);
        self.poly(spot, &[(335, 210), (354, 174), (377, 177), (398, 195)]);
        self.line(dark, 5, &[(373, 172), (393, 205)]);
        self.poly(
            dark,
            &[(147, 231), (215, 178), (253, 168), (349, 166), (302, 222)],
        );
        self.poly(
            spot,
            &[(164, 225), (221, 182), (267, 171), (336, 171), (298, 213)],
        );
        self.poly(
            shade,
            &[(178, 220), (246, 199), (290, 193), (305, 205), (298, 214)],
        );
        self.poly(glint, &[(202, 198), (222, 181), (302, 171), (258, 182)]);
        self.poly(WHITE, &[(294, 173), (307, 172), (241, 210), (220, 213)]);
        self.poly(
            light,
            &[(53, 263), (154, 227), (308, 221), (246, 257), (96, 283)],
        );
        self.poly(
            key,
            &[(74, 260), (157, 232), (271, 226), (236, 248), (105, 271)],
        );
        self.poly(dark, &[(106, 268), (179, 233), (207, 231), (155, 268)]);
        self.poly(WHITE, &[(158, 266), (213, 231), (226, 230), (177, 266)]);
        self.poly(
            dark,
            &[
                (43, 291),
                (59, 270),
                (92, 281),
                (184, 271),
                (243, 254),
                (293, 252),
                (271, 290),
                (255, 327),
                (65, 344),
                (41, 333),
            ],
        );
        self.poly(
            red,
            &[
                (46, 302),
                (73, 312),
                (169, 304),
                (206, 291),
                (262, 281),
                (253, 298),
                (210, 304),
                (192, 325),
                (68, 334),
            ],
        );
        self.poly(dark, &[(77, 328), (104, 312), (185, 304), (168, 321)]);
        for i in 0..3 {
            self.line(shade, 2, &[(96, 320 + i * 4), (179, 312 + i * 4)]);
        }
        self.line(WHITE, 4, &[(46, 336), (66, 341), (243, 322)]);
        self.line(key, 3, &[(63, 349), (246, 332), (263, 316)]);
        self.poly(
            spot,
            &[(49, 291), (59, 275), (90, 284), (99, 299), (65, 296)],
        );
        self.poly(
            spot,
            &[(170, 289), (190, 274), (279, 256), (256, 281), (186, 296)],
        );
        self.line(WHITE, 6, &[(56, 283), (86, 289)]);
        self.line(WHITE, 7, &[(186, 282), (264, 265)]);
        self.line(light, 4, &[(354, 250), (424, 226)]);
        self.line(WHITE, 3, &[(343, 301), (430, 267)]);
        self.poly(dark, &[(364, 286), (393, 250), (418, 241), (408, 264)]);
        // Recessed rims, red brake discs and machined spokes.
        for (x, y, r) in [(445, 257, 36), (303, 296, 57)] {
            self.ellipse(dark, x, y, r * 4 / 5, r);
            self.ellipse(shade, x + 3, y, r * 2 / 3, r * 9 / 10);
            self.ellipse(glint, x + 5, y, r / 2, r * 3 / 4);
            self.ellipse(dark, x + 5, y, r / 2 - 3, r * 3 / 4 - 3);
            self.ellipse(red, x + 5, y, r / 3, r / 2);
            for i in 0..10 {
                let a = f64::from(i) * core::f64::consts::TAU / 10.0;
                let dx = (libm::cos(a) * r as f64 * 0.46) as i64;
                let dy = (libm::sin(a) * r as f64 * 0.7) as i64;
                self.line(spot, 4, &[(x + 5, y), (x + 5 + dx, y + dy)]);
            }
            self.disc(dark, x + 5, y, 7);
            self.disc(WHITE, x + 5, y, 3);
        }
        self.spark(237, 271, 21);
        self.spark(79, 287, 13);
    }

    pub(super) fn flight(&mut self) {
        let Palette {
            dark,
            shade,
            key,
            spot,
            light,
        } = self.pal;
        let ice = mix(key, WHITE, 165);
        self.sky(dark, spot, 325);
        self.rect(shade, 0, 325, 512, 60);
        self.disc(mix(light, WHITE, 70), 373, 183, 95);
        self.disc(light, 373, 188, 88);
        for i in 0..10 {
            self.rect(mix(spot, shade, 94), 276, 180 + 10 * i, 195, 1 + i / 2);
        }
        for (x, y, r) in [
            (38, 130, 9),
            (93, 99, 4),
            (154, 153, 7),
            (482, 113, 10),
            (299, 103, 5),
            (247, 129, 4),
            (206, 97, 6),
        ] {
            self.spark(x, y, r);
        }
        for (x, y, r) in [
            (20, 206, 34),
            (78, 255, 45),
            (454, 214, 54),
            (300, 325, 45),
            (104, 328, 58),
        ] {
            for (dx, dy, size) in [
                (-58, 9, 30),
                (-26, 0, 35),
                (8, -10, r),
                (47, 2, 27),
                (80, 10, 19),
            ] {
                self.disc(ice, x + dx, y + dy, size);
                self.disc(spot, x + dx, y + dy + 6, size - 1);
            }
            self.rect(mix(spot, shade, 55), x - 93, y + 12, 192, 44);
        }
        self.poly(
            shade,
            &[
                (0, 265),
                (88, 240),
                (127, 268),
                (151, 253),
                (209, 301),
                (368, 297),
                (464, 237),
                (512, 267),
                (512, 384),
                (0, 384),
            ],
        );
        self.skyline(374, dark, key);
        self.rect(dark, 0, 370, 512, 14);
        // Banked jet with two long vapour trails.
        for (y, ink) in [(328, key), (347, WHITE), (368, light), (385, key)] {
            self.poly(ink, &[(-1, y), (217, 241), (-1, y + 12)]);
        }
        self.poly(
            dark,
            &[(185, 238), (39, 139), (75, 133), (303, 185), (266, 241)],
        );
        self.poly(WHITE, &[(194, 230), (55, 142), (76, 139), (287, 190)]);
        self.poly(spot, &[(190, 231), (84, 158), (244, 207)]);
        self.poly(key, &[(102, 168), (67, 146), (81, 144), (138, 158)]);
        self.poly(
            dark,
            &[
                (103, 273),
                (77, 200),
                (99, 193),
                (176, 243),
                (267, 192),
                (324, 166),
                (361, 136),
                (397, 131),
                (428, 114),
                (489, 101),
                (473, 124),
                (412, 181),
                (323, 232),
                (233, 278),
                (112, 307),
            ],
        );
        self.poly(
            WHITE,
            &[
                (112, 266),
                (84, 204),
                (98, 199),
                (175, 249),
                (284, 192),
                (372, 155),
                (474, 109),
                (397, 181),
                (306, 223),
                (149, 284),
            ],
        );
        self.poly(key, &[(114, 264), (92, 207), (99, 206), (163, 250)]);
        self.poly(
            shade,
            &[
                (115, 277),
                (360, 190),
                (442, 135),
                (386, 193),
                (243, 267),
                (116, 299),
            ],
        );
        self.poly(
            spot,
            &[
                (119, 274),
                (337, 188),
                (423, 142),
                (395, 171),
                (319, 211),
                (120, 294),
            ],
        );
        self.poly(
            dark,
            &[(298, 192), (360, 139), (393, 134), (414, 137), (374, 166)],
        );
        self.poly(key, &[(316, 180), (364, 144), (387, 138), (375, 153)]);
        self.poly(WHITE, &[(341, 160), (362, 141), (389, 137), (362, 148)]);
        self.line(shade, 4, &[(357, 147), (370, 165)]);
        self.poly(
            dark,
            &[(196, 271), (326, 201), (320, 332), (280, 361), (222, 280)],
        );
        self.poly(WHITE, &[(209, 267), (319, 214), (313, 327), (282, 350)]);
        self.poly(key, &[(242, 257), (303, 231), (303, 321), (281, 337)]);
        self.poly(spot, &[(219, 266), (247, 252), (287, 338), (281, 348)]);
        self.line(dark, 4, &[(295, 305), (314, 294)]);
        self.poly(dark, &[(177, 277), (147, 334), (122, 339), (130, 295)]);
        self.poly(ice, &[(168, 282), (144, 329), (130, 332), (138, 294)]);
        for (x, y) in [(115, 280), (150, 292)] {
            self.ellipse(dark, x, y, 18, 15);
            self.ellipse(key, x, y, 13, 11);
            self.ellipse(WHITE, x, y, 8, 7);
            self.poly(light, &[(x, y - 6), (x - 83, y + 46), (x, y + 7)]);
            self.poly(WHITE, &[(x, y - 4), (x - 53, y + 29), (x, y + 4)]);
        }
        self.spark(366, 142, 14);
        self.spark(301, 320, 9);
    }

    pub(super) fn lab(&mut self) {
        let Palette {
            dark,
            shade,
            key,
            spot,
            ..
        } = self.pal;
        let steel = mix(key, WHITE, 165);
        let blue = mix(key, dark, 135);
        self.sky(dark, blue, 384);
        for r in (32..210).step_by(26) {
            self.img.circle(256, 232, r, 2, key, 128);
        }
        for side in [0, 1] {
            let x = if side == 0 { 58 } else { 454 };
            let d = 1 - side * 2;
            for y in [140, 235, 321] {
                self.line(
                    shade,
                    7,
                    &[
                        (x, y),
                        (x + 38 * d, y - 43),
                        (x + 27 * d, y - 13),
                        (x + 100 * d, y - 34),
                    ],
                );
                self.line(
                    WHITE,
                    2,
                    &[
                        (x, y),
                        (x + 38 * d, y - 43),
                        (x + 27 * d, y - 13),
                        (x + 100 * d, y - 34),
                    ],
                );
            }
            self.rect(dark, x - 16, 169, 32, 195);
            self.rect(spot, x - 10, 169, 7, 195);
            for i in 0..8 {
                let y = 188 + 19 * i;
                self.ellipse(dark, x, y, 37, 10);
                self.ellipse(shade, x, y - 3, 35, 6);
                self.ellipse(steel, x, y - 5, 22, 3);
            }
            for (y, r, c) in [
                (145, 35, dark),
                (145, 29, spot),
                (135, 19, [255, 211, 84]),
                (130, 9, WHITE),
            ] {
                self.disc(c, x, y, r);
            }
        }
        // Copper antenna, round laboratory automaton and glass visor.
        self.rect(dark, 250, 100, 12, 61);
        self.rect(key, 253, 100, 4, 58);
        self.disc(dark, 256, 114, 21);
        self.disc(spot, 256, 114, 16);
        self.disc(WHITE, 251, 108, 6);
        for x in [135, 377] {
            self.ellipse(dark, x, 234, 41, 66);
            self.ellipse(spot, x, 234, 35, 59);
            self.ellipse(shade, x, 234, 23, 47);
            self.ellipse(dark, x, 234, 16, 38);
            for i in 0..5 {
                self.rect(key, x - 11, 208 + 12 * i, 22, 4);
            }
        }
        self.ellipse(dark, 256, 238, 133, 110);
        self.ellipse(blue, 256, 233, 126, 100);
        self.ellipse(steel, 256, 222, 119, 87);
        self.ellipse(WHITE, 250, 198, 95, 58);
        self.ellipse(dark, 256, 235, 109, 72);
        self.ellipse(shade, 256, 231, 102, 62);
        self.ellipse(dark, 256, 239, 99, 56);
        for x in [210, 302] {
            self.disc(blue, x, 232, 29);
            self.disc(key, x, 232, 24);
            self.disc(WHITE, x, 232, 18);
            self.disc(dark, x + 4, 234, 10);
            self.disc(WHITE, x, 229, 4);
        }
        self.line(spot, 5, &[(233, 267), (244, 274), (267, 274), (279, 267)]);
        for i in 0..9 {
            self.line(blue, 5, &[(204 + 12 * i, 310), (208 + 12 * i, 322)]);
        }
        self.spark(165, 192, 18);
        for x in [86, 426] {
            // Two glass retorts with acid-green and orange liquid.
            self.rect(steel, x - 15, 274, 30, 55);
            self.rect(blue, x - 10, 277, 20, 44);
            self.ellipse(steel, x, 338, 38, 39);
            self.ellipse(blue, x, 338, 33, 34);
            self.ellipse(spot, x, 348, 29, 23);
            self.ellipse(key, x, 335, 27, 8);
            self.line(WHITE, 4, &[(x - 22, 340), (x - 20, 328), (x - 12, 319)]);
            self.disc(WHITE, x + 7, 346, 4);
        }
    }
}
