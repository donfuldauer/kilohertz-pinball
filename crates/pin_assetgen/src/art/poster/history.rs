//! Original period-appropriate screen prints for the generation tables.
//! A single plate supplies the backglass, side panels and insert surrounds.
use super::*;
use pin_core::fmath::max_f64;

#[derive(Copy, Clone, PartialEq)]
pub(crate) enum Era {
    Fair,
    Garden,
    Solar,
    Post,
    Ocean,
}

impl Era {
    pub(super) fn inks(self) -> Palette {
        let colors = match self {
            Self::Fair => [0x481c16, 0xc98843, 0xffda78, 0xb52724, 0xffefc0],
            Self::Garden => [0x123932, 0x328c64, 0xffcd49, 0xde3b6a, 0xffefc0],
            Self::Solar => [0x1b0d3c, 0x592b84, 0xffc63d, 0xfa3b32, 0xfff3d7],
            Self::Post => [0x101633, 0x324071, 0x26deec, 0xfa5a36, 0xffd779],
            Self::Ocean => [0x040e2a, 0x14356b, 0x39ead8, 0xff613e, 0xffd98b],
        };
        let [dark, shade, key, spot, light] =
            colors.map(|c: u32| [(c >> 16) as u8, (c >> 8) as u8, c as u8]);
        Palette {
            dark,
            shade,
            key,
            spot,
            light,
        }
    }
}

fn radial(x: i64, y: i64, r: i64, t: f64) -> Point {
    let a = t * std::f64::consts::TAU;
    (
        x + (libm::cos(a) * r as f64) as i64,
        y + (libm::sin(a) * r as f64) as i64,
    )
}

