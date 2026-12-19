//! House trim: translite borders, cabinet trim frames, insert bezels and
//! the ornament bands of the cabinet front and backbox sides, one design
//! per house hand.

use super::Hand;
use super::pen::{Mask, Nib, ink_path};
use crate::art::{BLACK, Image, WHITE, mix};
use pin_core::fmath::{max_f64, min_f64};

type Ink = [u8; 3];

/// A closed rounded rectangle path (pixel centre line).
pub(crate) fn rounded(x0: f64, y0: f64, x1: f64, y1: f64, r: f64) -> Vec<[f64; 2]> {
    let r = max_f64(min_f64(min_f64(r, (x1 - x0) / 2.0), (y1 - y0) / 2.0), 0.0);
    let mut p = Vec::new();
    for (cx, cy, a0) in [
        (x1 - r, y0 + r, -90.0f64),
        (x1 - r, y1 - r, 0.0),
        (x0 + r, y1 - r, 90.0),
        (x0 + r, y0 + r, 180.0),
    ] {
        for i in 0..=6 {
            let a = (a0 + 15.0 * f64::from(i)).to_radians();
            p.push([cx + r * libm::cos(a), cy + r * libm::sin(a)]);
        }
    }
    p.push(p[0]);
    p
}

/// Strokes `path` with a round nib of radius `r` in `ink` at `alpha`.
fn line(img: &mut Image, path: &[[f64; 2]], r: f64, ink: Ink, alpha: u8) {
    let mut m = Mask::new(img.width, img.height);
    ink_path(&mut m, path, Nib::round(r));
    m.paint(img, 0, 0, ink, alpha);
}

/// Fills the even-odd interior of `poly` in `ink` (exact colour).
fn fill(img: &mut Image, poly: &[[f64; 2]], ink: Ink) {
    crate::art::layout::fill_poly(img, poly, ink, &mut Vec::new());
}

/// Every pixel of the band `t` wide inside the edge of `[0, w) × [0, h)`
/// starting `inset` in, with its position along the perimeter.
fn band(w: i64, h: i64, inset: i64, t: i64, mut f: impl FnMut(i64, i64, i64)) {
    for y in inset..h - inset {
        for x in inset..w - inset {
            let edge = (x - inset)
                .min(y - inset)
                .min(w - 1 - inset - x)
                .min(h - 1 - inset - y);
            if edge < t {
                // Distance along the perimeter keeps patterns continuous.
                let along = if y - inset < t || h - 1 - inset - y < t {
                    x
                } else {
                    y
                };
                f(x, y, along);
            }
        }
    }
}

