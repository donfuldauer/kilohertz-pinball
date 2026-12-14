//! Two-colour letterpress on warm stock. The print area is 100 px high at
//! the cabinet kit's native 1 px/mm. Keep strokes aligned with pixel edges
//! even when the cabinet changes width.
use super::super::poster::paths;
use super::{Image, Pal};
type RGBInk = [u8; 3];

struct Card {
    spot: RGBInk,
    awards: [(&'static str, &'static str); 3],
    rules: [&'static str; 3],
}

fn edition(title: &str, motif: &str) -> Option<Card> {
    Some(match (title, motif) {
        ("APEX CIRCUIT", "circuit") => Card {
            spot: [175, 39, 16],
            awards: [
                ("LIT LANE", "10K X BALL"),
                ("COMBO", "UP TO 5X"),
                ("JACKPOT", "5K - 50K"),
            ],
            rules: ["3 RAMPS LIGHT", "OVERDRIVE READY", "ACTION TO COLLECT"],
        },
        ("SKY DECK", "dots") => Card {
            spot: [54, 57, 154],
            awards: [
                ("SKILL LOOP", "+5,000"),
                ("RAMP", "25,000"),
                ("FULL BANK", "+1,000"),
            ],
            rules: ["ACTION FOR BRIDGE", "NEWTON + 3 DROPS", "VUK FOR OVERDRIVE"],
        },
        ("FEATURE LAB", "atomic") => Card {
            spot: [0, 103, 103],
            awards: [
                ("ORBIT", "5,000"),
                ("VUK LANE", "100"),
                ("2 ORBITS", "EXTRA BALL"),
            ],
            rules: ["ACTION PICKS MODE", "SHOOT LIT ARROW", "VUK TO THE BACKBOX"],
        },
        ("PENNY FAIR", "penny_fair") => Card {
            spot: [144, 44, 24],
            awards: [("LEFT", "10"), ("CENTER", "25"), ("RIGHT", "50")],
            rules: ["PULL TO PLUNGE", "LET THE PINS GUIDE", "AIM FOR THE RIGHT"],
        },
        ("BELL GARDEN", "bell_garden") => Card {
            spot: [162, 31, 73],
            awards: [
                ("EACH BELL", "100"),
                ("ALL THREE", "+500"),
                ("BANK", "RESETS"),
            ],
            rules: ["RING ALL 3 BELLS", "LIGHT EACH FLOWER", "COLLECT THE BONUS"],
        },
        ("SOLAR RELAY", "solar_relay") => Card {
            spot: [129, 37, 69],
            awards: [("RELAY", "1K X MULT"), ("BANK", "+5,000"), ("LIMIT", "5X")],
            rules: ["HIT RELAY TARGETS", "COMPLETE THE BANK", "RAISE MULTIPLIER"],
        },
        ("NIGHT POST", "night_post") => Card {
            spot: [25, 68, 110],
            awards: [
                ("ROUTE LEG", "5,000"),
                ("DELIVERY", "+25,000"),
                ("LEGS", "3"),
            ],
            rules: ["SHOOT IN ORDER", "DEPOT LINE POST", "DELIVER THE MAIL"],
        },
        ("DEEP CURRENT", "deep_current") => Card {
            spot: [12, 88, 102],
            awards: [
                ("TOWER", "1K - 4K"),
                ("CORAL BELL", "2,500"),
                ("ALL THREE", "+25,000"),
            ],
            rules: ["ACTION OPENS GATE", "SHOOT CENTRE", "FLIP IN THE DEEP"],
        },
        ("GREY BOX", "geometric") => Card {
            spot: [150, 35, 62],
            awards: [("RAMP", "10,000"), ("VUK", "2,500"), ("DROP TARGET", "750")],
            rules: ["SHOOT LEFT LOOP", "CLIMB THE RAMP", "POWERBALL DOUBLES"],
        },
        _ => return None,
    })
}

const INK: RGBInk = [21, 26, 41];
const PAPER: RGBInk = [252, 244, 220];

// Print condensed capitals with a six-sample grid on both axes. Shared
// master outlines with the glass, with upright numerals and punctuation
// cut specifically for the price sheets. Counters remain open in 14 px.
fn glyph(c: char) -> &'static str {
    match c {
        '0' => "30030b3e7eaba37030",
        '3' => "032080a2a58737 87a9ac8e2e0b",
        '5' => "a0000787a9ac8e2e0b",
        '+' => "17a7 515d",
        ',' => "5b5d3f",
        _ => paths(c),
    }
}

fn width(t: &str) -> i64 {
    t.chars()
        .map(|c| if c == ' ' || c == ',' { 7 } else { 12 })
        .sum::<i64>()
        - 2
}