impl Plate {
    fn emblem(&mut self, x: i64, y: i64, r: i64) {
        let p = self.pal;
        for (d, c) in [
            (0, p.dark),
            (3, p.key),
            (6, p.spot),
            (9, p.light),
            (11, p.dark),
        ] {
            self.disc(c, x, y, r - d);
        }
        for i in 0..16 {
            let (u, v) = radial(x, y, r - 7, i as f64 / 16.);
            self.disc(p.light, u, v, 1);
        }
    }
    fn caption(&mut self, s: &str, x: i64, y: i64, k: u32, c: Ink, bg: Ink) {
        let d = self.density();
        let (x, y, k) = (x * d, y * d, k * d as u32);
        if self.look.label != Hand::Legacy {
            let text = self.look.label.cased(s, true);
            let cap = 7.0 * f64::from(k) * 0.95;
            super::lettering::hand_caption(
                &mut self.img,
                self.look.label,
                &text,
                [x, y],
                cap,
                cap * text.chars().count() as f64,
                c,
                Some((bg, max_f64(cap / 9.0, 1.0) as i64)),
            );
            return;
        }
        let f = crate::fonts::FONT_5X7;
        let w = i64::from(f.text_width(s) * k);
        if d > 1
            && super::caption(
                &mut self.img,
                s,
                [x - w / 2, y - 7 * i64::from(k) / 2],
                k,
                c,
                bg,
            )
        {
            return;
        }
        self.img
            .text(f, s, x - w / 2, y - 7 * i64::from(k) / 2, k, c, bg);
    }
    fn rose(&mut self, x: i64, y: i64, r: i64) {
        let p = self.pal;
        for i in 0..8 {
            let (u, v) = radial(x, y, r * 2 / 3, i as f64 / 8.);
            self.disc(p.dark, u, v, r / 3 + 2);
            self.disc(p.spot, u, v, r / 3);
            self.disc(mix(p.spot, p.light, 115), u - 1, v - 1, r / 5);
        }
        self.disc(p.dark, x, y, r / 2);
        self.disc(p.key, x, y, r / 2 - 3);
        self.disc(p.light, x - 3, y - 4, r / 5);
    }
    fn bell(&mut self, x: i64, y: i64, r: i64) {
        let p = self.pal;
        self.disc(p.dark, x, y - r, r / 4);
        self.disc(p.light, x, y - r, r / 6);
        self.disc(p.dark, x, y + r / 2, r / 3);
        self.disc(p.spot, x, y + r / 2, r / 4);
        self.disc(p.dark, x, y - r / 3, 2 * r / 3);
        self.disc(p.key, x, y - r / 3, 2 * r / 3 - 4);
        let outline = [
            (x - r * 2 / 3, y - r / 3),
            (x - r * 2 / 3, y),
            (x - r, y + r / 3),
            (x - r, y + r / 2),
            (x + r, y + r / 2),
            (x + r, y + r / 3),
            (x + r * 2 / 3, y),
            (x + r * 2 / 3, y - r / 3),
        ];
        self.poly(p.key, &outline);
        self.line(p.dark, 4, &outline);
        self.line(
            p.light,
            5,
            &[
                (x - r / 3, y - r * 2 / 3),
                (x - r / 2, y - r / 3),
                (x - r / 2, y),
            ],
        );
        self.line(
            p.spot,
            4,
            &[(x - r * 3 / 4, y + r / 4), (x + r * 3 / 4, y + r / 4)],
        );
    }
    fn fairground(&mut self) {
        let p = self.pal;
        self.sky(p.shade, p.light, 384);
        for i in 0..23 {
            let t = i as f64 / 23.;
            self.poly(
                mix(p.spot, p.key, 128),
                &[
                    (256, 287),
                    radial(256, 287, 410, t),
                    radial(256, 287, 410, t + 0.017),
                ],
            );
        }
        // Brass observation wheel with suspended enamel gondolas.
        for r in [103, 96, 75] {
            self.circle(254, 211, r, 4, p.dark, 255);
        }
        for i in 0..16 {
            let a = i as f64 / 16.;
            let (x, y) = radial(254, 211, 101, a);
            self.line(p.dark, 2, &[(254, 211), (x, y)]);
            self.line(p.dark, 2, &[(x - 8, y + 9), (x, y), (x + 8, y + 9)]);
            self.rect(p.dark, x - 11, y + 8, 22, 15);
            self.rect(
                if i % 2 == 0 { p.spot } else { p.key },
                x - 9,
                y + 10,
                18,
                10,
            );
            self.rect(p.light, x - 6, y + 11, 5, 6);
        }
        self.emblem(254, 211, 27);
        self.spark(254, 211, 10);
        for x in [55, 170, 338, 452] {
            let y = if x == 55 || x == 452 { 180 } else { 260 };
            self.line(p.dark, 3, &[(x, y - 31), (x, y)]);
            self.poly(p.spot, &[(x, y - 31), (x + 34, y - 22), (x, y - 15)]);
            self.rect(p.light, x - 68, y + 47, 136, 154);
            for i in -3..3 {
                let a = x + i * 23;
                let col = if i % 2 == 0 { p.spot } else { p.light };
                self.poly(col, &[(x, y), (a, y + 62), (a + 23, y + 62)]);
                self.disc(p.dark, a + 11, y + 62, 13);
                self.disc(col, a + 11, y + 62, 10);
                if i % 2 == 0 {
                    self.rect(p.spot, a + 7, y + 73, 5, 75);
                }
            }
            self.line(p.dark, 4, &[(x - 70, y + 62), (x, y), (x + 70, y + 62)]);
        }
    }
    fn garden(&mut self) {
        let p = self.pal;
        self.sky(p.dark, p.shade, 384);
        for side in [-1, 1] {
            let x = |d: i64| 256 + side * d;
            for i in 0..7 {
                let y = 146 + 32 * i;
                let start = x(226 - i * 21);
                self.line(p.key, 4, &[(x(32), 383), (start, y)]);
                self.poly(
                    p.shade,
                    &[
                        (start, y),
                        (start + side * 29, y - 17),
                        (start + side * 15, y + 13),
                    ],
                );
                self.rose(start, y, if i % 2 == 0 { 25 } else { 16 });
            }
        }
        self.emblem(256, 229, 120);
        self.bell(256, 246, 85);
        for x in [126, 386] {
            self.bell(x, 301, 41);
        }
        self.rose(256, 330, 30);
    }
    fn solar(&mut self) {
        let p = self.pal;
        self.sky(p.dark, p.shade, 384);
        for i in 0..46 {
            let t = i as f64 / 46.;
            self.poly(
                if i % 2 == 0 { p.spot } else { p.key },
                &[
                    radial(256, 240, 94, t),
                    radial(256, 240, 248, t),
                    radial(256, 240, 145, t + 0.012),
                ],
            );
        }
        self.emblem(256, 240, 108);
        self.disc(p.spot, 256, 240, 86);
        for j in 0..8 {
            self.rect(p.dark, 157, 246 + j * 11, 196, 2 + j / 2);
        }
        // Orbital station and twin segmented photovoltaic sails.
        for side in [-1, 1] {
            let x = |d: i64| 256 + side * d;
            self.line(p.light, 10, &[(256, 223), (x(196), 223)]);
            let edge = |d: i64| [(x(d), 184 + d / 7), (x(d), 245 + d / 7)];
            self.poly(
                p.dark,
                &[edge(48)[0], edge(170)[0], edge(170)[1], edge(48)[1]],
            );
            for i in 0..7 {
                self.line(p.key, 2, &edge(48 + 20 * i));
            }
            for j in 0..4 {
                self.line(p.light, 2, &[(x(48), 191 + j * 20), (x(168), 208 + j * 20)]);
            }
        }
        self.emblem(256, 223, 51);
        self.spark(256, 223, 29);
    }
    fn mail(&mut self) {
        let p = self.pal;
        self.sky(p.dark, p.shade, 384);
        self.disc(p.light, 355, 194, 84);
        for i in 0..26 {
            let x = 20 * i;
            let y = 169 + (i * i * 77 + 29 * i) % 126;
            self.rect(p.dark, x, y, 22, 384 - y);
            for j in 0..5 {
                self.rect(
                    if i % 2 == 0 { p.key } else { p.light },
                    x + 5,
                    y + 7 + j * 14,
                    7,
                    5,
                );
            }
        }
        for i in 0..6 {
            self.line(
                if i % 2 == 0 { p.spot } else { p.key },
                4,
                &[(0, 242 + i * 17), (507, 129 + i * 19)],
            );
        }
        // A winged envelope following a night train.
        for s in [-1, 1] {
            let x = |d: i64| 256 + s * d;
            for i in 0..4 {
                self.poly(
                    p.light,
                    &[
                        (x(68), 235 + i * 14),
                        (x(211 - i * 21), 190 + i * 24),
                        (x(169 - i * 18), 223 + i * 19),
                        (x(70), 254 + i * 14),
                    ],
                );
            }
        }
        self.rect(p.dark, 164, 180, 184, 124);
        self.rect(p.light, 170, 186, 172, 112);
        self.line(p.spot, 7, &[(170, 186), (256, 249), (341, 186)]);
        self.line(p.shade, 4, &[(170, 296), (228, 238)]);
        self.line(p.shade, 4, &[(341, 296), (284, 238)]);
        self.emblem(256, 249, 27);
        self.spark(256, 249, 10);
    }
    fn ocean(&mut self) {
        let p = self.pal;
        self.sky(p.shade, p.dark, 384);
        for i in 0..15 {
            let x = (i * 127) % 511;
            let y = 113 + (i * 173) % 225;
            self.circle(x, y, 3 + i % 11, 2, p.key, 180);
        }
        // Riveted diving helmet with grille and twin breathing hoses.
        self.emblem(256, 231, 131);
        self.disc(p.shade, 256, 231, 113);
        for side in [-1, 1] {
            let x = |d: i64| 256 + side * d;
            self.line(
                p.key,
                16,
                &[(x(113), 240), (x(167), 260), (x(186), 313), (x(235), 348)],
            );
            self.emblem(x(110), 233, 28);
        }
        self.emblem(256, 231, 89);
        for v in [-50, -25, 0, 25, 50] {
            let q = libm::sqrt((72 * 72 - v * v) as f64) as i64;
            self.line(p.key, 4, &[(256 + v, 231 - q), (256 + v, 231 + q)]);
            self.line(p.key, 4, &[(256 - q, 231 + v), (256 + q, 231 + v)]);
        }
        self.ellipse(p.light, 229, 182, 23, 7);
        self.rect(p.dark, 143, 338, 226, 35);
        self.rect(p.spot, 153, 344, 206, 8);
    }
    fn reef(&mut self) {
        let p = self.pal;
        // Curved bathymetry contours, brass sonar fittings and striped fish.
        for side in [-1, 1] {
            let x = |u: i64| 246 + side * u;
            for i in 0..11 {
                let mut path = Vec::new();
                for v in 0..57 {
                    let d = libm::sin(v as f64 * 0.17 + i as f64 * 0.18);
                    path.push((x(86 + 6 * i + (d * 13.) as i64), 247 + v * 10));
                }
                self.line(
                    if i % 3 == 1 {
                        mix(p.key, p.dark, 165)
                    } else {
                        p.shade
                    },
                    1,
                    &path,
                );
            }
            for i in 0..25 {
                let y = 492 + (i * 47) % 281;
                let px = x(55 + (i * 67) % 81);
                self.circle(px, y, 3 + i % 7, 1, p.key, 135);
            }
            for i in 0..4 {
                let y = 790 + i * 15;
                self.line(
                    if i % 2 == 0 { p.key } else { p.spot },
                    4,
                    &[(x(47), y), (x(90), y - 21), (x(124), y - 17)],
                );
            }
            for i in 0..3 {
                let y = 704 + i * 25;
                let u = 69 + i * 18;
                self.poly(
                    p.spot,
                    &[(x(u + 19), y), (x(u + 36), y - 12), (x(u + 36), y + 10)],
                );
                self.ellipse(p.light, x(u), y, 23, 10);
                for j in [-3, 8] {
                    self.line(p.spot, 5, &[(x(u + j), y - 8), (x(u + j + 3), y + 8)]);
                }
                self.disc(p.dark, x(u - 13), y, 3);
            }
        }
        for (x, y) in [(154, 636), (246, 558), (338, 636)] {
            for i in 0..24 {
                let t = i as f64 / 24.;
                self.line(
                    if i % 3 == 0 { p.spot } else { p.key },
                    3,
                    &[radial(x, y, 45, t), radial(x, y, 55, t)],
                );
            }
            self.emblem(x, y, 44);
        }
        self.caption("BONUS", 246, 636, 2, p.light, p.dark);
        self.caption("25K", 246, 657, 2, p.key, p.dark);
        self.emblem(246, 280, 46);
    }