/// The translite border of `house` on a 512 × 384 plate. `inks` is the
/// plate's `[dark, shade, key, spot, light]`.
pub(crate) fn translite_border(img: &mut Image, house: Hand, inks: [Ink; 5]) {
    let [dark, shade, key, spot, light] = inks;
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    let (wf, hf) = (w as f64, h as f64);
    match house {
        Hand::Speed => {
            // A chequered-flag strip with a key line inside.
            band(w, h, 0, 10, |x, y, _| {
                let c = if (x / 5 + y / 5) % 2 == 0 {
                    dark
                } else {
                    light
                };
                img.blend(x, y, c, 255);
            });
            band(w, h, 10, 2, |x, y, _| img.blend(x, y, key, 255));
        }
        Hand::Instrument => {
            // A rounded panel bezel with four screws.
            let hole = rounded(11.0, 11.0, wf - 11.0, hf - 11.0, 22.0);
            for y in 0..h {
                for x in 0..w {
                    let p = [x as f64 + 0.5, y as f64 + 0.5];
                    if !inside_poly(&hole, p) {
                        img.blend(x, y, dark, 255);
                    }
                }
            }
            line(
                img,
                &rounded(8.0, 8.0, wf - 8.0, hf - 8.0, 24.0),
                1.6,
                key,
                255,
            );
            line(
                img,
                &rounded(13.5, 13.5, wf - 13.5, hf - 13.5, 20.0),
                0.9,
                mix(key, WHITE, 120),
                200,
            );
            for (x, y) in [(15, 15), (w - 16, 15), (15, h - 16), (w - 16, h - 16)] {
                img.circle(x, y, 6, 0, mix(light, dark, 60), 255);
                img.circle(x, y, 6, 1, dark, 255);
                img.line(x - 3, y - 3, x + 3, y + 3, 2, dark, 255);
            }
        }
        Hand::Stencil => {
            // Hazard stripes round a painted deck edge.
            band(w, h, 0, 11, |x, y, _| {
                let c = if (x + y).rem_euclid(18) < 9 {
                    spot
                } else {
                    dark
                };
                img.blend(x, y, c, 255);
            });
            band(w, h, 11, 2, |x, y, _| img.blend(x, y, light, 255));
        }
        Hand::Tuscan => {
            // Beaded showcard border with corner fans.
            band(w, h, 0, 13, |x, y, _| img.blend(x, y, dark, 255));
            band(w, h, 13, 2, |x, y, _| img.blend(x, y, spot, 255));
            let mut i = 0;
            while i * 9 + 4 < w.max(h) {
                let a = i * 9 + 4;
                for (x, y) in [(a, 6), (a, h - 7), (6, a), (w - 7, a)] {
                    if (0..w).contains(&x) && (0..h).contains(&y) {
                        img.circle(x, y, 2, 0, light, 255);
                    }
                }
                i += 1;
            }
            for (cx, cy, sx, sy) in [(0, 0, 1, 1), (w, 0, -1, 1), (0, h, 1, -1), (w, h, -1, -1)] {
                for r in 0..7 {
                    let a = (f64::from(r) * 15.0).to_radians();
                    let (ex, ey) = (
                        cx + sx * (libm::cos(a) * 34.0) as i64,
                        cy + sy * (libm::sin(a) * 34.0) as i64,
                    );
                    img.line(cx, cy, ex, ey, 2, if r % 2 == 0 { spot } else { key }, 255);
                }
                img.circle(cx + sx * 4, cy + sy * 4, 12, 0, dark, 255);
                img.circle(cx + sx * 4, cy + sy * 4, 8, 2, key, 255);
            }
        }
        Hand::Brush => {
            // A vine of leaves round a garden-green band.
            band(w, h, 0, 12, |x, y, _| img.blend(x, y, shade, 255));
            band(w, h, 12, 2, |x, y, _| img.blend(x, y, dark, 255));
            let per = 2.0 * (wf + hf - 24.0);
            let mut vine = Vec::new();
            let n = 720;
            for i in 0..=n {
                let s = per * f64::from(i) / f64::from(n);
                let (p, nrm) = perimeter(wf, hf, 6.0, s);
                let off = 3.0 * libm::sin(s / 11.0);
                vine.push([p[0] + nrm[0] * off, p[1] + nrm[1] * off]);
            }
            line(img, &vine, 1.1, key, 255);
            let mut s = 8.0;
            let mut k = 0;
            while s < per {
                let (p, nrm) = perimeter(wf, hf, 6.0, s);
                let side = if k % 2 == 0 { 1.0 } else { -1.0 };
                let tip = [p[0] + nrm[0] * 5.0 * side, p[1] + nrm[1] * 5.0 * side];
                let mut m = Mask::new(img.width, img.height);
                ink_path(
                    &mut m,
                    &[p, tip],
                    Nib::pen(3.2, 1.4, libm::atan2(nrm[1], nrm[0]).to_degrees()),
                );
                m.paint(img, 0, 0, if k % 3 == 0 { spot } else { light }, 255);
                s += 17.0;
                k += 1;
            }
        }
        Hand::Inline => {
            // Three parallel lines, sun-ray corners.
            band(w, h, 0, 12, |x, y, _| img.blend(x, y, dark, 255));
            for (inset, ink) in [(2, key), (6, spot), (10, key)] {
                band(w, h, inset, 2, |x, y, _| img.blend(x, y, ink, 255));
            }
            for (cx, cy) in [(0, 0), (w, 0), (0, h), (w, h)] {
                img.circle(cx, cy, 24, 0, dark, 255);
                for r in 0..12 {
                    let a = (f64::from(r) * 30.0).to_radians();
                    img.line(
                        cx,
                        cy,
                        cx + (libm::cos(a) * 22.0) as i64,
                        cy + (libm::sin(a) * 22.0) as i64,
                        2,
                        if r % 2 == 0 { key } else { spot },
                        255,
                    );
                }
                img.circle(cx, cy, 9, 0, key, 255);
            }
        }
        Hand::Neon => {
            // A neon tube round the glass, broken at the middle of each
            // side where the tube bends behind.
            band(w, h, 0, 12, |x, y, _| img.blend(x, y, BLACK, 255));
            let tube = rounded(7.0, 7.0, wf - 7.0, hf - 7.0, 14.0);
            let mut glow = Mask::new(img.width, img.height);
            ink_path(&mut glow, &tube, Nib::round(6.0));
            glow.paint(img, 0, 0, spot, 90);
            let mut core = Mask::new(img.width, img.height);
            ink_path(&mut core, &tube, Nib::round(2.0));
            for (x, y) in [
                (wf / 2.0, 7.0),
                (wf / 2.0, hf - 7.0),
                (7.0, hf / 2.0),
                (wf - 7.0, hf / 2.0),
            ] {
                let mut gap = Mask::new(img.width, img.height);
                ink_path(&mut gap, &[[x, y]], Nib::round(5.0));
                core.cut(&gap);
            }
            core.paint(img, 0, 0, mix(spot, WHITE, 170), 255);
        }
        Hand::Ripple => {
            // A rolling wave rope.
            band(w, h, 0, 12, |x, y, _| img.blend(x, y, dark, 255));
            let per = 2.0 * (wf + hf - 12.0);
            for (phase, ink) in [(0.0, key), (core::f64::consts::PI, light)] {
                let mut rope = Vec::new();
                for i in 0..=1200 {
                    let s = per * f64::from(i) / 1200.0;
                    let (p, nrm) = perimeter(wf, hf, 6.0, s);
                    let off = 3.5 * libm::sin(s / 6.0 + phase);
                    rope.push([p[0] + nrm[0] * off, p[1] + nrm[1] * off]);
                }
                line(img, &rope, 1.0, ink, 255);
            }
            band(w, h, 12, 2, |x, y, _| img.blend(x, y, key, 255));
        }
        _ => {}
    }
}

