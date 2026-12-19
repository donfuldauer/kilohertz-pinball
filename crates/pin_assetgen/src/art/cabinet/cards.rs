//! Stock print editions. Price medallions are decorative denominations.
//! All games are free play. Copy follows each table's rules.lua.
mod engraving;
mod styled;
mod typeface;
use super::{ColorType, Image};
use typeface::{Align::*, Face::*, line};

type Ink = [u8; 3];
const BLACK: Ink = [18, 25, 38];
const PAPER: Ink = [252, 244, 220];

struct Card {
    code: &'static str,
    spot: Ink,
    price: Option<&'static str>,
    scores: [(&'static str, &'static str); 3],
    rules: [(&'static str, &'static str); 3],
}

fn edition(title: &str, motif: &str) -> Option<Card> {
    Some(match (title, motif) {
        ("APEX CIRCUIT", "circuit") => Card {
            code: "AC-01",
            spot: [169, 30, 16],
            price: None,
            scores: [
                ("Lit skill lane", "10,000 × BALL"),
                ("Combo", "UP TO 5×"),
                ("Apex Jackpot", "5,000 – 50,000"),
            ],
            rules: [
                ("OVERDRIVE", "Make 3 ramps or 5 combo steps."),
                ("JACKPOT", "Press ACTION when ready, unless saving."),
                ("SAVE", "Solo? ACTION within 3 sec. of an inlane."),
            ],
        },
        ("SKY DECK", "dots") => Card {
            code: "SD-02",
            spot: [26, 52, 118],
            price: None,
            scores: [
                ("Skill loop in 1.6 sec.", "+5,000"),
                ("Left ramp", "25,000"),
                ("Complete drop bank", "+1,000"),
            ],
            rules: [
                ("BRIDGE", "Press ACTION. Take the left ramp in 8 sec."),
                ("REACTOR", "Hit the Newton ball and all 3 drops."),
                ("OVERDRIVE", "Press ACTION when ready for multiball."),
            ],
        },
        ("FEATURE LAB", "atomic") => Card {
            code: "FL-03",
            spot: [0, 88, 95],
            price: None,
            scores: [
                ("Mode start", "2,000"),
                ("Orbit in 3 sec.", "5,000"),
                ("Two orbits", "EXTRA BALL"),
            ],
            rules: [
                ("MODES", "Press ACTION to choose a mode."),
                ("GLO-BALL", "Select Glo-Ball. Hit bumpers 2 then 3."),
                ("ORBIT", "Bottom to top. One extra ball per game."),
            ],
        },
        ("GREY BOX", "geometric") => Card {
            code: "GB-04",
            spot: [92, 33, 64],
            price: None,
            scores: [
                ("Drop target", "750"),
                ("Orbit top", "5,000"),
                ("Ramp", "10,000"),
            ],
            rules: [
                ("LAUNCH", "Press LAUNCH to send the ball upfield."),
                ("BALL TWO", "Watch for the ceramic Powerball."),
                ("DOUBLE", "Pass the Powerball by the magnet for 2×."),
            ],
        },
        ("PENNY FAIR", "penny_fair") => Card {
            code: "PF-11",
            spot: [125, 48, 19],
            price: Some("1¢"),
            scores: [
                ("Left channel", "10"),
                ("Centre channel", "25"),
                ("Right channel", "50"),
            ],
            rules: [
                ("First", "Press START for a new game."),
                ("Then", "Press LAUNCH for each ball."),
                ("Watch", "The pins guide your ball. No flippers!"),
            ],
        },
        ("BELL GARDEN", "bell_garden") => Card {
            code: "BG-12",
            spot: [135, 24, 60],
            price: Some("10¢"),
            scores: [
                ("Each bell", "100"),
                ("All three bells", "+500"),
                ("Three fresh bells", "+500"),
            ],
            rules: [
                ("Serve", "Press START, then LAUNCH."),
                ("Ring", "Strike each of the three bells on one ball."),
                ("Repeat", "Ring all three again for another bonus."),
            ],
        },
        ("SOLAR RELAY", "solar_relay") => Card {
            code: "SR-13",
            spot: [133, 42, 20],
            price: Some("25¢"),
            scores: [
                ("Target base value", "1,000"),
                ("Complete bank", "+5,000"),
                ("Target multiplier", "UP TO 5×"),
            ],
            rules: [
                ("RELAY", "Knock down all 3 targets."),
                ("BOOST", "Each bank raises the target multiplier."),
                ("REPEAT", "Clear the bank again to build up to 5×."),
            ],
        },
        ("NIGHT POST", "night_post") => Card {
            code: "NP-14",
            spot: [23, 53, 98],
            price: Some("50¢"),
            scores: [
                ("Each correct stop", "5,000"),
                ("Full route", "3 STOPS"),
                ("Delivery bonus", "+25,000"),
            ],
            rules: [
                ("PICK UP", "Start the route at DEPOT."),
                ("DELIVER", "Hit LINE, then POST to deliver the mail."),
                ("RESTART", "Out of order? Start again from DEPOT."),
            ],
        },
        ("DEEP CURRENT", "deep_current") => Card {
            code: "DC-15",
            spot: [5, 75, 103],
            price: None,
            scores: [
                ("Tower", "1,000 – 4,000"),
                ("Coral bell", "2,500"),
                ("All three bells", "+25,000"),
            ],
            rules: [
                ("GATE", "Press ACTION or hit the tower."),
                ("DIVE", "Shoot through the centre gate."),
                ("CORAL", "Use the lower flippers to ring all 3 bells."),
            ],
        },
        _ => return None,
    })
}

