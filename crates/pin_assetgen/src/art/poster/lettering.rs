//! Sloping, bevelled racing capitals. Stroke paths on a ten by fourteen
//! grid allow a title to fit the sign without changing its light mask.
use super::*;
use crate::art::look::pen::Mask;
use crate::fonts::FONT_5X7;

// Each pair encodes x and y in hexadecimal. A break starts a new stroke.
fn paths(c: char) -> &'static str {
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

/// Paints `mask` with a vertical blend from `top` to `bottom` between
/// rows `y0` and `y1` of the target (RGB only; other layers paint white).
fn paint_ramp(img: &mut Image, mask: &Mask, at: [i64; 2], top: Ink, bottom: Ink, rows: [i64; 2]) {
    if img.color != ColorType::Rgb {
        mask.paint(img, at[0], at[1], WHITE, 255);
        return;
    }
    let w = i64::from(mask.w);
    let span = (rows[1] - rows[0]).max(1);
    for (i, &v) in mask.data.iter().enumerate() {
        if v == 0 {
            continue;
        }
        let (x, y) = (at[0] + i as i64 % w, at[1] + i as i64 / w);
        let t = ((y - rows[0]) * 255 / span).clamp(0, 255) as u8;
        img.blend(x, y, mix(top, bottom, t), v);
    }
}

/// Draws `text` centred on `centre` in `hand` at cap height `cap` pixels,
/// no wider than `max_w`, in `fg` over an `outline` keyline `keyline`
/// pixels wide. Returns the inked bounds `[x0, y0, x1, y1)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hand_caption(
    img: &mut Image,
    hand: Hand,
    text: &str,
    centre: [i64; 2],
    cap: f64,
    max_w: f64,
    fg: Ink,
    outline: Option<(Ink, i64)>,
) -> [i64; 4] {
    let s = pen::fit(hand, text, cap, max_w);
    hand_caption_shaped(img, hand, &s, centre, fg, outline)
}

/// Draws the shaped line `s` in `hand` centred on `centre`, as
/// [`hand_caption`] does.
pub(crate) fn hand_caption_shaped(
    img: &mut Image,
    hand: Hand,
    s: &pen::Shape,
    centre: [i64; 2],
    fg: Ink,
    outline: Option<(Ink, i64)>,
) -> [i64; 4] {
    let k = s.cap / 10.0;
    let lean = s.cap * s.slant;
    let ox = centre[0] as f64 - (s.width + lean) / 2.0;
    let oy = centre[1] as f64 - s.cap / 2.0;
    let pad = (4.0 * k + 4.0 + s.reach) as i64 + outline.map_or(0, |o| o.1);
    let area = [
        libm::floor(ox) as i64 - pad,
        libm::floor(oy) as i64 - pad,
        libm::ceil(ox + s.width + lean) as i64 + pad,
        libm::ceil(oy + s.cap * 1.35) as i64 + pad,
    ];
    let inked = pen::ink(hand, s, ox, oy, area);
    if let Some((ink, r)) = outline {
        inked.body.grow(r).paint(img, area[0], area[1], ink, 255);
    }
    if let Some(glow) = &inked.glow
        && hand == Hand::Neon
    {
        glow.paint(img, area[0], area[1], fg, 70);
    }
    inked.body.paint(img, area[0], area[1], fg, 255);
    if let Some(line) = &inked.line
        && hand == Hand::Neon
    {
        line.paint(img, area[0], area[1], mix(fg, WHITE, 150), 200);
    }
    inked.body.bounds().map_or(area, |b| {
        [
            area[0] + b[0],
            area[1] + b[1],
            area[0] + b[2],
            area[1] + b[3],
        ]
    })
}