/// Even-odd point in polygon.
fn inside_poly(poly: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut odd = false;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if x > p[0] {
                odd = !odd;
            }
        }
    }
    odd
}

/// The point `s` pixels clockwise along the rectangle inset `inset` from
/// the edges of a `w` × `h` image, and the inward normal there.
fn perimeter(w: f64, h: f64, inset: f64, s: f64) -> ([f64; 2], [f64; 2]) {
    let (a, b) = (w - 2.0 * inset, h - 2.0 * inset);
    let s = s.rem_euclid(2.0 * (a + b));
    if s < a {
        ([inset + s, inset], [0.0, 1.0])
    } else if s < a + b {
        ([w - inset, inset + s - a], [-1.0, 0.0])
    } else if s < 2.0 * a + b {
        ([w - inset - (s - a - b), h - inset], [0.0, -1.0])
    } else {
        ([inset, h - inset - (s - 2.0 * a - b)], [1.0, 0.0])
    }
}

/// The cabinet trim frame of `house` around any surface. The three trim
/// inks `c` (palette entries 0, 1 and 2) each appear exactly.
pub(crate) fn frame(img: &mut Image, house: Hand, c: [Ink; 3]) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    let t = (w.min(h) / 96).max(1);
    let [c0, c1, c2] = c;
    match house {
        Hand::Speed => {
            band(w, h, 0, 2 * t, |x, y, _| img.blend(x, y, c0, 255));
            let q = 2 * t;
            band(w, h, 2 * t, 2 * t, |x, y, _| {
                let k = ((x - 2 * t) / q + (y - 2 * t) / q).rem_euclid(2);
                img.blend(x, y, if k == 0 { c1 } else { c2 }, 255);
            });
        }
        Hand::Instrument => {
            band(w, h, 0, 3 * t, |x, y, _| img.blend(x, y, c0, 255));
            band(w, h, t, t, |x, y, _| img.blend(x, y, c1, 255));
            let r = 2 * t;
            for (x, y) in [
                (3 * t, 3 * t),
                (w - 1 - 3 * t, 3 * t),
                (3 * t, h - 1 - 3 * t),
                (w - 1 - 3 * t, h - 1 - 3 * t),
            ] {
                img.circle(x, y, r + t, 0, c0, 255);
                img.circle(x, y, r, 0, c2, 255);
            }
        }
        Hand::Stencil => {
            band(w, h, 0, 3 * t, |x, y, _| {
                let c = if (x + y).rem_euclid(6 * t) < 3 * t {
                    c1
                } else {
                    c0
                };
                img.blend(x, y, c, 255);
            });
            band(w, h, 3 * t, t, |x, y, _| img.blend(x, y, c2, 255));
        }
        Hand::Tuscan => {
            band(w, h, 0, 4 * t, |x, y, _| img.blend(x, y, c0, 255));
            band(w, h, 4 * t, t, |x, y, _| img.blend(x, y, c1, 255));
            let step = 4 * t;
            band(w, h, t, 2 * t, |x, y, along| {
                if along.rem_euclid(step) < 2 * t {
                    img.blend(x, y, c2, 255);
                }
            });
        }
        Hand::Brush => {
            band(w, h, 0, 3 * t, |x, y, _| img.blend(x, y, c0, 255));
            band(w, h, 0, 3 * t, |x, y, along| {
                let edge = (x.min(y).min(w - 1 - x).min(h - 1 - y)) as f64;
                let wave = 1.5 * t as f64 + t as f64 * libm::sin(along as f64 / (3.0 * t as f64));
                if (edge - wave).abs() < 0.5 * t as f64 + 0.5 {
                    img.blend(x, y, c1, 255);
                }
            });
            band(w, h, 3 * t, t, |x, y, _| img.blend(x, y, c2, 255));
        }
        Hand::Inline => {
            band(w, h, 0, 5 * t, |x, y, _| img.blend(x, y, c0, 255));
            for (i, ink) in [(0, c1), (2 * t, c2), (4 * t, c1)] {
                band(w, h, i, t, |x, y, _| img.blend(x, y, ink, 255));
            }
        }
        Hand::Neon => {
            band(w, h, 0, 4 * t, |x, y, _| img.blend(x, y, c0, 255));
            band(w, h, 3 * t / 2, t, |x, y, along| {
                // Tube gaps every so often.
                if along.rem_euclid(60 * t) > 3 * t {
                    img.blend(x, y, c1, 255);
                }
            });
            band(w, h, 4 * t, t, |x, y, _| img.blend(x, y, c2, 255));
        }
        Hand::Ripple => {
            band(w, h, 0, 4 * t, |x, y, _| img.blend(x, y, c0, 255));
            band(w, h, 0, 4 * t, |x, y, along| {
                let edge = (x.min(y).min(w - 1 - x).min(h - 1 - y)) as f64;
                let wave =
                    2.0 * t as f64 + 1.2 * t as f64 * libm::sin(along as f64 / (2.0 * t as f64));
                if (edge - wave).abs() < 0.5 * t as f64 + 0.5 {
                    img.blend(x, y, c1, 255);
                }
            });
            let step = 12 * t;
            band(w, h, 4 * t, t, |x, y, _| img.blend(x, y, c2, 255));
            let mut a = step / 2;
            while a < w.max(h) {
                for (x, y) in [
                    (a, 2 * t),
                    (a, h - 1 - 2 * t),
                    (2 * t, a),
                    (w - 1 - 2 * t, a),
                ] {
                    if (0..w).contains(&x) && (0..h).contains(&y) {
                        img.circle(x, y, t, 0, c2, 255);
                    }
                }
                a += step;
            }
        }
        _ => {}
    }
}

