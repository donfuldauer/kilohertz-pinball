//! Insert label tags, one design per house: the shape behind a shot name
//! printed under its insert, and the name in the label hand.

use super::Hand;
use super::pen::{Mask, Nib, Opts, Shape, fit_with, ink_path, overhang};
use super::trim::rounded;
use crate::art::{BLACK, Image, luma, mix};
use pin_core::fmath::max_f64;

type Ink = [u8; 3];

/// Ink and backing colour of a label's text for `house` and lamp `stroke`.
pub(crate) fn text_colours(house: Hand, stroke: Ink) -> (Ink, Ink) {
    match house {
        Hand::Speed => ([246, 246, 240], [14, 14, 18]),
        Hand::Instrument => ([232, 250, 255], [8, 20, 36]),
        Hand::Stencil => ([244, 240, 226], [10, 14, 30]),
        Hand::Tuscan => ([255, 238, 196], [140, 30, 22]),
        Hand::Brush => ([255, 242, 206], [18, 62, 50]),
        Hand::Inline => {
            // Light letters tinted by the lamp on a deep capsule.
            let light = mix(stroke, [255, 250, 230], 150);
            if luma(light) >= 150 {
                (light, [28, 10, 44])
            } else {
                ([255, 246, 226], [28, 10, 44])
            }
        }
        Hand::Neon => ([28, 26, 48], [246, 232, 196]),
        Hand::Ripple => ([34, 22, 6], [214, 170, 84]),
        _ => ([255, 255, 255], BLACK),
    }
}

/// Fills a mask of `poly` (even-odd) into `img` in `ink`.
fn fill(img: &mut Image, poly: &[[f64; 2]], ink: Ink) {
    crate::art::layout::fill_poly(img, poly, ink, &mut Vec::new());
}

fn stroke(img: &mut Image, path: &[[f64; 2]], r: f64, ink: Ink) {
    let mut m = Mask::new(img.width, img.height);
    ink_path(&mut m, path, Nib::round(r));
    m.paint(img, 0, 0, ink, 255);
}

/// Cap height and widest line, in pixels, of the text on a tag of `house`
/// for the text box `w` x `h` with `k` pixels per millimetre.
pub(crate) fn text_room(house: Hand, w: i64, h: i64, k: i64) -> (f64, f64) {
    let kf = k as f64;
    let width = (w + 10 * k) as f64;
    // Keep the shot name inside the tag, clear of its ornaments.
    let room = match house {
        // Clear of the leaning plate's edges.
        Hand::Speed => width - 8.0 * kf,
        Hand::Neon => width - 6.0 * kf,
        Hand::Ripple => width - 5.0 * kf,
        _ => width - 3.0 * kf,
    };
    ((h - 2 * k) as f64 * 0.92, room)
}

/// A label's text as `hand` prints it: in capitals, the size that reads
/// on an insert label (a hand's lower case is too small there).
pub(crate) fn label_case(hand: Hand, text: &str) -> String {
    hand.cased(text, false)
}

/// How much wider than its text box a tag may grow to keep its letters
/// at size.
const TAG_GROWTH: f64 = 1.15;

/// The shaped text of a label of `house` in `hand` (`text` already cased)
/// for the text box `w` x `h` with `k` pixels per millimetre: small text
/// with letters at least `min_gap` pixels apart, and how far the tag must
/// grow on each side to hold it.
pub(crate) fn label_shape(
    house: Hand,
    hand: Hand,
    text: &str,
    [w, h]: [i64; 2],
    k: i64,
    min_gap: f64,
) -> (Shape, f64) {
    let (cap, room) = text_room(house, w, h, k);
    let opts = Opts {
        small: true,
        min_gap_px: min_gap,
    };
    let s = fit_with(hand, text, cap, room * TAG_GROWTH, opts);
    let need = s.width + overhang(&s);
    (s, max_f64(0.0, need - room) / 2.0)
}

