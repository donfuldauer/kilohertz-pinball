//! Original two- and three-ink ticket borders and small table emblems.
use super::{Image, Ink, PAPER};
const GOLD: Ink = [255, 178, 55];
const RED: Ink = [188, 39, 26];

pub(super) fn stock(img: &mut Image, motif: &str, spot: Ink) {
    let w = i64::from(img.width);
    img.fill_rect(0, 0, w, 400, PAPER, 255);
    // Sparse warm fibres in an otherwise clean uncoated sheet.
    let mut seed = 0x90de911bu32;
    for _ in 0..620 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let x = i64::from(seed >> 16) % w;
        let y = i64::from(seed & 65535) % 400;
        img.fill_rect(x, y, x + 3, y + 1, [116, 82, 42], 41);
    }
    let early = matches!(motif, "penny_fair" | "bell_garden");
    let air = motif == "night_post";
    // The outer 12 pixels are reserved for the cabinet palette trim.
    for (s, t) in [(17, 4), (24, 2)] {
        if air && s == 17 {
            for x in (18..w - 28).step_by(32) {
                for y in [19, 380] {
                    img.line(
                        x,
                        y + 3,
                        x + 8,
                        y - 3,
                        5,
                        if x % 64 == 18 { RED } else { spot },
                        255,
                    );
                }
            }
            continue;
        }
        // Mitred corners sit inside the four physical clips.
        let d = if early { 30 } else { 14 };
        for x in [s, w - s] {
            img.line(x, s + d, x, 400 - s - d, t, spot, 255);
            for y in [s, 400 - s] {
                let dx = if x == s { d } else { -d };
                let dy = if y == s { d } else { -d };
                img.line(x + dx, y, x, y + dy, t, spot, 255);
            }
        }
        for y in [s, 400 - s] {
            img.line(s + d, y, w - s - d, y, t, spot, 255);
        }
    }
}