/// A colour near the lamp colour `c` but clearly apart from it (every
/// channel moved 28 towards the middle): only the insert's lens and its
/// outline print the lamp colour itself, so the print around it (bezels,
/// tags) cannot be mistaken for the insert's art or pull it off the
/// insert.
pub(crate) fn off_lamp(c: Ink) -> Ink {
    c.map(|v| if v >= 128 { v - 28 } else { v + 28 })
}

/// An insert bezel of `house` round a lens of radius `r` at `(x, y)`
/// (pixels); `k` is pixels per millimetre (at least 1) and `ink` the
/// lamp colour. Nothing is drawn inside the lens.
pub(crate) fn bezel(img: &mut Image, house: Hand, x: i64, y: i64, r: i64, k: f64, ink: Ink) {
    let q = |mm: f64| libm::round(mm * k) as i64;
    // The lens alone shows the exact lamp colour.
    let ink = off_lamp(ink);
    let dim = mix(ink, BLACK, 72);
    let edge = mix(ink, WHITE, 112);
    let ring = |img: &mut Image, out: i64, c: Ink| img.circle(x, y, r + out, 0, c, 255);
    let radial = |a: f64, d: f64| {
        (
            x + libm::round(d * libm::cos(a)) as i64,
            y + libm::round(d * libm::sin(a)) as i64,
        )
    };
    let tau = core::f64::consts::TAU;
    match house {
        Hand::Speed => {
            // A chequered ring.
            ring(img, q(10.0), BLACK);
            let (r0, r1) = ((r + q(3.0)) as f64, (r + q(8.0)) as f64);
            for yy in y - r - q(9.0)..=y + r + q(9.0) {
                for xx in x - r - q(9.0)..=x + r + q(9.0) {
                    let (dx, dy) = ((xx - x) as f64 + 0.5, (yy - y) as f64 + 0.5);
                    let d = libm::sqrt(dx * dx + dy * dy);
                    if d >= r0 && d < r1 {
                        let a = (libm::atan2(dy, dx) + core::f64::consts::PI) / tau;
                        let sector = (a * 20.0) as i64;
                        let band = ((d - r0) / ((r1 - r0) / 2.0)) as i64;
                        let c = if (sector + band) % 2 == 0 {
                            WHITE
                        } else {
                            BLACK
                        };
                        img.blend(xx, yy, c, 255);
                    }
                }
            }
            img.circle(x, y, r + q(3.0), q(1.0).max(1), ink, 255);
            img.circle(x, y, r + q(10.0), q(1.5).max(1), ink, 255);
        }
        Hand::Instrument => {
            // A graduated gauge dial with a lit sector.
            ring(img, q(11.0), BLACK);
            ring(img, q(10.0), mix(ink, BLACK, 200));
            for i in 0..36 {
                let a = f64::from(i) * tau / 36.0;
                let long = i % 6 == 0;
                let (p0, p1) = (
                    radial(a, (r + q(if long { 3.0 } else { 5.0 })) as f64),
                    radial(a, (r + q(9.0)) as f64),
                );
                img.line(
                    p0.0,
                    p0.1,
                    p1.0,
                    p1.1,
                    q(if long { 1.2 } else { 0.6 }).max(1),
                    if long { edge } else { dim },
                    255,
                );
            }
            img.circle(x, y, r + q(2.0), q(1.0).max(1), ink, 255);
        }
        Hand::Stencil => {
            // Painted dashes round the lens.
            ring(img, q(9.0), BLACK);
            for i in 0..10 {
                let a0 = f64::from(i) * tau / 10.0;
                let pts: Vec<[f64; 2]> = (0..=6)
                    .map(|j| {
                        let a = a0 + f64::from(j) * tau / 10.0 * 0.55 / 6.0;
                        let d = (r + q(5.0)) as f64;
                        [x as f64 + d * libm::cos(a), y as f64 + d * libm::sin(a)]
                    })
                    .collect();
                let mut m = Mask::new(img.width, img.height);
                ink_path(&mut m, &pts, Nib::round(1.6 * k));
                m.paint(img, 0, 0, if i % 2 == 0 { edge } else { ink }, 255);
            }
        }
        Hand::Tuscan => {
            // A ring of brass beads.
            ring(img, q(11.0), BLACK);
            ring(img, q(9.5), mix(ink, [120, 70, 20], 150));
            for i in 0..14 {
                let (u, v) = radial(f64::from(i) * tau / 14.0, (r + q(5.5)) as f64);
                img.circle(u, v, q(2.2), 0, [255, 220, 140], 255);
                img.circle(u, v, q(2.2), q(0.6).max(1), [90, 50, 20], 255);
            }
        }
        Hand::Brush => {
            // Petals.
            ring(img, q(4.0), BLACK);
            for i in 0..10 {
                let a = f64::from(i) * tau / 10.0;
                let (u, v) = radial(a, (r + q(6.0)) as f64);
                let mut m = Mask::new(img.width, img.height);
                ink_path(
                    &mut m,
                    &[[u as f64, v as f64]],
                    Nib::pen(4.6 * k, 2.6 * k, a.to_degrees()),
                );
                m.paint(img, 0, 0, if i % 2 == 0 { edge } else { ink }, 255);
            }
            img.circle(x, y, r + q(3.0), q(1.0).max(1), dim, 255);
        }
        Hand::Inline => {
            // Sun rays.
            ring(img, q(3.0), BLACK);
            for i in 0..16 {
                let a = f64::from(i) * tau / 16.0;
                let (b0, b1) = (
                    radial(a - 0.12, (r + q(2.0)) as f64),
                    radial(a + 0.12, (r + q(2.0)) as f64),
                );
                let tip = radial(a, (r + q(if i % 2 == 0 { 11.0 } else { 8.0 })) as f64);
                fill(
                    img,
                    &[
                        [b0.0 as f64, b0.1 as f64],
                        [tip.0 as f64, tip.1 as f64],
                        [b1.0 as f64, b1.1 as f64],
                    ],
                    if i % 2 == 0 { ink } else { edge },
                );
            }
        }
        Hand::Neon => {
            // Two thin glowing rings.
            ring(img, q(11.0), BLACK);
            for d in [4.5, 9.0] {
                img.circle(x, y, r + q(d + 1.8), q(3.6), ink, 110);
                img.circle(
                    x,
                    y,
                    r + q(d + 0.9),
                    q(1.8).max(1),
                    mix(ink, WHITE, 190),
                    255,
                );
            }
        }
        Hand::Ripple => {
            // A riveted brass porthole ring.
            ring(img, q(11.0), BLACK);
            ring(img, q(9.5), [176, 128, 52]);
            ring(img, q(3.0), [98, 66, 24]);
            img.circle(x, y, r + q(8.0), q(1.0).max(1), [236, 196, 110], 255);
            for i in 0..8 {
                let (u, v) = radial(f64::from(i) * tau / 8.0 + 0.39, (r + q(6.0)) as f64);
                img.circle(u, v, q(1.6), 0, [250, 226, 160], 255);
                img.circle(u, v, q(1.6), q(0.5).max(1), [70, 44, 14], 255);
            }
            img.circle(x, y, r + q(2.0), q(1.0).max(1), ink, 255);
        }
        _ => {}
    }
}