    pub(super) fn vignette(&mut self, era: Era) {
        match era {
            Era::Fair => self.fairground(),
            Era::Garden => self.garden(),
            Era::Solar => self.solar(),
            Era::Post => self.mail(),
            Era::Ocean => self.ocean(),
        }
    }
    pub(super) fn historical_field(&mut self, era: Era, layout: &pin_core::LayoutManifest) {
        let p = self.pal;
        if era == Era::Fair {
            // Individually streaked maple strips under the brass nails.
            for x in 0..512 {
                self.rect(
                    mix(p.key, p.shade, ((x * 97 + x * x) % 72) as u8),
                    x,
                    0,
                    1,
                    1070,
                );
                if x % 67 == 0 {
                    self.rect(p.shade, x, 0, 2, 1070);
                }
                for i in 0..4 {
                    let y = (x * x + 37 * i + 133 * x) % 1070;
                    self.rect(mix(p.key, p.shade, 91), x, y, 1, (i * 19 + 3 * x) % 93);
                }
            }
        } else {
            self.sky(p.dark, p.shade, 1070);
        }
        let d = self.density();
        let mut stamp_art = Plate::scaled(p, 384, d as u32).with(self.look);
        stamp_art.vignette(era);
        // Upper panel is deliberately quiet behind the score band.
        for s in [-1, 1] {
            let x = |v: i64| 235 + v * s;
            for i in 0..4 {
                let d = i * 9;
                self.line(
                    [p.dark, p.key, p.spot, p.dark][i as usize],
                    5,
                    &[
                        (x(201 - d), 920),
                        (x(224 - d), 279),
                        (x(218 - d), 144),
                        (x(172 - d), 83),
                        (x(72 - d), 46),
                        (235, 39 + d),
                    ],
                );
            }
        }
        match era {
            Era::Fair => {
                stamp(
                    &mut self.img,
                    &stamp_art.img,
                    [0, 92, 512, 270],
                    [48, 50, 379, 210].map(|v| v * d),
                    178,
                );
                // The title ribbon crosses this medallion below the last
                // row of pegs, leaving the pin bed free of lettering.
                self.emblem(235, 597, 65);
                self.spark(235, 597, 45);
                for (x, n) in [(175, "10"), (235, "25"), (295, "50")] {
                    self.emblem(x, 771, 29);
                    self.caption(n, x, 771, 2, p.light, p.dark);
                }
                for post in &layout.posts {
                    let [x, y] = post.position.map(|v| v as i64);
                    if (5..465).contains(&x) && (0..1070).contains(&y) {
                        for (r, ink) in [(14, p.dark), (12, p.light), (10, p.spot), (7, p.shade)] {
                            self.disc(ink, x, 1070 - y, r);
                        }
                    }
                }
                for side in [-1, 1] {
                    let x = |d: i64| 235 + side * d;
                    for i in 0..5 {
                        let d = 8 * i;
                        self.line(
                            if i % 2 == 0 { p.spot } else { p.dark },
                            2,
                            &[(x(190 - d), 283), (x(156 - d), 340), (x(189 - d), 361)],
                        );
                        self.line(
                            p.spot,
                            2,
                            &[(x(194 - d), 482), (x(146 - d), 550), (x(194 - d), 630)],
                        );
                        self.line(
                            p.dark,
                            2,
                            &[(x(45 + d), 747), (x(100 + d), 683), (x(163 + d), 683)],
                        );
                    }
                    self.line(p.spot, 3, &[(x(156), 691), (x(45), 857), (x(45), 926)]);
                    for r in 0..6 {
                        self.line(
                            p.dark,
                            2,
                            &[(x(198), 898 + r * 6), (x(83 + r * 6), 898 + r * 6)],
                        );
                    }
                }
                for x in [78, 392] {
                    self.emblem(x, 804, 57);
                    self.spark(x, 804, 32);
                }
            }
            Era::Garden => {
                for s in [-1, 1] {
                    for i in 0..14 {
                        let y = 127 + i * 56;
                        let x = 235 + s * (175 + ((i * 29) % 21));
                        self.line(p.light, 3, &[(x, y), (235 + s * 139, y + 92)]);
                        self.rose(x, y, 17 + i % 3 * 4);
                    }
                }
                for s in [-1, 1] {
                    let x = |d: i64| 235 + s * d;
                    self.line(p.key, 5, &[(x(100), 760), (x(80), 820), (x(0), 863)]);
                    for i in 0..4 {
                        self.rose(x(76 - i * 18), 813 + i * 12, 15);
                        self.line(
                            p.shade,
                            7,
                            &[(x(44), 264), (x(90 + i * 11), 298), (x(115 + i * 12), 349)],
                        );
                    }
                    self.bell(x(99), 311, 32);
                    self.rose(x(47), 100, 19);
                }
                for (x, y) in [(135, 462), (235, 342), (335, 462)] {
                    self.emblem(x, y, 53);
                }
                self.emblem(235, 645, 101);
                self.bell(235, 653, 75);
                for x in [125, 345] {
                    self.rose(x, 729, 42);
                }
                for (x, c) in [(115, "1"), (235, "2"), (355, "3")] {
                    self.emblem(x, 185, 43);
                    self.caption(c, x, 185, 5, p.light, p.dark);
                }
                self.caption("GARDEN BONUS", 235, 791, 3, p.key, p.dark);
            }
            Era::Solar | Era::Post | Era::Ocean => {
                for i in 0..24 {
                    let y = 57 + i * 36;
                    for s in [-1, 1] {
                        let x = 235 + s * (129 + (i * 13) % 80);
                        self.spark(x, y, 3 + (i % 6));
                    }
                }
                if era == Era::Ocean {
                    stamp(
                        &mut self.img,
                        &stamp_art.img,
                        [0, 89, 512, 287],
                        [70, 30, 346, 199].map(|v| v * d),
                        255,
                    );
                    self.reef();
                    for s in [-1, 1] {
                        let x = 235 + s * 185;
                        for i in 0..13 {
                            self.emblem(x, 260 + i * 43, 17);
                        }
                    }
                } else {
                    for s in [-1, 1] {
                        for i in 0..7 {
                            let x = |d: i64| 235 + s * (d - i * 8);
                            self.line(
                                if i % 2 == 0 { p.key } else { p.spot },
                                4,
                                &[
                                    (x(212), 130),
                                    (x(92), 256),
                                    (x(212), 401),
                                    (x(212), 602),
                                    (x(111), 820),
                                ],
                            );
                        }
                    }
                    stamp(
                        &mut self.img,
                        &stamp_art.img,
                        [0, 98, 512, 264],
                        [47, 471, 377, 222].map(|v| v * d),
                        255,
                    );
                    if era == Era::Post {
                        for row in 0..3 {
                            for i in 0..32 {
                                let j = (11 * i + 17 * row) % 32;
                                let x = 18 + 14 * i;
                                let y = if row == 0 {
                                    221
                                } else if row == 1 {
                                    902
                                } else {
                                    705
                                };
                                let h = 18 + (j * j) % 76;
                                self.rect(
                                    if row == 2 {
                                        p.dark
                                    } else {
                                        mix(p.shade, p.dark, 130)
                                    },
                                    x,
                                    y - h,
                                    14,
                                    h,
                                );
                                for z in (y - h + 3..y - 1).step_by(9) {
                                    self.rect(
                                        if i % 2 == 0 { p.light } else { p.key },
                                        x + 4,
                                        z,
                                        4,
                                        3,
                                    );
                                }
                            }
                        }
                        self.line(p.spot, 5, &[(85, 820), (398, 847)]);
                        self.line(p.key, 3, &[(135, 848), (319, 864)]);
                    } else {
                        for i in 0..14 {
                            let x = 36 + 30 * i;
                            self.line(
                                if i % 3 == 0 { p.key } else { p.spot },
                                3,
                                &[(235, 104), (x, 206)],
                            );
                            self.line(p.key, 2, &[(235, 795), (x, 909)]);
                        }
                        self.emblem(235, 147, 61);
                        self.spark(235, 147, 36);
                        for row in 0..6 {
                            self.line(p.shade, 4, &[(55, 822 + row * 16), (408, 822 + row * 16)]);
                        }
                        // Only Solar Relay has a separate multiplier bank. Night
                        // Post prints its route names at the three physical lamps
                        // in the layout pass, including Depot below the skyline.
                        for (x, code) in [100, 235, 370].into_iter().zip(["1X", "3X", "5X"]) {
                            self.emblem(x, 301, 57);
                            // The caps project up the table across each dial.
                            // Hang the multiplier plaque below its rubber foot.
                            self.rect(p.key, x - 22, 354, 44, 28);
                            self.rect(p.dark, x - 20, 356, 40, 24);
                            self.caption(code, x, 368, 3, p.light, p.dark);
                        }
                    }
                    if era == Era::Post {
                        self.caption("NIGHT MAIL", 235, 83, 3, p.light, p.dark);
                    } else {
                        self.caption("SOLAR BONUS", 235, 760, 3, p.light, p.dark);
                    }
                }
            }
        }
        for i in 0..17 {
            let y = 115 + i * 53;
            self.line(p.dark, 9, &[(479, y + 11), (492, y), (505, y + 11)]);
            self.line(
                if i % 3 == 0 { p.spot } else { p.light },
                4,
                &[(479, y + 11), (492, y), (505, y + 11)],
            );
        }
        for i in 0..4 {
            self.line(
                if i % 2 == 0 { p.dark } else { p.key },
                4,
                &[(16, 960 + i * 6), (470, 960 + i * 6)],
            );
        }
    }
}
