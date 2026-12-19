//! Continuous playfield prints. The artwork occupies the whole board,
//! leaving the insert rings and lane arrows for the measured layout pass.
use super::*;

impl Print {
    pub(crate) fn playfield(
        self,
        img: &mut Image,
        meta: &TableMeta,
        layout: &pin_core::LayoutManifest,
        density: u32,
        look: Look,
    ) {
        let mut p = Plate {
            img: Image::new(512 * density, 1070 * density, ColorType::Rgb),
            pal: self.inks(meta),
            look,
            small: false,
        };
        if let Print::Historical(era) = self {
            p.historical_field(era, layout);
            p.soften();
            stamp(
                img,
                &p.img,
                [0, 0, 512, 1070],
                [0, 0, img.width.into(), img.height.into()],
                255,
            );
            return;
        }
        let Palette {
            dark,
            key,
            spot,
            light,
            shade,
        } = p.pal;
        p.sky(dark, mix(shade, dark, 106), 1070);
        for sign in [-1i64, 1] {
            let x = |d: i64| 244 + sign * d;
            // Continuous outline with screened tracks around the slingshots.
            for i in 0..7 {
                let c = [dark, spot, dark, key, dark, light, dark][i as usize];
                let y = i * 7;
                p.line(
                    c,
                    5,
                    &[
                        (x(230 - y), 0),
                        (x(230 - y), 238),
                        (x(125 - y), 376),
                        (x(125 - y), 438),
                        (x(225 - y), 562),
                        (x(225 - y), 736),
                        (x(49), 925 - y),
                    ],
                );
                p.line(c, 4, &[(x(225 - y), 856), (x(85), 995 - y), (x(85), 1070)]);
            }
            for i in 0..5 {
                let y = i * 17;
                p.line(
                    mix(key, dark, 95),
                    5,
                    &[(x(128), 944 + y), (x(167), 903 + y), (x(224), 903 + y)],
                );
            }
        }
        p.burst(self);
        match self {
            Print::Race => p.track(),
            Print::Flight => p.runway(),
            Print::Lab => p.reactor(),
            Print::Historical(_) => return,
        }
        p.instruments(self);
        // Backlit pips along the shooter guide and flipper well.
        for i in 0..19 {
            p.line(
                if i % 4 == 0 { light } else { spot },
                4,
                &[(476, 85 + 48 * i), (489, 74 + 48 * i), (502, 85 + 48 * i)],
            );
        }
        for sign in [-1i64, 1] {
            for i in 0..10 {
                let x = 244 + sign * (32 + i * 17);
                let y = 925 - i * 17;
                p.disc(dark, x, y, 10);
                p.disc(if i % 3 == 0 { light } else { key }, x, y, 6);
                p.disc(dark, x, y, 3);
            }
        }
        p.soften();
        stamp(
            img,
            &p.img,
            [0, 0, 512, 1070],
            [0, 0, img.width.into(), img.height.into()],
            255,
        );
    }
}