fn prices(img: &mut Image, motif: &str, card: &Card) {
    let w = i64::from(img.width);
    let spot = card.spot;
    let col = w * 35 / 100;
    if let Some(coin) = card.price {
        // A denomination on the original-style ticket, distinct from
        // the operating terms printed immediately underneath.
        let cx = col / 2 + 22;
        line(
            img,
            "ORIGINAL PRICE",
            [55, 47, col - 65, 21],
            spot,
            Bold,
            Center,
        );
        img.circle(cx, 141, 62, 4, spot, 255);
        img.circle(cx, 141, 55, 2, spot, 255);
        line(img, coin, [cx - 47, 120, 94, 42], spot, Display, Center);
        line(
            img,
            "FREE PLAY",
            [55, 232, col - 65, 38],
            BLACK,
            Display,
            Center,
        );
        line(img, "3 BALLS", [55, 299, col - 65, 38], spot, Bold, Center);
    } else {
        img.fill_rect(39, 44, col, 302, spot, 255);
        line(img, "FREE", [53, 67, col - 28, 55], PAPER, Slanted, Center);
        line(img, "PLAY", [53, 139, col - 28, 55], PAPER, Slanted, Center);
        img.fill_rect(60, 218, col - 21, 221, PAPER, 255);
        line(
            img,
            "3 BALLS",
            [57, 243, col - 36, 37],
            PAPER,
            Display,
            Center,
        );
        line(
            img,
            "PRESS START",
            [54, 325, col - 28, 22],
            spot,
            Bold,
            Center,
        );
    }
    if motif == "penny_fair" {
        let width = (w - col - 75) / 3;
        line(
            img,
            "SCORE BY CHANNEL",
            [col + 30, 54, w - col - 93, 34],
            spot,
            Bold,
            Center,
        );
        for (i, (name, points)) in card.scores.iter().enumerate() {
            let x = col + 24 + i as i64 * width;
            img.fill_rect(x, 123, x + width - 9, 332, spot, 255);
            img.fill_rect(x + 5, 128, x + width - 14, 327, PAPER, 255);
            img.fill_rect(x, 123, x + width - 9, 188, spot, 255);
            line(img, name, [x + 8, 144, width - 25, 23], PAPER, Bold, Center);
            line(
                img,
                points,
                [x + 9, 220, width - 27, 75],
                spot,
                Display,
                Center,
            );
        }
        line(
            img,
            "PF-11  /  A",
            [col + 10, 345, w - col - 74, 16],
            spot,
            Book,
            Center,
        );
        return;
    }
    let left = col + 42;
    line(
        img,
        "SCORING",
        [left, 51, w - col - 245, 39],
        spot,
        Display,
        Left,
    );
    line(
        img,
        &format!("{}  /  A", card.code),
        [w - 221, 66, 166, 20],
        BLACK,
        Bold,
        Right,
    );
    img.fill_rect(left, 109, w - 52, 115, spot, 255);
    for (i, (shot, value)) in card.scores.iter().enumerate() {
        let y = 145 + 80 * i as i64;
        let width = w - left - 55;
        let a = line(
            img,
            shot,
            [left, y, width * 51 / 100, 34],
            BLACK,
            Bold,
            Left,
        );
        if card.price.is_some() {
            let x = w - 55 - width * 36 / 100;
            img.fill_rect(x, y - 13, w - 55, y + 50, spot, 255);
            line(
                img,
                value,
                [x + 9, y, w - 73 - x, 36],
                PAPER,
                Display,
                Center,
            );
            for j in (left + a + 14..x - 14).step_by(15) {
                img.circle(j, y + 28, 3, 0, BLACK, 230);
            }
        } else {
            line(
                img,
                value,
                [left + width * 56 / 100, y, width * 44 / 100, 35],
                spot,
                Display,
                Right,
            );
            if i < 2 {
                img.fill_rect(left, y + 55, w - 54, y + 57, BLACK, 140);
            }
        }
    }
}