pub(super) fn mark(img: &mut Image, motif: &str, spot: Ink) {
    match motif {
        "circuit" => {
            for j in 0..4 {
                for i in 0..6 {
                    let x = 65 + i * 20 - j * 6;
                    let y = 45 + j * 19 + [4, 0, -2, 0, 4, 6][i as usize];
                    for k in 0..19 {
                        img.fill_rect(
                            x - k / 3,
                            y + k,
                            x - k / 3 + 20,
                            y + k + 1,
                            if (i + j) % 2 == 0 {
                                PAPER
                            } else {
                                [24, 25, 31]
                            },
                            255,
                        );
                    }
                }
            }
        }
        "dots" => {
            img.circle(122, 83, 45, 0, GOLD, 255);
            for y in [72, 84, 96] {
                img.fill_rect(52, y, 113, y + 3, PAPER, 255);
            }
            // Delta wing, stabilisers, swept white fuselage.
            for d in 0..42 {
                for y in [84 - d, 84 + d] {
                    img.fill_rect(116 - d / 2, y, 155 - 4 * d / 3, y + 1, PAPER, 255);
                    if d < 21 {
                        img.fill_rect(78 - d / 2, y, 105 - 3 * d / 2, y + 1, PAPER, 255);
                    }
                    if d < 8 {
                        img.fill_rect(80, y, 202 - 4 * d, y + 1, PAPER, 255);
                    }
                }
            }
            img.line(156, 84, 175, 84, 4, spot, 255);
        }
        "atomic" => {
            for s in [-1, 1] {
                // A pair of crossed elliptical orbits.
                for x in -59..=59 {
                    for y in -41..=41 {
                        let a = 2 * x + s * y;
                        let b = 2 * y - s * x;
                        if (15000..=21000).contains(&(a * a + 10 * b * b)) {
                            img.blend(123 + x, 82 + y, PAPER, 255);
                        }
                    }
                }
            }
            img.circle(123, 82, 11, 0, GOLD, 255);
            img.circle(73, 107, 7, 0, GOLD, 255);
        }
        "geometric" => {
            for x in [76, 123, 170] {
                let y = if x == 123 { 84 } else { 63 };
                img.line(x, y, x, y + 41, 4, PAPER, 255);
            }
            for x in [76, 170] {
                img.line(123, 42, x, 63, 4, GOLD, 255);
                for y in [84, 125] {
                    img.line(123, y, x, y - 21, 4, PAPER, 255);
                }
            }
        }
        "penny_fair" => {
            img.circle(129, 84, 44, 4, spot, 255);
            for (a, b) in [(0, 44), (22, 38), (38, 22), (44, 0), (38, -22), (22, -38)] {
                img.line(129 - a, 84 - b, 129 + a, 84 + b, 2, spot, 255);
                for s in [-1, 1] {
                    img.circle(129 + s * a, 84 + s * b, 7, 0, spot, 255);
                }
            }
            for x in [94, 164] {
                img.line(x, 132, 129, 84, 4, spot, 255);
            }
            img.circle(129, 84, 8, 0, spot, 255);
        }
        "bell_garden" => {
            img.circle(127, 51, 13, 5, spot, 255);
            img.circle(127, 118, 12, 0, spot, 255);
            img.circle(127, 85, 32, 0, spot, 255);
            for y in 0..35 {
                let r = 32 + y * y / 65;
                img.fill_rect(127 - r, 82 + y, 127 + r, 83 + y, spot, 255);
            }
            img.fill_rect(78, 107, 176, 110, PAPER, 255);
            for x in [67, 187] {
                img.circle(x, 71, 10, 4, spot, 255);
            }
        }
        "solar_relay" => {
            for (x, r) in [(116, 44), (143, 33), (168, 22)] {
                img.circle(x, 83, r, 0, GOLD, 255);
            }
            for y in (74..132).step_by(10) {
                img.fill_rect(67, y, 194, y + 4, spot, 255);
            }
        }
        "night_post" => {
            img.fill_rect(79, 52, 182, 115, PAPER, 255);
            for x in [79, 182] {
                img.line(x, 55, 130, 91, 4, RED, 255);
            }
            for y in [67, 81, 95] {
                img.fill_rect(47, y, 73, y + 3, PAPER, 255);
            }
        }
        "deep_current" => {
            for r in [29, 43, 57] {
                img.circle(104, 110, r, 7, PAPER, 255);
                img.circle(104, 110, r - 8, 2, [86, 208, 196], 255);
            }
            img.fill_rect(42, 136, 177, 169, PAPER, 255);
            img.fill_rect(42, 108, 177, 136, spot, 255);
            img.circle(122, 97, 26, 0, spot, 255);
            img.circle(163, 66, 11, 4, PAPER, 255);
            img.circle(182, 92, 6, 3, PAPER, 255);
            img.fill_rect(55, 117, 179, 120, PAPER, 255);
        }
        _ => unreachable!(),
    }
}

// Deep Current uses an opaque teal ground with knocked-out type.
// Separate the ink densities before tinting, retaining glyph coverage.
pub(super) fn reverse(img: &mut Image) {
    let w = i64::from(img.width);
    for (i, p) in img.data.chunks_exact_mut(3).enumerate() {
        let (x, y) = (i as i64 % w, i as i64 / w);
        let red = i64::from(p[0]);
        // The ink with more blue than red is the spot plate. Account
        // for the slight blue tint in the black type and the warm paper.
        let ink = (252 - red).clamp(0, 234);
        let aqua = ((i64::from(p[2]) - red + 32 - 52 * ink / 234) * 3).clamp(0, ink);
        let glow = (x + y * 2) * 12 / w;
        let ground = [5, 38 + glow, 62 + glow];
        let teal = [93, 215, 210];
        for c in 0..3 {
            p[c] = ((ground[c] * (234 - ink) + teal[c] * aqua + i64::from(PAPER[c]) * (ink - aqua))
                / 234) as u8;
        }
    }
    for (x, y, r) in [
        (58, 307, 57),
        (100, 236, 14),
        (170, 288, 22),
        (223, 230, 32),
        (847, 300, 102),
        (775, 153, 37),
        (931, 131, 18),
        (990, 202, 62),
    ] {
        img.circle(x, y, r, 3, [99, 241, 243], 50);
        img.circle(
            x - r / 3,
            y - r / 2,
            (r / 10).max(2),
            0,
            [117, 255, 255],
            58,
        );
    }
}