impl Plate {
    fn track(&mut self) {
        let Palette {
            dark,
            key,
            spot,
            light,
            shade,
        } = self.pal;
        // Tachometer dial over a pair of receding lanes.
        for x in [124, 297] {
            for i in 0..12 {
                let y = i * 36;
                self.line(spot, 3, &[(x, y), (x, y + 18)]);
            }
        }
        for (r, c) in [
            (146, dark),
            (141, key),
            (134, dark),
            (123, shade),
            (86, dark),
        ] {
            self.disc(c, 244, 215, r);
        }
        for i in 0..45 {
            let a = 2.45 + i as f64 * 0.103;
            let at = |r: f64| {
                (
                    244 + (r * libm::cos(a)) as i64,
                    215 + (r * libm::sin(a)) as i64,
                )
            };
            self.line(
                if i >= 34 { key } else { WHITE },
                if i % 5 == 0 { 6 } else { 2 },
                &[at(if i % 5 == 0 { 92.0 } else { 109.0 }), at(120.0)],
            );
        }
        self.poly(key, &[(211, 243), (231, 201), (349, 157), (253, 227)]);
        self.disc(spot, 244, 215, 20);
        self.disc(dark, 244, 215, 14);
        // Two bands of chequered silk under the front and rear wings.
        for y in [450, 735] {
            for i in 0..23 {
                for j in 0..5 {
                    let p = |a: i64, b: i64| (a * 22 - b * 6, y + ((a % 12) - 6).pow(2) + b * 14);
                    self.poly(
                        if (i + j) % 2 == 0 {
                            mix(WHITE, shade, 68)
                        } else {
                            dark
                        },
                        &[p(i, j), p(i + 1, j), p(i + 1, j + 1), p(i, j + 1)],
                    );
                }
            }
        }
        // Open-wheel racer from overhead. Twin tyre marks follow the slings.
        for side in [-1i64, 1] {
            let x = |dx| 244 + side * dx;
            for i in 0..4 {
                self.line(
                    [key, light, key, spot][i as usize],
                    6,
                    &[
                        (x(51 + i * 10), 693),
                        (x(51 + i * 10), 791),
                        (x(26 + i * 10), 841),
                        (x(26 + i * 10), 864),
                    ],
                );
            }
            for y in [504, 675] {
                self.line(dark, 23, &[(244, y), (x(76), y + 28)]);
                self.line(spot, 5, &[(244, y), (x(76), y + 28)]);
                for (w, h, c) in [(26, 44, dark), (20, 40, shade), (14, 40, dark)] {
                    self.rect(c, x(84) - w, y - h, 2 * w, 2 * h);
                }
                for i in 0..5 {
                    self.line(
                        spot,
                        2,
                        &[(x(65), y - 35 + i * 13), (x(77), y - 27 + i * 13)],
                    );
                }
            }
            self.poly(
                dark,
                &[
                    (244, 469),
                    (x(28), 470),
                    (x(32), 537),
                    (x(69), 562),
                    (x(67), 626),
                    (x(38), 695),
                    (244, 719),
                ],
            );
            self.poly(
                key,
                &[
                    (244, 472),
                    (x(16), 476),
                    (x(19), 538),
                    (x(62), 568),
                    (x(56), 614),
                    (x(28), 691),
                    (244, 696),
                ],
            );
            self.line(light, 6, &[(x(15), 536), (x(54), 574), (x(49), 599)]);
            self.poly(
                WHITE,
                &[(x(21), 554), (x(43), 580), (x(44), 603), (x(21), 652)],
            );
        }
        for (y, w) in [(455, 117), (722, 90)] {
            self.rect(dark, 244 - w, y - 17, w * 2, 34);
            self.rect(key, 247 - w, y - 12, w * 2 - 6, 24);
            self.rect(light, 250 - w, y - 9, 2 * w - 12, 6);
        }
        self.ellipse(dark, 244, 607, 27, 54);
        self.ellipse(spot, 244, 599, 18, 30);
        self.ellipse(WHITE, 237, 591, 5, 16);
        self.rect(WHITE, 239, 475, 10, 76);
    }

    fn runway(&mut self) {
        let Palette {
            dark,
            key,
            light,
            shade,
            spot,
        } = self.pal;
        // Planet and the sunrise above a layered alpine horizon.
        self.disc(spot, 244, 236, 142);
        self.disc(light, 244, 236, 135);
        for i in 0..10 {
            self.rect(mix(shade, spot, 113), 100, 209 + 13 * i, 289, 3 + i);
        }
        for y in [0, 48, 89] {
            let ink = if y == 0 {
                shade
            } else if y == 48 {
                mix(key, shade, 102)
            } else {
                dark
            };
            self.poly(
                ink,
                &[
                    (0, 212 + y),
                    (83, 178 + y),
                    (140, 251 + y),
                    (205, 219 + y),
                    (291, 304 + y),
                    (366, 202 + y),
                    (421, 261 + y),
                    (512, 178 + y),
                    (512, 379),
                    (0, 379),
                ],
            );
        }
        for i in 0..70 {
            let x = 23 + i * 89 % 454;
            let y = 16 + i * 29 % 340;
            if (x - 244i64).pow(2) + (y - 236i64).pow(2) > 145 * 145 {
                if i % 5 == 0 {
                    self.spark(x, y, 7)
                } else {
                    self.disc(WHITE, x, y, 1)
                }
            }
        }
        // Two swept wings bank over the city. The plume splits behind the
        // engines into parallel ribbons all the way to the flippers.
        for s in [-1i64, 1] {
            let x = |d| 244 + s * d;
            for i in 0..8 {
                let c = [dark, key, spot, shade, WHITE, spot, key, dark][i as usize];
                self.line(
                    c,
                    6,
                    &[
                        (x(8 + i * 5), 664),
                        (x(8 + i * 5), 706),
                        (x(94 + i * 5), 792),
                        (x(108 + i * 5), 845),
                    ],
                );
            }
            self.poly(
                dark,
                &[
                    (244, 444),
                    (x(37), 548),
                    (x(180), 655),
                    (x(180), 694),
                    (x(31), 653),
                    (x(94), 726),
                    (x(84), 741),
                    (244, 711),
                ],
            );
            self.poly(
                WHITE,
                &[
                    (244, 464),
                    (x(29), 550),
                    (x(171), 658),
                    (x(171), 684),
                    (x(20), 638),
                    (x(80), 721),
                    (x(80), 731),
                    (244, 691),
                ],
            );
            self.poly(spot, &[(x(27), 567), (x(155), 660), (x(27), 626)]);
            self.poly(
                key,
                &[(x(121), 624), (x(168), 660), (x(168), 678), (x(141), 667)],
            );
            self.poly(shade, &[(x(23), 647), (x(68), 716), (x(24), 692)]);
            self.rect(dark, x(21) - 13, 660, 26, 36);
            self.rect(key, x(21) - 9, 666, 18, 27);
            self.rect(WHITE, x(21) - 4, 691, 8, 38);
            self.spark(x(168), 658, 12);
        }
        self.ellipse(dark, 244, 556, 23, 52);
        self.ellipse(key, 244, 548, 16, 36);
        self.line(WHITE, 5, &[(235, 531), (235, 554)]);
        self.line(spot, 7, &[(244, 619), (244, 702)]);
        for y in 0..5 {
            let d = self.density();
            self.img.chevron(
                244 * d,
                (776 + y * 25) * d,
                (45 - y * 6) * d,
                4 * d,
                light,
                255,
            );
        }
    }