fn type_line(img: &mut Image, text: &str, mut x: i64, y: i64, ink: RGBInk) {
    for c in text.chars() {
        let mut mask = [0u8; 72 * 96];
        for path in glyph(c).split_whitespace() {
            let mut coords = path.chars().map(|v| v.to_digit(16).unwrap() as i32);
            let mut prev: Option<(i32, i32)> = None;
            while let (Some(u), Some(v)) = (coords.next(), coords.next()) {
                let (tx, ty) = (6 + u * 5, 6 + v * 5);
                if let Some((a, b)) = prev {
                    let n = (tx - a).abs().max((ty - b).abs()).max(1);
                    for i in 0..=n {
                        let px = a + (tx - a) * i / n;
                        let py = b + (ty - b) * i / n;
                        for oy in -5..=5 {
                            for ox in -5..=5 {
                                if ox * ox + oy * oy <= 31 {
                                    mask[((py + oy) * 72 + px + ox) as usize] = 1;
                                }
                            }
                        }
                    }
                }
                prev = Some((tx, ty));
            }
        }
        let dest = x - if c == ',' { 3 } else { 0 };
        for j in 0..16 {
            for i in 0..12 {
                let mut count = 0;
                for row in 0..6 {
                    let k = (j * 6 + row) * 72 + i * 6;
                    count += mask[k..k + 6].iter().sum::<u8>();
                }
                if count > 0 {
                    img.blend(
                        dest + i as i64,
                        y + j as i64,
                        ink,
                        (u16::from(count) * 255 / 36) as u8,
                    );
                }
            }
        }
        x += if c == ' ' || c == ',' { 7 } else { 12 };
    }
}

pub(super) fn proof(img: &mut Image, title: &str, motif: &str, score: bool, p: Pal) -> bool {
    let Some(card) = edition(title, motif) else {
        return false;
    };
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    if w < 257 || h != 100 {
        return false;
    }
    let spot = card.spot;
    img.fill_rect(2, 2, w - 2, h - 2, PAPER, 255);
    img.fill_rect(6, 6, w - 6, 30, if score { INK } else { spot }, 255);
    for y in [33, 92] {
        img.fill_rect(7, y, w - 7, y + 1, INK, 255);
    }
    // Reproduce the printed tariff. Credits are not consumed in free play.
    let heading = if !score {
        title
    } else {
        match motif {
            "penny_fair" => "1 CENT",
            "bell_garden" => "10 CENTS",
            "solar_relay" => "25 CENTS",
            "night_post" => "50 CENTS",
            _ => "FREE PLAY",
        }
    };
    if matches!(motif, "penny_fair" | "bell_garden") {
        for (margin, ink) in [(2, [157, 109, 44]), (4, spot)] {
            for y in [margin, h - margin - 1] {
                img.fill_rect(margin, y, w - margin, y + 1, ink, 255);
            }
            for x in [margin, w - margin - 1] {
                img.fill_rect(x, margin, x + 1, h - margin, ink, 255);
            }
        }
    }
    type_line(img, heading, 12, 11, PAPER);
    let tag = if score { "3 BALLS" } else { "RULES" };
    let right = |t: &str| w - 12 - width(t);
    let x = right(tag);
    img.fill_rect(x - 6, 8, w - 8, 28, if score { spot } else { INK }, 255);
    type_line(img, tag, x, 11, PAPER);
    for i in 0..3 {
        let y = 38 + i as i64 * 19;
        if score {
            let (item, points) = card.awards[i];
            type_line(img, item, 12, y, INK);
            let lead = 16 + width(item);
            for dx in (lead..right(points) - 4).step_by(5) {
                img.fill_rect(dx, y + 10, dx + 2, y + 12, p.c1, 255);
            }
            type_line(img, points, right(points), y, spot);
        } else {
            img.fill_rect(9, y - 1, 24, y + 15, spot, 255);
            type_line(img, ["1", "2", "3"][i], 11, y, PAPER);
            let rule = card.rules[i];
            type_line(img, rule, 30, y, INK);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_reference_card_fits_its_type_area() {
        for (title, motif) in [
            ("APEX CIRCUIT", "circuit"),
            ("SKY DECK", "dots"),
            ("FEATURE LAB", "atomic"),
            ("DEEP CURRENT", "deep_current"),
            ("PENNY FAIR", "penny_fair"),
            ("SOLAR RELAY", "solar_relay"),
            ("NIGHT POST", "night_post"),
            ("BELL GARDEN", "bell_garden"),
            ("GREY BOX", "geometric"),
        ] {
            let card = edition(title, motif).unwrap();

            for rule in card.rules {
                assert!(width(rule) <= 257 - 38, "{rule}");
            }
            for (item, points) in card.awards {
                assert!(width(item) + width(points) + 32 <= 257, "{item} {points}");
            }
        }
        assert!(edition("CUSTOM", "atomic").is_none());
    }
}
