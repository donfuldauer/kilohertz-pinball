//! Two-colour letterpress on warm stock. The print area is 100 px high at
//! the cabinet kit's native 1 px/mm. Keep strokes aligned with pixel edges
//! even when the cabinet changes width.
use super::{Image, Pal};
use crate::fonts::{FONT_5X7, blit_text};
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

fn type_line(img: &mut Image, text: &str, x: i64, y: i64, scale: u32, ink: RGBInk) {
    let w = FONT_5X7.text_width(text) * scale;
    let h = FONT_5X7.height() * scale;
    let mut mask = vec![0; (w * h) as usize];
    blit_text(FONT_5X7, text, &mut mask, w, h, 0, 0, scale, 255);
    for (i, &v) in mask.iter().enumerate() {
        if v != 0 {
            img.blend(
                x + (i as u32 % w) as i64,
                y + (i as u32 / w) as i64,
                ink,
                255,
            );
        }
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
    let heading = if score { "FREE PLAY" } else { title };
    type_line(img, heading, 12, 11, 2, PAPER);
    let tag = if score { "3 BALLS" } else { "RULES" };
    let right = |t: &str| w - 12 - i64::from(FONT_5X7.text_width(t)) * 2;
    let x = right(tag);
    img.fill_rect(x - 6, 8, w - 8, 28, if score { spot } else { INK }, 255);
    type_line(img, tag, x, 11, 2, PAPER);
    for i in 0..3 {
        let y = 38 + i as i64 * 19;
        if score {
            let (item, points) = card.awards[i];
            type_line(img, item, 12, y, 2, INK);
            let lead = 16 + i64::from(FONT_5X7.text_width(item)) * 2;
            for dx in (lead..right(points) - 4).step_by(5) {
                img.fill_rect(dx, y + 10, dx + 2, y + 12, p.c1, 255);
            }
            type_line(img, points, right(points), y, 2, spot);
        } else {
            img.fill_rect(9, y - 1, 24, y + 15, spot, 255);
            type_line(img, ["1", "2", "3"][i], 11, y, 2, PAPER);
            let rule = card.rules[i];
            let scale = if i64::from(FONT_5X7.text_width(rule)) * 2 <= w - 38 {
                2
            } else {
                1
            };
            type_line(
                img,
                rule,
                29,
                y + if scale == 2 { 0 } else { 3 },
                scale,
                INK,
            );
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
            ("GREY BOX", "geometric"),
        ] {
            let card = edition(title, motif).unwrap();
            let width = |s: &str| FONT_5X7.text_width(s) * 2;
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