    fn reactor(&mut self) {
        let Palette {
            dark,
            key,
            spot,
            light,
            shade,
        } = self.pal;
        for s in [-1i64, 1] {
            let x = |d| 244 + s * d;
            for n in 0..8 {
                let d = 32 + n * 15;
                let y = 270 + n * 12;
                self.line(
                    if n % 2 == 0 { spot } else { key },
                    3,
                    &[
                        (x(d), 0),
                        (x(d), y - 86),
                        (x(85 + d), y),
                        (x(85 + d), y + 143),
                    ],
                );
                self.disc(dark, x(d), y - 85, 10);
                self.disc(light, x(d), y - 85, 6);
            }
            // Coil stacks and low-voltage tracing along the slings.
            for n in 0..12 {
                self.ellipse(dark, x(189), 504 + 16 * n, 37, 11);
                self.ellipse(shade, x(189), 501 + 16 * n, 34, 7);
                self.ellipse(key, x(189), 499 + 16 * n, 27, 3);
            }
            let arc = [
                (x(189), 492),
                (x(124), 562),
                (x(140), 526),
                (x(78), 590),
                (x(99), 546),
                (244, 588),
            ];
            self.line(shade, 13, &arc);
            self.line(WHITE, 4, &arc);
            for i in 0..4 {
                let path = [
                    (x(190 - i * 12), 704),
                    (x(190 - i * 12), 741),
                    (x(47), 884 - i * 12),
                ];
                self.line(key, 3, &path);
                self.disc(spot, x(47), 884 - i * 12, 5);
            }
        }
        // The containment globe above, and a glowing atom over the main field.
        for (r, c) in [
            (125, dark),
            (116, light),
            (110, key),
            (99, dark),
            (86, shade),
        ] {
            self.disc(c, 244, 203, r);
        }
        for i in 0..6 {
            let a = f64::from(i) * core::f64::consts::PI / 3.0;
            let at = |r: f64, b: f64| {
                (
                    244 + (r * libm::cos(a + b)) as i64,
                    203 + (r * libm::sin(a + b)) as i64,
                )
            };
            self.line(
                key,
                5,
                &[
                    at(83., 0.),
                    at(58., 0.27),
                    at(67., 0.44),
                    at(29., 0.31),
                    at(0., 0.),
                ],
            );
        }
        self.disc(WHITE, 244, 203, 24);
        for n in 0..3 {
            let a = n as f64 * core::f64::consts::PI / 3.;
            let mut track = Vec::new();
            for i in 0..=88 {
                let b = f64::from(i) * core::f64::consts::TAU / 88.;
                let x = 146. * libm::cos(b);
                let y = 52. * libm::sin(b);
                track.push((
                    244 + (x * libm::cos(a) - y * libm::sin(a)) as i64,
                    604 + (y * libm::cos(a) + x * libm::sin(a)) as i64,
                ));
            }
            self.line(dark, 11, &track);
            self.line(key, 6, &track);
            let (x, y) = track[51];
            self.disc(dark, x, y, 19);
            self.disc(spot, x, y, 14);
            self.spark(x - 4, y - 5, 8);
        }
        for (r, c) in [(49, dark), (44, spot), (32, light), (26, WHITE)] {
            self.disc(c, 244, 604, r);
        }
    }
}