/// Draws the tag of `house` for the text box `[x, y, w, h]` (pixels) with
/// `k` pixels per millimetre (at least 1) and lamp colour `stroke`, then
/// the text in `hand` with letters at least `min_gap` pixels apart.
/// Returns the box the tag covers.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tag(
    img: &mut Image,
    house: Hand,
    hand: Hand,
    text: &str,
    [x, y, w, h]: [i64; 4],
    k: i64,
    stroke_ink: Ink,
    min_gap: f64,
) -> [i64; 4] {
    let stroke_ink = super::trim::off_lamp(stroke_ink);
    let (fg, back) = text_colours(house, stroke_ink);
    let kf = k as f64;
    let text = label_case(hand, text);
    let (shape, grow) = label_shape(house, hand, &text, [w, h], k, min_gap);
    let (x0, y0, x1, y1) = (
        (x - 5 * k) as f64 - grow,
        (y - 3 * k) as f64,
        (x + w + 5 * k) as f64 + grow,
        (y + h + 2 * k) as f64,
    );
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let th = y1 - y0;
    let need = shape.width + overhang(&shape);
    let mut keyline = None;
    // How far the tag reaches past `x0` and `x1` on each side.
    let mut side = match house {
        Hand::Tuscan => 5.0 * kf,
        Hand::Instrument => 4.0 * kf,
        Hand::Inline => 2.0 * kf + max_f64(0.0, 1.6 * th - (x1 - x0)) / 2.0,
        _ => kf,
    };
    match house {
        Hand::Speed => {
            // A slanted number plate; chevrons lead off its right end.
            let lean = 0.3 * th;
            let plate = [
                [x0 + lean, y0],
                [x1 + lean - 2.0 * kf, y0],
                [x1 - 2.0 * kf, y1],
                [x0, y1],
            ];
            fill(img, &plate, back);
            let mut edge = plate.to_vec();
            edge.push(plate[0]);
            stroke(img, &edge, 0.6 * kf, stroke_ink);
            for i in 0..2 {
                let bx = x1 + lean * 0.5 + (2.0 + 3.5 * f64::from(i)) * kf;
                stroke(
                    img,
                    &[
                        [bx - 2.0 * kf, y0 + 1.5 * kf],
                        [bx + 0.5 * kf, cy],
                        [bx - 2.0 * kf, y1 - 1.5 * kf],
                    ],
                    0.8 * kf,
                    stroke_ink,
                );
            }
        }
        Hand::Instrument => {
            let left = x0 - 3.0 * kf;
            let pill = rounded(left, y0, x1, y1, th / 2.0);
            fill(img, &pill, back);
            stroke(img, &pill, 0.55 * kf, stroke_ink);
            img.circle(
                (left + th * 0.42) as i64,
                cy as i64,
                k + k / 2,
                0,
                stroke_ink,
                255,
            );
        }
        Hand::Stencil => {
            // The name is sprayed through a stencil onto a dark plate with
            // clipped corners, over a hazard stripe.
            let c = 1.5 * kf;
            fill(
                img,
                &[
                    [x0 + c, y0],
                    [x1 - c, y0],
                    [x1, y0 + c],
                    [x1, y1 - c],
                    [x1 - c, y1],
                    [x0 + c, y1],
                    [x0, y1 - c],
                    [x0, y0 + c],
                ],
                back,
            );
            let (sy0, sy1) = (y1 - 0.5 * kf, y1 + 2.5 * kf);
            for yy in sy0 as i64..sy1 as i64 {
                for xx in x0 as i64 + k..x1 as i64 - k {
                    let c = if (xx + yy).rem_euclid(4 * k) < 2 * k {
                        stroke_ink
                    } else {
                        back
                    };
                    img.blend(xx, yy, c, 255);
                }
            }
            keyline = Some((back, k.max(1)));
        }
        Hand::Tuscan => {
            // A ribbon banner with swallowtail ends folded behind.
            let tail = 5.0 * kf;
            let fold = mix(back, BLACK, 110);
            for (sx, ex) in [(-1.0, x0), (1.0, x1)] {
                let inner = ex - sx * 2.0 * kf;
                let outer = ex + sx * tail;
                fill(
                    img,
                    &[
                        [inner, y0 + 1.5 * kf],
                        [outer, y0 + 1.5 * kf],
                        [outer - sx * 2.2 * kf, cy + 0.75 * kf],
                        [outer, y1 + 1.5 * kf],
                        [inner, y1 + 1.5 * kf],
                    ],
                    fold,
                );
            }
            fill(img, &[[x0, y0], [x1, y0], [x1, y1], [x0, y1]], back);
            for yy in [y0 + 0.8 * kf, y1 - 0.8 * kf] {
                stroke(
                    img,
                    &[[x0 + kf, yy], [x1 - kf, yy]],
                    0.35 * kf,
                    [255, 214, 120],
                );
            }
        }
        Hand::Brush => {
            // An oval cartouche with a leaf at its shoulder, wide enough
            // that the letters' corners stay clear of its curving rim.
            let ry = th / 2.0 + kf;
            let corner = shape.cap * 0.6 + 2.0 * kf;
            let room = libm::sqrt(max_f64(1.0 - (corner / ry) * (corner / ry), 0.2));
            let rx = max_f64((x1 - x0) / 2.0 + 2.0 * kf, (need / 2.0 + 2.0 * kf) / room);
            side = max_f64(side, rx - (x1 - x0) / 2.0);
            let oval: Vec<[f64; 2]> = (0..=48)
                .map(|i| {
                    let a = f64::from(i) * core::f64::consts::TAU / 48.0;
                    [cx + rx * libm::cos(a), cy + ry * libm::sin(a)]
                })
                .collect();
            fill(img, &oval, back);
            stroke(img, &oval, 0.55 * kf, [255, 228, 160]);
            let leaf = [cx + rx * 0.8, cy - ry * 0.95];
            let mut m = Mask::new(img.width, img.height);
            ink_path(&mut m, &[leaf], Nib::pen(4.6 * kf, 1.9 * kf, -30.0));
            m.paint(img, 0, 0, [92, 176, 84], 255);
            stroke(
                img,
                &[
                    [leaf[0] - 3.6 * kf, leaf[1] + 2.1 * kf],
                    [leaf[0] + 3.6 * kf, leaf[1] - 2.1 * kf],
                ],
                0.35 * kf,
                [30, 90, 50],
            );
        }
        Hand::Inline => {
            // A deep capsule ringed twice in the lamp colour, at least
            // half again as wide as it is tall.
            let grow = max_f64(0.0, 1.6 * th - (x1 - x0)) / 2.0;
            let (l, r) = (x0 - grow, x1 + grow);
            let cap = rounded(l - kf, y0 - kf, r + kf, y1 + kf, th / 2.0 + kf);
            fill(img, &cap, stroke_ink);
            let inner = rounded(l, y0, r, y1, th / 2.0);
            fill(img, &inner, back);
            stroke(
                img,
                &rounded(l + kf, y0 + kf, r - kf, y1 - kf, th / 2.0 - kf),
                0.3 * kf,
                stroke_ink,
            );
        }
        Hand::Neon => {
            // A ticket stub: notched ends and a perforated edge.
            let mut m = Mask::new(img.width, img.height);
            for yy in y0 as i64..y1 as i64 {
                for xx in x0 as i64 - k..x1 as i64 + k {
                    let notch = |ex: f64| {
                        let (dx, dy) = (xx as f64 + 0.5 - ex, yy as f64 + 0.5 - cy);
                        dx * dx + dy * dy < (1.8 * kf) * (1.8 * kf)
                    };
                    let inside =
                        (0..i64::from(m.w)).contains(&xx) && (0..i64::from(m.h)).contains(&yy);
                    if inside && !notch(x0 - kf) && !notch(x1 + kf) {
                        m.data[(yy * i64::from(m.w) + xx) as usize] = 255;
                    }
                }
            }
            m.paint(img, 0, 0, back, 255);
            let px = x0 + 2.2 * kf;
            let mut yy = y0 + kf;
            while yy < y1 - 0.5 * kf {
                img.circle(
                    px as i64,
                    yy as i64,
                    (k / 2).max(1),
                    0,
                    mix(back, BLACK, 120),
                    255,
                );
                yy += 2.0 * kf;
            }
            for e in [y0 + 0.4 * kf, y1 - 0.6 * kf] {
                img.fill_rect(
                    x0 as i64,
                    e as i64,
                    x1 as i64,
                    (e + 0.5 * kf).ceil() as i64,
                    stroke_ink,
                    255,
                );
            }
        }
        Hand::Ripple => {
            // A riveted brass plate.
            let plate = rounded(x0, y0, x1, y1, 2.0 * kf);
            fill(img, &plate, back);
            stroke(img, &plate, 0.6 * kf, [92, 60, 20]);
            stroke(
                img,
                &[
                    [x0 + 2.0 * kf, y0 + 1.0 * kf],
                    [x1 - 2.0 * kf, y0 + 1.0 * kf],
                ],
                0.3 * kf,
                [248, 220, 150],
            );
            for (rx, ry) in [
                (x0 + 1.6 * kf, y0 + 1.6 * kf),
                (x1 - 1.6 * kf, y0 + 1.6 * kf),
                (x0 + 1.6 * kf, y1 - 1.6 * kf),
                (x1 - 1.6 * kf, y1 - 1.6 * kf),
            ] {
                img.circle(rx as i64, ry as i64, k.max(1), 0, [250, 226, 160], 255);
                img.circle(
                    rx as i64,
                    ry as i64,
                    k.max(1),
                    (k / 2).max(1),
                    [96, 64, 22],
                    255,
                );
            }
        }
        _ => {}
    }
    let shift = match house {
        Hand::Neon => 1.5 * kf,
        // The plate leans right; its middle sits right of the box's.
        Hand::Speed => (0.3 * th - 2.0 * kf) / 2.0,
        _ => 0.0,
    };
    crate::art::poster::hand_caption_shaped(
        img,
        hand,
        &shape,
        [(cx + shift) as i64, cy as i64 + (k + 1) / 2],
        fg,
        keyline,
    );
    // The plate's lean; its trailing chevrons are left out, so a label
    // after it may print over them rather than move down a line.
    let lean = if house == Hand::Speed { 0.3 * th } else { 0.0 };
    [
        (x0 - side) as i64,
        y0 as i64,
        (x1 + side + lean) as i64,
        (y1 + if house == Hand::Stencil {
            3.0 * kf
        } else {
            1.5 * kf
        }) as i64,
    ]
}