impl Plate {
    /// The wordmark in the table's own hand, inside the top 104 rows.
    fn styled_wordmark(&mut self, title: &str) {
        let hand = self.look.title;
        let text: String = title.chars().take(24).collect();
        let text = hand.cased(&text, true);
        let d = self.density();
        let df = d as f64;
        if text.trim().is_empty() {
            return;
        }
        let opts = pen::Opts {
            small: self.small,
            min_gap_px: 0.0,
        };
        let shape = pen::fit_with(hand, &text, 56.0 * df, 466.0 * df, opts);
        // Drop shadows and outlines shrink with the lettering's form.
        let depth = if self.small { d.max(2) / 2 } else { d };
        let lean = shape.cap * shape.slant;
        let ox = (512.0 * df - shape.width - lean) / 2.0;
        let oy = 52.0 * df - shape.cap / 2.0;
        // The showcard arc: the middle rides high.
        let shape = if hand == Hand::Tuscan {
            let mut s = shape;
            for p in s.strokes.iter_mut().flatten() {
                let dx = (p[0] + ox) / df - 256.0;
                p[1] += (dx * dx / 4200.0 - 6.0) * df;
            }
            s
        } else {
            shape
        };
        let area = [0, 0, 512 * d, 104 * d];
        let inked = pen::ink(hand, &shape, ox, oy, area);
        let pal = self.pal;
        let rgb = self.img.color == ColorType::Rgb;
        let at = [0, 0];
        let rows = [libm::floor(oy) as i64, libm::ceil(oy + shape.cap) as i64];
        if !rgb {
            inked.body.paint(&mut self.img, 0, 0, WHITE, 255);
            return;
        }
        let body = &inked.body;
        match hand {
            Hand::Speed => {
                // Speed lines run in from the left at the cut heights.
                let k = shape.cap / 10.0;
                for (j, y) in [5.8, 7.6, 9.2].into_iter().enumerate() {
                    let y = (oy + y * k) as i64;
                    let x1 = (ox + k * (3.0 - j as f64)) as i64;
                    let x0 = (12 + 26 * j as i64) * d;
                    self.img.fill_rect(x0, y - d, x1, y + d, pal.key, 255);
                }
                body.grow(d)
                    .paint(&mut self.img, 5 * d, 4 * d, pal.dark, 255);
                body.grow(d).paint(&mut self.img, 0, 0, pal.dark, 255);
                paint_ramp(&mut self.img, body, at, pal.light, pal.key, rows);
            }
            Hand::Instrument => {
                body.grow(3 * d).paint(&mut self.img, 0, 0, pal.dark, 255);
                body.grow(2 * d).paint(&mut self.img, 0, 0, pal.key, 255);
                body.paint(&mut self.img, 0, 0, pal.light, 255);
                // Panel screws either side of the legend.
                for x in [ox - 18.0 * df, ox + shape.width + 18.0 * df] {
                    let (x, y) = (x as i64, (oy + shape.cap / 2.0) as i64);
                    self.img.circle(x, y, 6 * d, 0, pal.dark, 255);
                    self.img.circle(x, y, 5 * d, 0, pal.key, 255);
                    self.img.fill_rect(
                        x - 3 * d,
                        y - d / 2,
                        x + 3 * d,
                        y + d / 2 + 1,
                        pal.dark,
                        255,
                    );
                }
            }
            Hand::Stencil => {
                if let Some(g) = &inked.glow {
                    g.paint(&mut self.img, 0, 0, pal.dark, 150);
                }
                body.paint(&mut self.img, 0, 0, pal.light, 255);
            }
            Hand::Tuscan => {
                let shade = body.grow(d);
                for i in 1..=6 * depth {
                    shade.paint(&mut self.img, i, i, pal.dark, 255);
                }
                shade.paint(&mut self.img, 0, 0, pal.dark, 255);
                let face = if self.small { pal.light } else { pal.spot };
                body.paint(&mut self.img, 0, 0, face, 255);
                if let Some(line) = &inked.line {
                    let mut l = line.clone();
                    l.cut(&{
                        let mut outside = body.clone();
                        for v in &mut outside.data {
                            *v = 255 - *v;
                        }
                        outside
                    });
                    l.paint(&mut self.img, 0, 0, pal.light, 255);
                }
            }
            Hand::Brush => {
                // A brushed swash under the name.
                let y = oy + shape.cap * 1.12;
                let mut swash = Mask::new(512 * d as u32, 104 * d as u32);
                let pts: Vec<[f64; 2]> = (0..=40)
                    .map(|i| {
                        let t = f64::from(i) / 40.0;
                        let x = ox + shape.width * (0.06 + 0.9 * t);
                        [x, y + 4.0 * df * libm::sin(t * 6.0)]
                    })
                    .collect();
                pen::ink_path(&mut swash, &pts, pen::Nib::pen(4.0 * df, 1.4 * df, -30.0));
                swash.paint(&mut self.img, 0, 0, pal.spot, 255);
                body.paint(&mut self.img, 3 * d, 3 * d, pal.dark, 190);
                body.paint(&mut self.img, 0, 0, pal.light, 255);
            }
            Hand::Inline => {
                body.grow(4 * d).paint(&mut self.img, 0, 0, pal.dark, 255);
                body.grow(4 * d)
                    .paint(&mut self.img, 4 * d, 4 * d, pal.spot, 255);
                body.grow(4 * d).paint(&mut self.img, 0, 0, pal.dark, 255);
                body.paint(&mut self.img, 0, 0, pal.key, 255);
            }
            Hand::Neon => {
                if let Some(g) = &inked.glow {
                    g.paint(&mut self.img, 0, 0, pal.spot, 80);
                    g.grow(4 * d).paint(&mut self.img, 0, 0, pal.spot, 40);
                }
                if let Some(core) = &inked.line {
                    core.paint(&mut self.img, 0, 0, mix(pal.spot, WHITE, 90), 170);
                }
                body.paint(&mut self.img, 0, 0, mix(pal.spot, WHITE, 200), 255);
            }
            Hand::Ripple => {
                body.paint(&mut self.img, 0, 5 * d, pal.dark, 220);
                paint_ramp(&mut self.img, body, at, pal.light, pal.key, rows);
                // Bubbles drifting up from the last letter.
                let x = (ox + shape.width) as i64 + 10 * d;
                for (i, r) in [5i64, 3, 4, 2].into_iter().enumerate() {
                    let y = (oy as i64) + 34 * d - 11 * d * i as i64;
                    self.img.circle(
                        x + 4 * d * (i as i64 % 2),
                        y,
                        r * d,
                        d.max(1),
                        pal.light,
                        230,
                    );
                }
            }
            _ => body.paint(&mut self.img, 0, 0, pal.light, 255),
        }
    }

    pub(super) fn wordmark(&mut self, print: Print, title: &str) {
        if self.look.title != Hand::Legacy {
            self.styled_wordmark(title);
            return;
        }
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
