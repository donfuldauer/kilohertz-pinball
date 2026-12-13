//! Secondary colour plates. Work from back to front so centre shots,
//! arrows and printed legends always register on top of the illustration.
use super::*;

impl Plate {
    pub(super) fn burst(&mut self, edition: Print) {
        let Palette {
            key,
            shade,
            dark,
            light,
            spot,
        } = self.pal;
        // Offset rays and two interrupted instrument rings. Short rays
        // meet the outer track in the trough, long ones climb to the orbit.
        let center = (244, 593);
        for i in 0..52 {
            let a = i as f64 * core::f64::consts::TAU / 52.;
            let at = |radius: f64, angle: f64| {
                (
                    center.0 + (radius * libm::cos(a + angle)) as i64,
                    center.1 + (radius * libm::sin(a + angle)) as i64,
                )
            };
            let rgb = [key, shade, light, spot][i % 4];
            let r = (203 + (i * 67 % 119)) as f64;
            self.poly(
                mix(rgb, dark, if i % 3 == 0 { 82 } else { 157 }),
                &[center, at(r, 0.), at(r, 0.069)],
            );
            self.line(rgb, 2, &[at(126., 0.077), at(r, 0.083)]);
            if i % 2 == 0 {
                self.line(WHITE, 2, &[at(148., 0.), at(161., 0.)]);
            }
        }
        for (r, w, c) in [
            (154, 10, dark),
            (152, 2, light),
            (147, 2, spot),
            (124, 3, key),
        ] {
            self.img.circle(244, 593, r, w, c, 235);
        }
        for side in [-1i64, 1] {
            let x = |d| 244 + side * d;
            // Painted side panels. The two diagonal borders continue the
            // return guides, then bend back into the flipper well.
            for (width, color) in [
                (65, dark),
                (58, key),
                (51, dark),
                (45, mix(shade, spot, 108)),
            ] {
                self.line(
                    color,
                    width,
                    &[(x(186), 481), (x(211), 568), (x(211), 730), (x(124), 824)],
                );
            }
            for i in 0..9 {
                let y = 516 + i * 26;
                let d = (202 + i * 4).min(211);
                self.poly(
                    if i % 2 == 0 { light } else { key },
                    &[
                        (x(d - 19), y + 18),
                        (x(d), y),
                        (x(d + 18), y + 18),
                        (x(d), y + 11),
                    ],
                );
            }
            for (width, c) in [(29, dark), (23, light), (17, dark), (11, key)] {
                self.line(
                    c,
                    width,
                    &[(x(220), 35), (x(220), 257), (x(147), 343), (x(147), 404)],
                );
            }
            // Bordered housings below both slings.
            let points = [(x(225), 809), (x(214), 934), (x(103), 965), (x(138), 892)];
            self.poly(mix(shade, key, 85), &points);
            for (w, c) in [(12, dark), (7, spot), (2, WHITE)] {
                self.line(
                    c,
                    w,
                    &[points[0], points[1], points[2], points[3], points[0]],
                );
            }
            for i in 0..3 {
                self.line(
                    light,
                    4,
                    &[
                        (x(153 + i * 13), 901),
                        (x(144 + i * 13), 926),
                        (x(157 + i * 13), 920),
                    ],
                );
            }
        }
        if matches!(edition, Print::Flight) {
            // Downtown at sunset behind the tail. Thin roof aerials,
            // bands of lit windows and silhouettes in two depths.
            for layer in 0..2 {
                for i in 0..24 {
                    let x = 4 + 20 * i + layer * 7;
                    let h = 24 + (23 * i + 41 * layer) % 89;
                    let y = 778 + layer * 41 - h;
                    let wall = if layer == 0 {
                        mix(spot, shade, 130)
                    } else {
                        dark
                    };
                    self.rect(wall, x, y, 20, h);
                    self.rect(key, x, y, 3, h);
                    self.rect(wall, x + 7, y - 9, 7, 11);
                    self.rect(WHITE, x + 10, y - 16, 1, 12);
                    for row in 1..h / 7 {
                        for col in 0..3 {
                            if (i + row * 3 + col) % 5 < 3 {
                                self.rect(
                                    if layer == 0 { WHITE } else { light },
                                    x + 5 + 5 * col,
                                    y + row * 7,
                                    3,
                                    4,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    pub(super) fn instruments(&mut self, edition: Print) {
        let Palette {
            key,
            light,
            spot,
            dark,
            shade,
        } = self.pal;
        for side in [-1i64, 1] {
            let x = |d| 244 + side * d;
            // A pair of gauges set in the upper plastics. The needles are
            // fixed printed decoration, outside the switch indicator row.
            let (cx, cy) = (x(156), 155);
            for (r, c) in [
                (56, dark),
                (51, light),
                (47, shade),
                (40, dark),
                (34, mix(key, dark, 175)),
            ] {
                self.disc(c, cx, cy, r);
            }
            for i in 0..24 {
                let a = core::f64::consts::TAU * f64::from(i) / 24.;
                let at = |r: f64| {
                    (
                        cx + (r * libm::cos(a)) as i64,
                        cy + (r * libm::sin(a)) as i64,
                    )
                };
                self.line(
                    if i % 3 == 0 { light } else { WHITE },
                    2,
                    &[at(36.), at(if i % 3 == 0 { 47. } else { 42. })],
                );
            }
            match edition {
                Print::Flight => {
                    self.line(key, 3, &[(cx - 31, cy + 13), (cx + 28, cy - 14)]);
                    self.line(WHITE, 5, &[(cx - 19, cy), (cx + 19, cy)]);
                    self.line(light, 6, &[(cx, cy - 14), (cx, cy + 9)]);
                }
                Print::Race => {
                    self.poly(
                        key,
                        &[(cx - 8, cy + 6), (cx + 22, cy - 28), (cx + 4, cy + 8)],
                    );
                    self.disc(light, cx, cy, 7);
                }
                Print::Lab | Print::Historical(_) => {
                    self.poly(
                        light,
                        &[
                            (cx + 4, cy - 30),
                            (cx - 18, cy + 4),
                            (cx - 2, cy + 4),
                            (cx - 4, cy + 30),
                            (cx + 21, cy - 8),
                            (cx + 5, cy - 8),
                        ],
                    );
                }
            }
            for n in 0..5 {
                let y = 245 + n * 26;
                self.line(dark, 14, &[(x(127), y), (x(181), y - 19)]);
                self.line(
                    if n % 2 == 0 { key } else { spot },
                    8,
                    &[(x(127), y), (x(181), y - 19)],
                );
                self.spark(x(181), y - 19, 6);
            }
            if matches!(edition, Print::Flight) {
                // Riveted wing panels, jet nozzles and paired exhaust cones.
                self.line(dark, 3, &[(x(37), 603), (x(97), 637), (x(109), 661)]);
                self.line(shade, 4, &[(x(56), 632), (x(123), 653)]);
                for d in [38, 56, 74, 92] {
                    self.disc(dark, x(d), 603 + d / 2, 2);
                }
                self.ellipse(dark, x(63), 644, 12, 25);
                self.ellipse(key, x(63), 642, 8, 20);
                self.ellipse(WHITE, x(63), 636, 6, 7);
                self.poly(
                    light,
                    &[(x(10), 688), (x(32), 688), (x(52), 743), (x(21), 721)],
                );
                self.poly(WHITE, &[(x(15), 688), (x(27), 688), (x(34), 726)]);
            }
        }
    }
}
