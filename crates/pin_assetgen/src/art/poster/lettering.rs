//! Sloping, bevelled racing capitals. Stroke paths on a ten by fourteen
//! grid allow a title to fit the sign without changing its light mask.
use super::*;
use crate::fonts::FONT_5X7;

// Each pair encodes x and y in hexadecimal. A break starts a new stroke.
pub(in super::super) fn paths(c: char) -> &'static str {
    match c {
        'A' => "0e042080a4ae 08a8",
        'B' => "000e8eaca9870787a5a28000",
        'C' => "a28020020c2e8eac",
        'D' => "0e0080a2ac8e0e",
        'E' => "a0000eae 0787",
        'F' => "a0000e 0787",
        'G' => "a28020020c2e8eaca777",
        'H' => "000e a0ae 07a7",
        'I' => "1090 505e 1e9e",
        'J' => "a0ac8e2e0c09",
        'K' => "000e a009 46ae",
        'L' => "000eae",
        'M' => "0e0057a0ae",
        'N' => "0e00aea0",
        'O' => "20020c2e8eaca28020",
        'P' => "0e0080a2a58707",
        'Q' => "20020c2e8eaca28020 69ae",
        'R' => "0e0080a2a58707 57ae",
        'S' => "a2802002052787a9ac8e2e0c",
        'T' => "00a0 505e",
        'U' => "000c2e8eaca0",
        'V' => "005ea0",
        'W' => "000e57aea0",
        'X' => "00ae 0ea0",
        'Y' => "0057a0 575e",
        'Z' => "00a00eae",
        '0' => "20020c2e8eaca28020 0ca2",
        '1' => "12505e 1e9e",
        '2' => "022080a2a587090eae",
        '3' => "022080a2a58737 87a9ac8e2e0c",
        '4' => "0008a8 808e",
        '5' => "a0000787a9ac8e2e0c",
        '6' => "a28020020c2e8eaca98707",
        '7' => "00a0353e",
        '8' => "872705022080a2a587a9ac8e2e0c0927",
        '9' => "0c2e8eaca28020020527a7",
        '-' => "17a7",
        _ => "",
    }
}

impl Plate {
    pub(super) fn wordmark(&mut self, print: Print, title: &str) {
        let title = super::super::display_text(title);
        let d = self.density();
        let n = title.chars().count() as i64;
        if n == 0 {
            return;
        }
        if n > 16 || title.chars().any(|c| c != ' ' && paths(c).is_empty()) {
            let scale = super::super::fit_scale(FONT_5X7, &title, 466, 6);
            let w = i64::from(FONT_5X7.text_width(&title) * scale);
            self.img.text(
                FONT_5X7,
                &title,
                (512 - w) / 2 * d,
                28 * d,
                scale * d as u32,
                WHITE,
                if self.img.color == ColorType::Rgb {
                    self.pal.dark
                } else {
                    BLACK
                },
            );
            return;
        }
        let w = (462 / n).min(65);
        let h = (w * 5 / 4).min(64);
        let upright = matches!(
            print,
            Print::Historical(Era::Garden | Era::Fair | Era::Solar)
        );
        let mut strokes = Vec::new();
        for (i, c) in title.chars().enumerate() {
            for path in paths(c).split_whitespace() {
                let coords: Vec<_> = path
                    .chars()
                    .map(|s| i64::from(s.to_digit(16).unwrap()))
                    .collect();
                let mut pts = Vec::new();
                for pair in coords.chunks_exact(2) {
                    let x = (512 - w * n) / 2
                        + w * i as i64
                        + (w * pair[0]) / 15
                        + if upright {
                            4
                        } else {
                            ((14 - pair[1]) * h) / 64
                        };
                    let dx = (x - 256).abs();
                    let y = 22
                        + pair[1] * h / 14
                        + match print {
                            Print::Historical(Era::Fair) => dx * dx / 4000 - 6,
                            Print::Historical(Era::Garden) => dx / 20 - 4,
                            _ => 0,
                        };
                    pts.push((x, y));
                }
                strokes.push(pts);
            }
        }
        let weight = (w / if upright { 6 } else { 5 }).max(3);
        if self.img.color == ColorType::Rgb {
            for (ink, offset, extra) in [
                (self.pal.dark, 7, 10),
                (self.pal.key, 6, 5),
                (self.pal.dark, 0, 5),
            ] {
                for line in &strokes {
                    let shifted: Vec<_> = line
                        .iter()
                        .map(|&(x, y)| (x - offset / 2, y + offset))
                        .collect();
                    self.line(ink, weight + extra, &shifted);
                }
            }
        }
        let stride = 512 * d;
        let mut letters = Image::new(stride as u32, 104 * d as u32, ColorType::Gray);
        for path in strokes {
            for edge in path.windows(2) {
                let ((x, y), (a, b)) = (edge[0], edge[1]);
                stroke(
                    &mut letters,
                    (x * d, y * d),
                    (a * d, b * d),
                    weight * d,
                    WHITE,
                );
            }
        }
        for (i, &v) in letters.data.iter().enumerate() {
            if v == 0 {
                continue;
            }
            let x = i as i64 % stride;
            let row = i as i64 / stride;
            let y = row / d;
            let tint = if self.img.color != ColorType::Rgb || letters.data[i - stride as usize] == 0
            {
                WHITE
            } else if y < 22 + h / 2 {
                mix(WHITE, self.pal.light, 65)
            } else {
                mix(
                    self.pal.key,
                    WHITE,
                    ((y - 22 - h / 2) * 6).clamp(0, 180) as u8,
                )
            };
            self.img.blend(x, row, tint, 255);
        }
    }
}

/// Reuse the cut-stroke capitals for shot names. Fit the existing 5 × 7
/// registration cell and advance. Keep the bitmap fallback for arbitrary
/// custom glyphs, including underscores and punctuation.
pub(in super::super) fn caption(
    img: &mut Image,
    text: &str,
    [x, y]: [i64; 2],
    scale: u32,
    ink: Ink,
    outline: Ink,
) -> bool {
    if text.chars().any(|c| c != ' ' && paths(c).is_empty()) {
        return false;
    }
    let k = i64::from(scale);
    for (color, width) in [(outline, 2 * k), (ink, k)] {
        for (i, c) in text.chars().enumerate() {
            for stroke in paths(c).split_whitespace() {
                let mut prev = None;
                for pair in stroke.as_bytes().chunks_exact(2) {
                    let unit = |b: u8| i64::from((b as char).to_digit(16).unwrap());
                    let u = x + 6 * k * i as i64 + k / 2 + unit(pair[0]) * 4 * k / 10;
                    let v = y + k / 2 + unit(pair[1]) * 6 * k / 14;
                    if let Some((a, b)) = prev {
                        super::stroke(img, (a, b), (u, v), width, color);
                    }
                    prev = Some((u, v));
                }
            }
        }
    }
    true
}