/// The ornament band of a cabinet front or backbox side for `house`
/// across the rows `[y0, y1)` of `img`; `inks` are `[dark, shade, key,
/// spot, light]`.
pub(crate) fn ornament(img: &mut Image, house: Hand, inks: [Ink; 5], y0: i64, y1: i64) {
    let [dark, shade, key, spot, light] = inks;
    let w = i64::from(img.width);
    let h = y1 - y0;
    if h <= 0 {
        return;
    }
    let s = (h / 2).max(2);
    match house {
        Hand::Speed => {
            for y in y0..y1 {
                for x in 0..w {
                    let c = if ((x / s) + (y - y0) / s) % 2 == 0 {
                        dark
                    } else {
                        light
                    };
                    img.blend(x, y, c, 255);
                }
            }
        }
        Hand::Stencil => {
            for y in y0..y1 {
                for x in 0..w {
                    let c = if (x + y).rem_euclid(2 * s) < s {
                        spot
                    } else {
                        dark
                    };
                    img.blend(x, y, c, 255);
                }
            }
        }
        Hand::Instrument => {
            img.fill_rect(0, y0, w, y1, dark, 255);
            let mut x = s / 2;
            let mut i = 0;
            while x < w {
                let long = i % 5 == 0;
                img.fill_rect(
                    x,
                    y0 + if long { 1 } else { h / 3 },
                    x + (s / 6).max(1),
                    y1 - 1,
                    if long { key } else { shade },
                    255,
                );
                x += s / 2 + 1;
                i += 1;
            }
        }
        Hand::Tuscan => {
            img.fill_rect(0, y0, w, y1, spot, 255);
            let mut x = s;
            while x < w {
                img.circle(x, y0 + h / 2, (h / 3).max(1), 0, light, 255);
                img.circle(x, y0 + h / 2, (h / 3).max(1), 1, dark, 255);
                x += 2 * s;
            }
        }
        Hand::Brush => {
            img.fill_rect(0, y0, w, y1, shade, 255);
            let mut x = s;
            let mut i = 0;
            while x < w {
                let mut m = Mask::new(img.width, img.height);
                let a = if i % 2 == 0 { -35.0 } else { 35.0 };
                ink_path(
                    &mut m,
                    &[[x as f64, (y0 + h / 2) as f64]],
                    Nib::pen(h as f64 * 0.42, h as f64 * 0.18, a),
                );
                m.paint(img, 0, 0, if i % 3 == 0 { spot } else { light }, 255);
                x += s + s / 2;
                i += 1;
            }
        }
        Hand::Inline => {
            img.fill_rect(0, y0, w, y1, dark, 255);
            for (f, c) in [(0.2, key), (0.5, spot), (0.8, key)] {
                let y = y0 + (h as f64 * f) as i64;
                img.fill_rect(
                    0,
                    y - (h / 12).max(1) / 2,
                    w,
                    y + (h / 12).max(1) / 2 + 1,
                    c,
                    255,
                );
            }
        }
        Hand::Neon => {
            img.fill_rect(0, y0, w, y1, BLACK, 255);
            let mut m = Mask::new(img.width, img.height);
            let mut g = Mask::new(img.width, img.height);
            let pts = [
                [s as f64, (y0 + h / 2) as f64],
                [(w - s) as f64, (y0 + h / 2) as f64],
            ];
            ink_path(&mut g, &pts, Nib::round(h as f64 * 0.35));
            ink_path(&mut m, &pts, Nib::round(max_f64(h as f64 * 0.1, 1.0)));
            g.paint(img, 0, 0, spot, 110);
            m.paint(img, 0, 0, mix(spot, WHITE, 170), 255);
        }
        Hand::Ripple => {
            img.fill_rect(0, y0, w, y1, dark, 255);
            for (phase, c) in [(0.0, key), (core::f64::consts::PI, light)] {
                let pts: Vec<[f64; 2]> = (0..=w)
                    .step_by(2)
                    .map(|x| {
                        [
                            x as f64,
                            (y0 + h / 2) as f64
                                + h as f64 * 0.28 * libm::sin(x as f64 / (s as f64 * 0.7) + phase),
                        ]
                    })
                    .collect();
                let mut m = Mask::new(img.width, img.height);
                ink_path(&mut m, &pts, Nib::round(max_f64(h as f64 * 0.07, 0.8)));
                m.paint(img, 0, 0, c, 255);
            }
        }
        _ => {}
    }
}