fn directions(img: &mut Image, title: &str, motif: &str, card: &Card) {
    let w = i64::from(img.width);
    let early = matches!(motif, "penny_fair" | "bell_garden");
    let spot = card.spot;
    let ink = if early { spot } else { PAPER };
    if motif == "bell_garden" {
        engraving::mark(img, motif, spot);
        line(
            img,
            "Bell Garden",
            [227, 55, w - 515, 53],
            spot,
            Slanted,
            Left,
        );
        line(
            img,
            "BG-12  /  B",
            [w - 274, 66, 206, 25],
            spot,
            Bold,
            Right,
        );
        img.fill_rect(53, 143, w - 53, 146, spot, 255);
        for (i, (_, copy)) in card.rules.iter().enumerate() {
            let y = 171 + 68 * i as i64;
            for x in [76, w - 76] {
                img.circle(x, y + 17, 10, 4, spot, 255);
                img.circle(x, y + 17, 3, 0, spot, 255);
            }
            line(img, copy, [122, y, w - 244, 35], BLACK, Bold, Center);
        }
        return;
    }
    if !early {
        img.fill_rect(32, 30, w - 32, 136, spot, 255);
    }
    engraving::mark(img, motif, spot);
    let title = match motif {
        "penny_fair" => "Penny Fair",
        _ => title,
    };
    line(
        img,
        title,
        [221, 53, w - 554, 55],
        ink,
        if early { Bold } else { Slanted },
        Left,
    );
    line(
        img,
        "HOW TO PLAY",
        [w - 288, 55, 233, 25],
        ink,
        Display,
        Right,
    );
    line(
        img,
        &format!("{}  /  B", card.code),
        [w - 254, 94, 199, 18],
        ink,
        Bold,
        Right,
    );
    img.fill_rect(32, 143, w - 32, 147, spot, 255);
    for (i, (label, copy)) in card.rules.iter().enumerate() {
        let y = 175 + 68 * i as i64;
        line(
            img,
            label,
            [52, y, 197, 33],
            spot,
            if early { Slanted } else { Display },
            Left,
        );
        line(img, copy, [277, y, w - 330, 33], BLACK, Book, Left);
        if i < 2 && early {
            img.fill_rect(56, y + 54, w - 50, y + 56, spot, 150);
        }
    }
}

pub(super) fn proof(
    title: &str,
    motif: &str,
    score: bool,
    w: u32,
    h: u32,
    high: bool,
) -> Option<Image> {
    let card = edition(title, motif)?;
    if !(257..=512).contains(&w) || h != 100 {
        return None;
    }
    let mut img = Image::new(4 * w, 4 * h, ColorType::Rgb);
    engraving::stock(&mut img, motif, card.spot);
    if score {
        prices(&mut img, motif, &card);
    } else {
        directions(&mut img, title, motif, &card);
    }
    if motif == "deep_current" {
        engraving::reverse(&mut img);
    }
    Some(reduce(img, w, high))
}

/// A card in a table's own layout ([`styled`]); `None` without edition
/// copy for the table or at an unsupported size.
pub(super) fn styled_proof(
    title: &str,
    motif: &str,
    style: crate::art::look::Card,
    score: bool,
    w: u32,
    h: u32,
    high: bool,
) -> Option<Image> {
    let card = edition(title, motif)?;
    if !(257..=512).contains(&w) || h != 100 || style == crate::art::look::Card::Legacy {
        return None;
    }
    let mut img = Image::new(4 * w, 4 * h, ColorType::Rgb);
    styled::draw(&mut img, style, title, &card, score);
    Some(reduce(img, w, high))
}

/// The 4 × master, or (`high` false) each 4 × 4 footprint averaged for the
/// 1 px/mm kit.
fn reduce(img: Image, w: u32, high: bool) -> Image {
    if high {
        return img;
    }
    let h = img.height / 4;
    // One set of plates. Average each 4x4 footprint for the 1 px/mm kit.
    let mut small = Image::new(w, h, ColorType::Rgb);
    let stride = img.width as usize * 3;
    for (i, dst) in small.data.chunks_exact_mut(3).enumerate() {
        let first = (i / w as usize) * 4 * stride + (i % w as usize) * 12;
        for (c, channel) in dst.iter_mut().enumerate() {
            let mut sum = 0u16;
            for j in 0..4 {
                for x in 0..4 {
                    sum += u16::from(img.data[first + j * stride + x * 3 + c]);
                }
            }
            *channel = ((sum + 8) / 16) as u8;
        }
    }
    small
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
            for score in [true, false] {
                let master = proof(title, motif, score, 257, 100, true).unwrap();
                assert_eq!((master.width, master.height), (1028, 400));
                let native = proof(title, motif, score, 257, 100, false).unwrap();
                assert_eq!((native.width, native.height), (257, 100));
                // Each row must have substantial light and dark ink in
                // the body columns after reduction to the smallest stock
                // width. A dark heading or a border alone cannot pass.
                for y in [38, 55, 74] {
                    let mut values = Vec::new();
                    for row in y..y + 12 {
                        let base = row * 257;
                        for x in 107..241 {
                            let i = 3 * (base + x);
                            values.push(super::super::super::luma([
                                native.data[i],
                                native.data[i + 1],
                                native.data[i + 2],
                            ]));
                        }
                    }
                    values.sort_unstable();
                    let q = values.len() / 20;
                    assert!(
                        values[values.len() - 1 - q] - values[q] >= 100,
                        "{title} row {y}"
                    );
                }
            }
        }
        assert!(edition("CUSTOM", "atomic").is_none());
    }
}
