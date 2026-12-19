//! Playfield art laid out from the table's own `layout.toml` (#109 KP-028,
//! REQ-VIS-003, REQ-CAB-002, SPEC Appendix F.3 item 1).
//!
//! [`playfield_from_layout`] draws the art the generated `playfield.glb`
//! maps onto its floor: a theme background, every shot lane outlined with an
//! arrow in front of it, every insert outlined in its lamp's colour with its
//! label below it, and the title band with the table logo.
//!
//! # Frame
//!
//! The image is `round(width * s)` × `round(length * s)` pixels with
//! `s =` [`playfield_px_per_mm`]. A playfield point `(x, y)` (mm, `y` up the
//! table from the front edge, SPEC A.5) lies at pixel column `x * s` and row
//! `(length - y) * s`: row 0 is the back of the table, the flippers are at the
//! bottom of the image. Pixel `(c, r)` covers `[c, c + 1) × [r, r + 1)`, so
//! its centre is at `(c + 0.5, r + 0.5)`; a shape covers the pixels whose
//! centre it contains.
//!
//! # Determinism and bounds
//!
//! Drawing is `f64` arithmetic in a fixed order (`libm` for square roots and
//! no fused operations) and integer blending, randomness only from the kit's
//! [`Pcg32`]. Every shape is clipped to the image; non-finite coordinates and
//! sizes are skipped. Memory is the image (`width × height × 3` bytes) plus
//! small per-element buffers (a text mask never larger than the image's own
//! visible text area, an insert outline of at most 7 points, one lane's
//! offset rails).

use super::look::pen::Mask;
use super::{BLACK, Image, WHITE, fit_scale, mix, palette_color, readable};
use crate::TableMeta;
use crate::fonts::{BitmapFont, FONT_5X7, FONT_8X16, blit_text};
use crate::rng::{FNV_OFFSET, Pcg32, fnv1a, mix64};
use pin_core::fmath::{max_f32, max_f64, min_f32, min_f64};
use pin_core::schema::LayoutManifest;
use pin_core::schema::layout::InsertShape;
use pin_core::schema::table::TableManifest;

use super::ColorType;

/// Largest side of the layout art, pixels. A playfield up to this many mm
/// on its longer side is drawn at exactly 1 px per mm.
pub const PLAYFIELD_MAX_SIDE_PX: u32 = 2048;

/// Width of the shot-lane outline strokes, mm.
pub const LANE_STROKE_MM: f64 = 2.0;
/// Length (along the lane) of the arrow in front of each shot lane, mm.
pub const LANE_ARROW_LENGTH_MM: f64 = 24.0;
/// Base width of the arrow in front of each shot lane, mm.
pub const LANE_ARROW_WIDTH_MM: f64 = 20.0;
/// Distance from a lane's first point back to its arrow's centroid, mm.
pub const LANE_ARROW_SETBACK_MM: f64 = 30.0;
/// Width of an insert's outline, drawn outward from the insert's shape, mm.
pub const INSERT_STROKE_MM: f64 = 3.0;
/// Clearance between an insert's outline and its label, mm.
pub const INSERT_LABEL_GAP_MM: f64 = 2.0;
/// Height of the title band, mm (less on a shorter playfield).
pub const TITLE_BAND_HEIGHT_MM: f32 = 56.0;
/// Where the title band is centred, as a fraction of the playfield length
/// from the front edge.
pub const TITLE_BAND_CENTRE: f32 = 0.62;
/// Opacity (0–255) of the black title band laid over the art.
pub const TITLE_BAND_ALPHA: u8 = 150;
/// Most characters of an insert label that are drawn.
pub const MAX_LABEL_CHARS: usize = 32;
/// Most lines an insert label moves down to clear an earlier label.
pub const LABEL_STAGGER_LINES: usize = 3;

/// The background motifs; an id not listed picks one by hash.
pub const MOTIFS: [&str; 4] = ["geometric", "circuit", "stripes", "dots"];

/// PCG stream of the layout art (its own image family).
const STREAM_LAYOUT_PLAYFIELD: u64 = 0x6c61_796f_7574;

/// Longest mitre of a lane rail join, in rail half-widths.
const MITRE_LIMIT: f64 = 4.0;

/// Width and length (mm) the art is drawn for: each finite and at least
/// 1 mm (a non-finite or smaller value counts as 1 mm, so every layout
/// that parses gets an image).
fn playfield_mm(layout: &LayoutManifest) -> (f32, f32) {
    let clean = |v: f32| if v.is_finite() && v >= 1.0 { v } else { 1.0 };
    (
        clean(layout.playfield.width),
        clean(layout.playfield.length),
    )
}

/// Pixels per mm of the layout art: exactly 1.0 when the playfield's width
/// and length are both at most [`PLAYFIELD_MAX_SIDE_PX`] mm, otherwise
/// `PLAYFIELD_MAX_SIDE_PX / max(width, length)`, so no side of the image
/// exceeds [`PLAYFIELD_MAX_SIDE_PX`] pixels. A non-finite or sub-millimetre
/// side counts as 1 mm.
pub fn playfield_px_per_mm(layout: &LayoutManifest) -> f32 {
    let (w, l) = playfield_mm(layout);
    let longest = if w >= l { w } else { l };
    let cap = PLAYFIELD_MAX_SIDE_PX as f32;
    if longest <= cap { 1.0 } else { cap / longest }
}

/// Image size in pixels for `layout`: `round(width * s)` × `round(length * s)`
/// with `s` = [`playfield_px_per_mm`], each side in `1..=`[`PLAYFIELD_MAX_SIDE_PX`].
pub fn playfield_size_px(layout: &LayoutManifest) -> (u32, u32) {
    let (w, l) = playfield_mm(layout);
    let s = playfield_px_per_mm(layout);
    let side = |v: f32| {
        let r = (v * s).round();
        if r.is_finite() {
            (r as u32).clamp(1, PLAYFIELD_MAX_SIDE_PX)
        } else {
            1
        }
    };
    (side(w), side(l))
}

/// The title band `[x0, y0, x1, y1]` in the playfield frame (mm, `y` up
/// from the front edge): the full playfield width, [`TITLE_BAND_HEIGHT_MM`]
/// high (the whole length on a shorter playfield), centred at
/// [`TITLE_BAND_CENTRE`] of the length and clamped inside the playfield, so
/// `x0 < x1`, `y0 < y1` and the band lies inside `[0, width] × [0, length]`.
pub fn title_band_mm(layout: &LayoutManifest) -> [f32; 4] {
    let (w, l) = playfield_mm(layout);
    let h = if TITLE_BAND_HEIGHT_MM <= l {
        TITLE_BAND_HEIGHT_MM
    } else {
        l
    };
    let y0 = (l * TITLE_BAND_CENTRE - 0.5 * h).clamp(0.0, l - h);
    let y1 = if y0 + h <= l { y0 + h } else { l };
    [0.0, y0, w, y1]
}

/// The pixel frame of one image: scale and playfield length.
#[derive(Clone, Copy)]
struct Frame {
    s: f64,
    length: f64,
}

impl Frame {
    /// Pixel coordinates (column, row) of the playfield point `p` (mm).
    fn px(&self, p: [f64; 2]) -> [f64; 2] {
        [p[0] * self.s, (self.length - p[1]) * self.s]
    }
}

fn finite2(p: [f32; 2]) -> Option<[f64; 2]> {
    (p[0].is_finite() && p[1].is_finite()).then(|| [f64::from(p[0]), f64::from(p[1])])
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn unit(v: [f64; 2]) -> Option<[f64; 2]> {
    let len = libm::sqrt(dot(v, v));
    (len > 0.0 && len.is_finite()).then(|| [v[0] / len, v[1] / len])
}

/// Column or row range `[lo, hi)` of pixel centres in `[a, b]`, clipped to
/// `0..n`.
fn centre_range(a: f64, b: f64, n: u32) -> (i64, i64) {
    if !(a.is_finite() && b.is_finite()) || a > b {
        return (0, 0);
    }
    let n = i64::from(n);
    let lo = libm::ceil(a - 0.5).clamp(0.0, n as f64) as i64;
    let hi = (libm::floor(b - 0.5) + 1.0).clamp(0.0, n as f64) as i64;
    (lo, hi.max(lo))
}

/// Even-odd point-in-polygon of `(x, y)` (pixel space), half-open in `y`.
fn inside(poly: &[[f64; 2]], x: f64, y: f64) -> bool {
    let mut odd = false;
    let n = poly.len();
    for i in 0..n {
        let (p, q) = (poly[i], poly[(i + 1) % n]);
        if (p[1] > y) != (q[1] > y) {
            let cx = p[0] + (y - p[1]) * (q[0] - p[0]) / (q[1] - p[1]);
            if cx > x {
                odd = !odd;
            }
        }
    }
    odd
}

/// Distance from `p` to the segment `a b` (pixel space), and the segment
/// parameter of the nearest point before clamping.
fn seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> (f64, f64) {
    let ab = sub(b, a);
    let len2 = dot(ab, ab);
    let t = if len2 > 0.0 {
        dot(sub(p, a), ab) / len2
    } else {
        0.0
    };
    let tc = t.clamp(0.0, 1.0);
    let q = [a[0] + ab[0] * tc, a[1] + ab[1] * tc];
    let d = sub(p, q);
    (libm::sqrt(dot(d, d)), t)
}

/// Visits every pixel whose centre may lie within `half` of the segment
/// `a b` (pixel space), clipped to the image: the columns (or rows, for a
/// steep segment) along it and, in each, only the band around the line.
fn for_capsule(
    w: u32,
    h: u32,
    a: [f64; 2],
    b: [f64; 2],
    half: f64,
    mut f: impl FnMut(i64, i64, [f64; 2]),
) {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    if !(dx.is_finite() && dy.is_finite() && half.is_finite()) || half < 0.0 {
        return;
    }
    let steep = dy.abs() > dx.abs();
    // Work in (major, minor) coordinates.
    let (ma, na, mb, nb, nmaj, nmin) = if steep {
        (a[1], a[0], b[1], b[0], h, w)
    } else {
        (a[0], a[1], b[0], b[1], w, h)
    };
    let (dm, dn) = (mb - ma, nb - na);
    let slope = if dm != 0.0 { dn / dm } else { 0.0 };
    let ext = half * libm::sqrt(1.0 + slope * slope) + 1.0;
    let (m0, m1) = centre_range(min_f64(ma, mb) - half, max_f64(ma, mb) + half, nmaj);
    let (n_lo, n_hi) = (min_f64(na, nb), max_f64(na, nb));
    for m in m0..m1 {
        let mc = m as f64 + 0.5;
        let line = if dm != 0.0 {
            na + (mc - ma) * slope
        } else {
            0.5 * (n_lo + n_hi)
        };
        let (lo, hi) = if dm != 0.0 {
            (line - ext, line + ext)
        } else {
            (n_lo - half - 1.0, n_hi + half + 1.0)
        };
        let (k0, k1) = centre_range(lo, hi, nmin);
        for k in k0..k1 {
            let kc = k as f64 + 0.5;
            let (x, y, p) = if steep {
                (k, m, [kc, mc])
            } else {
                (m, k, [mc, kc])
            };
            f(x, y, p);
        }
    }
}

/// Fills (exact colour) every pixel whose centre is inside `poly` (pixel
/// space; even-odd, [`inside`]), clipped.
pub(super) fn fill_poly(img: &mut Image, poly: &[[f64; 2]], rgb: [u8; 3], xs: &mut Vec<f64>) {
    if poly.len() < 3 || poly.iter().any(|p| !(p[0].is_finite() && p[1].is_finite())) {
        return;
    }
    let (mut y_lo, mut y_hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in poly {
        y_lo = min_f64(y_lo, p[1]);
        y_hi = max_f64(y_hi, p[1]);
    }
    let (r0, r1) = centre_range(y_lo, y_hi, img.height);
    let n = poly.len();
    for r in r0..r1 {
        let y = r as f64 + 0.5;
        xs.clear();
        for i in 0..n {
            let (p, q) = (poly[i], poly[(i + 1) % n]);
            if (p[1] > y) != (q[1] > y) {
                xs.push(p[0] + (y - p[1]) * (q[0] - p[0]) / (q[1] - p[1]));
            }
        }
        xs.sort_by(f64::total_cmp);
        // Even-odd: a pixel is inside when an odd number of crossings lie
        // strictly right of its centre, i.e. between crossings 2k and 2k+1
        // (centre >= xs[2k] and < xs[2k+1]).
        for pair in xs.chunks_exact(2) {
            let (c0, c1) = centre_open_range(pair[0], pair[1], img.width);
            for c in c0..c1 {
                img.blend(c, r, rgb, 255);
            }
        }
    }
}

/// Columns whose centre `x` satisfies `a <= x < b`, clipped to `0..n`.
fn centre_open_range(a: f64, b: f64, n: u32) -> (i64, i64) {
    if !(a.is_finite() && b.is_finite()) || a >= b {
        return (0, 0);
    }
    let n = i64::from(n) as f64;
    let lo = libm::ceil(a - 0.5).clamp(0.0, n) as i64;
    let hi = libm::ceil(b - 0.5).clamp(0.0, n) as i64;
    (lo, hi.max(lo))
}

/// The motif index of `id`: its place in [`MOTIFS`], else a hash pick.
fn motif_index(id: &str) -> usize {
    MOTIFS
        .iter()
        .position(|m| *m == id)
        .unwrap_or_else(|| (fnv1a(FNV_OFFSET, id.as_bytes()) % MOTIFS.len() as u64) as usize)
}

/// The art's seed: [`crate::meta_seed`] extended by the length-prefixed
/// motif id.
pub(super) fn layout_seed(meta: &TableMeta, motif: &str) -> u64 {
    let mut h = fnv1a(FNV_OFFSET, &crate::meta_seed(meta).to_le_bytes());
    h = fnv1a(h, &(motif.len() as u64).to_le_bytes());
    h = fnv1a(h, motif.as_bytes());
    mix64(h)
}

/// a. Background: the vertical gradient of the generic art and the motif.
pub(super) fn background(img: &mut Image, meta: &TableMeta, motif: &str, s: f64, rng: &mut Pcg32) {
    let (w, h) = (img.width, img.height);
    let (wi, hi) = (i64::from(w), i64::from(h));
    let (c0, c1, c2) = (
        palette_color(meta, 0),
        palette_color(meta, 1),
        palette_color(meta, 2),
    );
    let back = mix(c0, c2, 60);
    let front = mix(c0, BLACK, 60);
    let denom = u64::from(h.saturating_sub(1).max(1));
    for y in 0..h {
        let c = mix(back, front, (u64::from(y) * 255 / denom) as u8);
        img.fill_rect(0, i64::from(y), wi, i64::from(y) + 1, c, 255);
    }
    let px = |mm: f64| -> i64 {
        let v = libm::round(mm * s);
        if v.is_finite() { (v as i64).max(1) } else { 1 }
    };
    let longest = wi.max(hi);
    match motif_index(motif) {
        // geometric: the faint grid of the generic art.
        0 => {
            let step = px(40.0 + f64::from(rng.below(25)));
            let mut g = step / 2;
            while g < longest {
                img.fill_rect(g, 0, g + 1, hi, c1, 22);
                img.fill_rect(0, g, wi, g + 1, c1, 22);
                g += step;
            }
        }
        // circuit: orthogonal traces ending in pads.
        1 => {
            let traces = 12 + rng.below(12);
            for _ in 0..traces {
                let x = i64::from(rng.below(w));
                let y = i64::from(rng.below(h));
                let run = px(40.0 + f64::from(rng.below(160)));
                let rise = px(20.0 + f64::from(rng.below(120)));
                let (sx, sy) = (
                    if rng.below(2) == 0 { 1 } else { -1 },
                    if rng.below(2) == 0 { 1 } else { -1 },
                );
                let t = px(2.0);
                let (x1, y1) = (x + sx * run, y + sy * rise);
                img.fill_rect(x.min(x1), y, x.max(x1) + t, y + t, c1, 40);
                img.fill_rect(x1, y.min(y1), x1 + t, y.max(y1) + t, c1, 40);
                let r = px(5.0);
                img.circle(x, y, r, 0, c2, 60);
                img.circle(x1, y1, r, px(2.0), c1, 70);
            }
        }
        // stripes: faint diagonal bands.
        2 => {
            let period = px(30.0 + f64::from(rng.below(30)));
            let band = (period / 3).max(1);
            let phase = i64::from(rng.below(period.clamp(1, i64::from(u32::MAX)) as u32));
            for y in 0..hi {
                for x in 0..wi {
                    if (x + y + phase).rem_euclid(period) < band {
                        img.blend(x, y, c1, 18);
                    }
                }
            }
        }
        // dots: a halftone grid.
        _ => {
            let step = px(24.0 + f64::from(rng.below(16)));
            let mut y = step / 2;
            let mut row = 0i64;
            while y < hi {
                let mut x = step / 2 + if row % 2 == 0 { 0 } else { step / 2 };
                while x < wi {
                    let r = 1 + (step / 6) * (y + 1) / (hi + 1) + step / 10;
                    img.circle(x, y, r, 0, c2, 40);
                    x += step;
                }
                y += step;
                row += 1;
            }
        }
    }
}

/// Offset rail of `pts` (mm, duplicates removed) by `off` mm to the left of
/// the travel direction, mitre joins (limited to [`MITRE_LIMIT`] half-widths).
fn offset_rail(pts: &[[f64; 2]], dirs: &[[f64; 2]], off: f64, out: &mut Vec<[f64; 2]>) {
    out.clear();
    let n = pts.len();
    for i in 0..n {
        let normal = |d: [f64; 2]| [-d[1], d[0]];
        let v = if i == 0 || i + 1 == n {
            let d = dirs[if i == 0 { 0 } else { n - 2 }];
            let nm = normal(d);
            [nm[0] * off, nm[1] * off]
        } else {
            let (na, nb) = (normal(dirs[i - 1]), normal(dirs[i]));
            match unit([na[0] + nb[0], na[1] + nb[1]]) {
                Some(m) => {
                    let c = max_f64(dot(m, nb), 1.0 / MITRE_LIMIT);
                    [m[0] * off / c, m[1] * off / c]
                }
                // A full reversal: no mitre, offset along the new segment.
                None => [nb[0] * off, nb[1] * off],
            }
        };
        out.push([pts[i][0] + v[0], pts[i][1] + v[1]]);
    }
}

/// Strokes the polyline `rail` (mm) `LANE_STROKE_MM` wide in exact `rgb`,
/// flat caps at its two ends, round inside the joins.
fn stroke_rail(img: &mut Image, f: Frame, rail: &[[f64; 2]], rgb: [u8; 3]) {
    let half = 0.5 * LANE_STROKE_MM * f.s;
    let last = rail.len().saturating_sub(2);
    let (w, h) = (img.width, img.height);
    for k in 0..rail.len().saturating_sub(1) {
        let (a, b) = (f.px(rail[k]), f.px(rail[k + 1]));
        for_capsule(w, h, a, b, half, |x, y, p| {
            let (d, t) = seg_dist(p, a, b);
            let capped = (k == 0 && t < 0.0) || (k == last && t > 1.0);
            if d <= half && !capped {
                img.blend(x, y, rgb, 255);
            }
        });
    }
}

/// b and c: one lane's outline and the arrow in front of it.
fn lane(
    img: &mut Image,
    f: Frame,
    points: &[[f32; 2]],
    width: f32,
    colors: ([u8; 3], [u8; 3]),
    bufs: &mut LaneBufs,
) {
    bufs.pts.clear();
    for &p in points {
        let Some(p) = finite2(p) else {
            return;
        };
        if bufs.pts.last() != Some(&p) {
            bufs.pts.push(p);
        }
    }
    if bufs.pts.len() < 2 || !width.is_finite() {
        return;
    }
    bufs.dirs.clear();
    for k in 0..bufs.pts.len() - 1 {
        match unit(sub(bufs.pts[k + 1], bufs.pts[k])) {
            Some(d) => bufs.dirs.push(d),
            None => return,
        }
    }
    let half = 0.5 * f64::from(width);
    for side in [half, -half] {
        offset_rail(&bufs.pts, &bufs.dirs, side, &mut bufs.rail);
        stroke_rail(img, f, &bufs.rail, colors.0);
    }
    // The arrow: tip along the travel direction, centroid set back.
    let d = bufs.dirs[0];
    let nrm = [-d[1], d[0]];
    let p0 = bufs.pts[0];
    let c = [
        p0[0] - LANE_ARROW_SETBACK_MM * d[0],
        p0[1] - LANE_ARROW_SETBACK_MM * d[1],
    ];
    let (to_tip, to_base) = (2.0 * LANE_ARROW_LENGTH_MM / 3.0, LANE_ARROW_LENGTH_MM / 3.0);
    let hb = 0.5 * LANE_ARROW_WIDTH_MM;
    let tip = [c[0] + d[0] * to_tip, c[1] + d[1] * to_tip];
    let base = [c[0] - d[0] * to_base, c[1] - d[1] * to_base];
    let tri = [
        f.px(tip),
        f.px([base[0] + nrm[0] * hb, base[1] + nrm[1] * hb]),
        f.px([base[0] - nrm[0] * hb, base[1] - nrm[1] * hb]),
    ];
    fill_poly(img, &tri, colors.1, &mut bufs.xs);
}

#[derive(Default)]
struct LaneBufs {
    pts: Vec<[f64; 2]>,
    dirs: Vec<[f64; 2]>,
    rail: Vec<[f64; 2]>,
    xs: Vec<f64>,
}

/// Outline of an insert shape centred at `c` (mm), `size` mm: the same
/// polygons as the generator's insert meshes (equilateral triangle of side
/// `size` pointing +y; rectangle `size` × `size / 2`; arrow `size` long and
/// `0.6 size` wide pointing +y). Circles are drawn as true circles.
fn insert_polygon(shape: InsertShape, c: [f64; 2], size: f64, out: &mut Vec<[f64; 2]>) {
    out.clear();
    let at = |x: f64, y: f64| [c[0] + x * size, c[1] + y * size];
    match shape {
        InsertShape::Circle => {}
        InsertShape::Triangle => {
            let h = libm::sqrt(0.75);
            out.extend([
                at(-0.5, -h / 3.0),
                at(0.5, -h / 3.0),
                at(0.0, 2.0 * h / 3.0),
            ]);
        }
        InsertShape::Rect => out.extend([
            at(-0.5, -0.25),
            at(0.5, -0.25),
            at(0.5, 0.25),
            at(-0.5, 0.25),
        ]),
        InsertShape::Arrow => out.extend([
            at(-0.12, -0.5),
            at(0.12, -0.5),
            at(0.12, 0.0),
            at(0.3, 0.0),
            at(0.0, 0.5),
            at(-0.3, 0.0),
            at(-0.12, 0.0),
        ]),
    }
}

/// The lowest `y` (mm) of an insert's shape.
fn insert_min_y(shape: InsertShape, c: [f64; 2], size: f64) -> f64 {
    match shape {
        InsertShape::Circle | InsertShape::Arrow => c[1] - 0.5 * size,
        InsertShape::Triangle => c[1] - libm::sqrt(0.75) / 3.0 * size,
        InsertShape::Rect => c[1] - 0.25 * size,
    }
}

/// Lamp colour (`#rrggbb`) of `lamp` in `table`, white when the lamp is
/// missing or has no (valid) colour: the colour of the insert's mesh.
#[cfg(test)]
fn lamp_rgb(table: &TableManifest, lamp: &str) -> [u8; 3] {
    lamp_color(table, lamp).unwrap_or(WHITE)
}

/// The lamp's own colour, if it has a valid one.
fn lamp_color(table: &TableManifest, lamp: &str) -> Option<[u8; 3]> {
    let parse = |s: &str| -> Option<[u8; 3]> {
        let h = s.strip_prefix('#')?;
        if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        Some([byte(0)?, byte(2)?, byte(4)?])
    };
    table
        .lamps
        .iter()
        .find(|l| l.id == lamp)
        .and_then(|l| l.color.as_deref())
        .and_then(parse)
}

/// d: one insert, filled and outlined outward.
fn insert(
    img: &mut Image,
    f: Frame,
    shape: InsertShape,
    c: [f64; 2],
    size: f64,
    stroke: [u8; 3],
    bufs: &mut LaneBufs,
) {
    let fill = {
        let f = mix(stroke, BLACK, 128);
        if f == stroke {
            mix(stroke, WHITE, 128)
        } else {
            f
        }
    };
    let sw = INSERT_STROKE_MM * f.s;
    let (w, h) = (img.width, img.height);
    if shape == InsertShape::Circle {
        let cp = f.px(c);
        let r = 0.5 * size * f.s;
        let outer = r + sw;
        let (c0, c1) = centre_range(cp[0] - outer, cp[0] + outer, w);
        let (r0, r1) = centre_range(cp[1] - outer, cp[1] + outer, h);
        let (r2, o2) = (r * r, outer * outer);
        for y in r0..r1 {
            for x in c0..c1 {
                let (dx, dy) = (x as f64 + 0.5 - cp[0], y as f64 + 0.5 - cp[1]);
                let d2 = dx * dx + dy * dy;
                if d2 <= r2 {
                    img.blend(x, y, fill, 255);
                } else if d2 <= o2 {
                    img.blend(x, y, stroke, 255);
                }
            }
        }
        return;
    }
    insert_polygon(shape, c, size, &mut bufs.rail);
    bufs.pts.clear();
    for i in 0..bufs.rail.len() {
        let p = f.px(bufs.rail[i]);
        bufs.pts.push(p);
    }
    let poly = &bufs.pts;
    fill_poly(img, poly, fill, &mut bufs.xs);
    let n = poly.len();
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        for_capsule(w, h, a, b, sw, |x, y, p| {
            if seg_dist(p, a, b).0 <= sw && !inside(poly, p[0], p[1]) {
                img.blend(x, y, stroke, 255);
            }
        });
    }
}

/// Text with a one-pixel outline, rasterised through a mask that covers
/// only the visible part of the text's box (never larger than the image).
#[allow(clippy::too_many_arguments)]
pub(super) fn text_clipped(
    img: &mut Image,
    font: &BitmapFont,
    text: &str,
    x: i64,
    y: i64,
    scale: u32,
    fg: [u8; 3],
    outline: [u8; 3],
) {
    let tw = i64::from(font.text_width(text)).saturating_mul(i64::from(scale));
    let th = i64::from(font.height()) * i64::from(scale);
    let (iw, ih) = (i64::from(img.width), i64::from(img.height));
    let x0 = x.saturating_sub(1).clamp(0, iw);
    let y0 = y.saturating_sub(1).clamp(0, ih);
    let x1 = x.saturating_add(tw).saturating_add(1).clamp(0, iw);
    let y1 = y.saturating_add(th).saturating_add(1).clamp(0, ih);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // One extra pixel each side so glyphs just outside still outline.
    let (mx0, my0) = (x0 - 1, y0 - 1);
    let (mw, mh) = ((x1 - x0 + 2) as u32, (y1 - y0 + 2) as u32);
    let mut lit = vec![0u8; mw as usize * mh as usize];
    blit_text(font, text, &mut lit, mw, mh, x - mx0, y - my0, scale, 255);
    let (mwi, mhi) = (i64::from(mw), i64::from(mh));
    for my in 1..mhi - 1 {
        for mx in 1..mwi - 1 {
            let (px, py) = (mx0 + mx, my0 + my);
            if lit[(my * mwi + mx) as usize] != 0 {
                img.blend(px, py, fg, 255);
                continue;
            }
            let near = (-1..=1i64)
                .any(|dy| (-1..=1i64).any(|dx| lit[((my + dy) * mwi + mx + dx) as usize] != 0));
            if near {
                img.blend(px, py, outline, 255);
            }
        }
    }
}

/// The label of `lamp`: upper-cased, `_` as a space, at most
/// [`MAX_LABEL_CHARS`] characters.
fn label_text(lamp: &str) -> String {
    lamp.chars()
        .take(MAX_LABEL_CHARS)
        .map(|c| {
            if c == '_' {
                ' '
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect()
}

// Registration marks outside the live lens. Draw under the exact lane
// strokes, inserts and captions. Bound work even on user-authored layouts.
fn bezel(
    img: &mut Image,
    f: Frame,
    c: [f64; 2],
    size: f64,
    ink: [u8; 3],
    house: Option<super::look::Hand>,
) {
    let [x, y] = f.px(c);
    let radius = 0.5 * size * f.s;
    let k = max_f64(1., f.s);
    if !(4.0..=30.0).contains(&(radius / k))
        || !(0.0..f64::from(img.width)).contains(&x)
        || !(0.0..f64::from(img.height)).contains(&y)
    {
        return;
    }
    let (x, y, r) = (x as i64, y as i64, libm::ceil(radius) as i64);
    if let Some(house) = house {
        super::look::trim::bezel(img, house, x, y, r, k, ink);
        return;
    }
    let edge = mix(ink, WHITE, 112);
    // The shaded metal dial and tick marks sit behind the lens. Reserve
    // the full lamp colour for its luminous outline, even under a label.
    let ink = mix(ink, BLACK, 72);
    for (off, color) in [(11, BLACK), (9, edge), (7, BLACK), (4, ink), (3, BLACK)] {
        img.circle(x, y, r + libm::round(off as f64 * k) as i64, 0, color, 255);
    }
    for i in 0..18 {
        let a = f64::from(i) * core::f64::consts::TAU / 18.;
        let d = r as f64 + 6. * k;
        let u = x + libm::round(d * libm::cos(a)) as i64;
        let v = y + libm::round(d * libm::sin(a)) as i64;
        img.circle(
            u,
            v,
            libm::round(k) as i64,
            0,
            if i % 3 == 0 { WHITE } else { ink },
            255,
        );
    }
}

/// Size of one printed insert label of a table with a house style, in
/// millimetres on the playfield.
#[derive(Clone, Debug, PartialEq)]
pub struct LabelSize {
    /// The text as printed (after the hand's case rule).
    pub text: String,
    /// Cap height.
    pub cap_mm: f64,
    /// Height of the lower-case letters (the cap height when the text has
    /// none).
    pub x_height_mm: f64,
    /// Width of a full stroke.
    pub stroke_mm: f64,
    /// Width of the thinnest line drawn.
    pub hairline_mm: f64,
}

/// The size of every insert label the high-density playfield of `table`
/// prints in its house style, in insert order; empty when the table's
/// theme has no house style or its motif no print.
pub fn label_sizes(layout: &LayoutManifest, table: &TableManifest) -> Vec<LabelSize> {
    let theme = table.effective_theme();
    let look = super::look::Look::of(&theme);
    let (Some(house), Some(_)) = (look.house(), super::poster::Print::for_motif(&theme.motif))
    else {
        return Vec::new();
    };
    let hand = if look.label == super::look::Hand::Legacy {
        house
    } else {
        look.label
    };
    // The high-density drawing scale, 4 pixels per millimetre.
    let s = 4.0;
    let f = Frame { s, length: 0.0 };
    let strokes = super::look::specimen::strokes(hand);
    layout
        .inserts
        .iter()
        .filter_map(|ins| {
            let caption = insert_caption(&theme.motif, &ins.lamp);
            let (t, _, _, w, h, k, scale) = label_box(f, caption, 0.0, 0.0, Some(ins.shape))?;
            let text = super::look::tags::label_case(hand, &t);
            let (shape, _) =
                super::look::tags::label_shape(house, hand, &text, [w, h], k, label_gap(scale));
            let cap = shape.cap / s;
            let lower = text.chars().any(char::is_lowercase);
            Some(LabelSize {
                cap_mm: cap,
                x_height_mm: if lower { cap * strokes.x_height } else { cap },
                stroke_mm: cap * strokes.stroke,
                hairline_mm: cap * strokes.hairline,
                text,
            })
        })
        .collect()
}

/// One insert label as an illustrated playfield prints it at 4 pixels per
/// millimetre: `text` under a round insert lit in `stroke`, on black.
pub(crate) fn label_specimen(
    meta: &TableMeta,
    look: super::look::Look,
    text: &str,
    stroke: [u8; 3],
) -> Image {
    let f = Frame {
        s: 4.0,
        length: 40.0,
    };
    let mut img = Image::new(800, 160, ColorType::Rgb);
    label(
        &mut img,
        f,
        meta,
        text,
        100.0,
        36.0,
        stroke,
        &mut Vec::new(),
        Some(InsertShape::Circle),
        look,
        None,
    );
    img
}

/// The name printed under the insert of `lamp` on a table of `motif`.
fn insert_caption<'a>(motif: &str, lamp: &'a str) -> &'a str {
    let labels = match motif {
        "penny_fair" => ["10", "25", "50"],
        "bell_garden" => ["BELL 1", "BELL 2", "BELL 3"],
        "solar_relay" => ["A", "B", "C"],
        "night_post" => ["DEPOT", "LINE", "POST"],
        _ => ["", "", ""],
    };
    match (lamp, labels[0].is_empty()) {
        ("starboard", _) if motif == "deep_current" => "R",
        ("port", _) if motif == "deep_current" => "L",
        ("lamp01", false) => labels[0],
        ("lamp02", false) => labels[1],
        ("lamp03", false) => labels[2],
        _ => lamp,
    }
}

/// The text of an insert's label and its box: the text, the box's left
/// and top pixel, its width and height, pixels per millimetre (at least 1)
/// and the text's bitmap scale. `None` when there is nothing to print.
#[allow(clippy::type_complexity)]
fn label_box(
    f: Frame,
    lamp: &str,
    cx: f64,
    bottom_mm: f64,
    illustration: Option<InsertShape>,
) -> Option<(String, i64, i64, i64, i64, i64, u32)> {
    let illustrated = illustration.is_some();
    let right_edge = illustration == Some(InsertShape::Triangle);
    // The printed lens already conveys whether it is an arrow or lamp.
    // Keep the shot name and remove redundant device tags on illustrated boards.
    let caption = if illustrated {
        let name = lamp.strip_prefix("arrow_").unwrap_or(lamp);
        let name = name.strip_suffix("_lamp").unwrap_or(name);
        if name.is_empty() { lamp } else { name }
    } else {
        lamp
    };
    let t = label_text(caption);
    if t.is_empty() {
        return None;
    }
    // Top of the glyphs: the gap in mm below the outline, plus the text's
    // one-pixel outline and one pixel of rounding.
    let top = f.px([cx, bottom_mm - INSERT_LABEL_GAP_MM]);
    let k = libm::round(max_f64(1., f.s)) as i64;
    let y = libm::ceil(top[1]) + 2.0 * k as f64;
    let scale = if illustrated && t.len() <= 11 && !lamp.starts_with("lane_") {
        2
    } else {
        1
    };
    let scale = scale * k as u32;
    let tw = f64::from(FONT_5X7.text_width(&t) * scale);
    // The triangle points to the shot from one side. Hang its tag
    // to the left of that centreline to clear the following arrow.
    let x = libm::round(top[0] - if right_edge { tw } else { 0.5 * tw });
    let to_i = |v: f64| -> Option<i64> { (v.is_finite() && v.abs() < 1.0e15).then_some(v as i64) };
    let (x, y) = (to_i(x)?, to_i(y)?);
    let (w, h) = (
        i64::from(FONT_5X7.text_width(&t) * scale) + 2 * k,
        i64::from(FONT_5X7.height() * scale) + 2 * k,
    );
    Some((t, x, y, w, h, k, scale))
}

/// e: an insert's label, centred on `cx` (mm) below `bottom_mm` (the
/// lowest `y` of its outline). A label that would overlap one already in
/// `placed` (pixel boxes `[x0, y0, x1, y1)`) moves down a line, at most
/// [`LABEL_STAGGER_LINES`] times.
#[allow(clippy::too_many_arguments)]
fn label(
    img: &mut Image,
    f: Frame,
    meta: &TableMeta,
    lamp: &str,
    cx: f64,
    bottom_mm: f64,
    stroke: [u8; 3],
    placed: &mut Vec<[i64; 4]>,
    illustration: Option<InsertShape>,
    look: super::look::Look,
    probe: Option<&mut Vec<LabelProbe>>,
) {
    let illustrated = illustration.is_some();
    let Some((t, x, mut y, w, h, k, scale)) = label_box(f, lamp, cx, bottom_mm, illustration)
    else {
        return;
    };
    let mut fg = readable(palette_color(meta, 1), BLACK);
    if fg == stroke {
        let towards = if super::luma(stroke) >= 128 {
            BLACK
        } else {
            WHITE
        };
        fg = mix(stroke, towards, 96);
    }
    let outline = if stroke == BLACK { [24, 24, 24] } else { BLACK };
    {
        let hits = |y: i64, placed: &[[i64; 4]]| {
            let b = [x - k, y - k, x - k + w, y - k + h];
            placed
                .iter()
                .any(|p| b[0] < p[2] && p[0] < b[2] && b[1] < p[3] && p[1] < b[3])
        };
        for _ in 0..LABEL_STAGGER_LINES {
            if !hits(y, placed) {
                break;
            }
            y += h;
        }
        if let (true, Some(house)) = (illustrated, look.house()) {
            let hand = if look.label == super::look::Hand::Legacy {
                house
            } else {
                look.label
            };
            let (b, lines) = super::look::pen::record(|| {
                super::look::tags::tag(
                    img,
                    house,
                    hand,
                    &t,
                    [x, y, w, h],
                    k,
                    stroke,
                    label_gap(scale),
                )
            });
            placed.push(b);
            if let (Some(v), Some(line)) = (probe, lines.last()) {
                let region = grown(b, 2 * k, img);
                let (masks, at) = super::look::pen::glyph_inks(line);
                let glyphs = masks
                    .iter()
                    .zip(&line.shape.space_before)
                    .map(|(m, &sp)| (reframe(m, at, region), sp))
                    .collect();
                v.push(LabelProbe {
                    text: t,
                    styled: true,
                    px_per_mm: f.s,
                    region,
                    pixels: crop(img, region),
                    glyphs,
                });
            }
            return;
        }
        placed.push([x - k, y - k, x - k + w, y - k + h]);
        if illustrated {
            let edge = mix(stroke, WHITE, 80);
            img.fill_rect(
                x - 6 * k,
                y - 3 * k,
                x + w + 4 * k,
                y + h + 2 * k,
                outline,
                255,
            );
            img.fill_rect(x - 5 * k, y - 2 * k, x - 3 * k, y + h, edge, 255);
            img.fill_rect(x + w + k, y - 2 * k, x + w + 3 * k, y + h, edge, 255);
            fg = if stroke == WHITE {
                [242, 242, 240]
            } else {
                WHITE
            };
        }
        if k == 1 || !super::poster::caption(img, &t, [x, y], scale, fg, outline) {
            text_clipped(img, FONT_5X7, &t, x, y, scale, fg, outline);
        }
        if let Some(v) = probe {
            let b = if illustrated {
                [x - 6 * k, y - 3 * k, x + w + 4 * k, y + h + 2 * k]
            } else {
                [x - k, y - k, x - k + w, y - k + h]
            };
            let region = grown(b, 2 * k, img);
            let mut glyphs = Vec::new();
            let mut space = false;
            for (i, c) in t.chars().enumerate() {
                if c == ' ' {
                    space = true;
                    continue;
                }
                let mut one = Image::new(
                    (region[2] - region[0]).max(1) as u32,
                    (region[3] - region[1]).max(1) as u32,
                    ColorType::Rgb,
                );
                let c = c.to_string();
                let (gx, gy) = (x - region[0], y - region[1]);
                let cell = 6 * i64::from(scale) * i as i64;
                if k == 1
                    || !super::poster::caption(&mut one, &c, [gx + cell, gy], scale, WHITE, BLACK)
                {
                    let prefix: String = t.chars().take(i).collect();
                    let at = gx + i64::from(FONT_5X7.text_width(&prefix) * scale);
                    text_clipped(&mut one, FONT_5X7, &c, at, gy, scale, WHITE, BLACK);
                }
                let mut m = Mask::new(one.width, one.height);
                for (d, px) in m.data.iter_mut().zip(one.data.chunks_exact(3)) {
                    *d = px[0];
                }
                glyphs.push((m, space));
                space = false;
            }
            v.push(LabelProbe {
                text: t,
                styled: false,
                px_per_mm: f.s,
                region,
                pixels: crop(img, region),
                glyphs,
            });
        }
    }
}

/// The smallest clear gap, pixels, between the letters of a styled label
/// whose plain label is set at bitmap `scale`: the plain label's one-dot
/// gap, plus a pixel for the anti-aliased edges either side.
fn label_gap(scale: u32) -> f64 {
    f64::from(scale) + 1.0
}

/// `b` grown by `by` pixels on every side, clamped to `img`.
fn grown(b: [i64; 4], by: i64, img: &Image) -> [i64; 4] {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    [
        (b[0] - by).clamp(0, w),
        (b[1] - by).clamp(0, h),
        (b[2] + by).clamp(0, w),
        (b[3] + by).clamp(0, h),
    ]
}

/// The pixels of `img` inside `region`.
fn crop(img: &Image, region: [i64; 4]) -> Image {
    let mut out = Image::new(
        (region[2] - region[0]).max(1) as u32,
        (region[3] - region[1]).max(1) as u32,
        img.color,
    );
    let ch = img.data.len() / (img.width as usize * img.height as usize).max(1);
    for y in region[1]..region[3] {
        for x in region[0]..region[2] {
            let src = (y as usize * img.width as usize + x as usize) * ch;
            let dst =
                ((y - region[1]) as usize * out.width as usize + (x - region[0]) as usize) * ch;
            out.data[dst..dst + ch].copy_from_slice(&img.data[src..src + ch]);
        }
    }
    out
}

/// `m` (origin `at`) redrawn over `region`.
fn reframe(m: &Mask, at: [i64; 2], region: [i64; 4]) -> Mask {
    let mut out = Mask::new(
        (region[2] - region[0]).max(1) as u32,
        (region[3] - region[1]).max(1) as u32,
    );
    for y in 0..i64::from(out.h) {
        for x in 0..i64::from(out.w) {
            out.data[(y * i64::from(out.w) + x) as usize] =
                m.at(x + region[0] - at[0], y + region[1] - at[1]);
        }
    }
    out
}

/// One insert label as drawn on the high-density playfield, for measuring
/// how it reads.
#[derive(Clone, Debug)]
pub struct LabelProbe {
    /// The label's text.
    pub text: String,
    /// Whether it is drawn in the table's own look (else the plain label).
    pub styled: bool,
    /// Drawing pixels per playfield millimetre.
    pub px_per_mm: f64,
    /// The region `[x0, y0, x1, y1)` around the label, drawing pixels.
    pub region: [i64; 4],
    /// The finished pixels of `region` right after the label was drawn.
    pub pixels: Image,
    /// The ink of each glyph alone, as a coverage mask over `region`, and
    /// whether a word space comes before it.
    pub glyphs: Vec<(Mask, bool)>,
}

/// Every insert label of `table`'s high-density playfield as drawn, in
/// insert order (the same drawing as [`playfield_from_layout_hd`]); empty
/// when the table's motif has no illustrated print or the layout is too
/// big for the high-density drawing.
pub fn label_probes(
    meta: &TableMeta,
    layout: &LayoutManifest,
    table: &TableManifest,
) -> Vec<LabelProbe> {
    let (w, h) = playfield_mm(layout);
    if super::poster::Print::for_motif(&table.effective_theme().motif).is_none()
        || max_f32(w, h) >= PLAYFIELD_MAX_SIDE_PX as f32
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    draw(meta, layout, table, 4, Some(&mut out));
    out
}

/// f: the title band (black at [`TITLE_BAND_ALPHA`]) and `title`
/// (the theme's), upper-cased, in the colours of `meta`'s palette.
fn title_band(img: &mut Image, f: Frame, meta: &TableMeta, title: &str, band: [f32; 4]) {
    let top = f.px([0.0, f64::from(band[3])])[1];
    let bottom = f.px([0.0, f64::from(band[1])])[1];
    let (r0, r1) = centre_range(top, bottom, img.height);
    img.fill_rect(0, r0, i64::from(img.width), r1, BLACK, TITLE_BAND_ALPHA);
    let t = super::display_title(&TableMeta {
        title: title.to_owned(),
        palette: Vec::new(),
        seed: 0,
    });
    if t.is_empty() || r1 <= r0 {
        return;
    }
    let band_h = r1 - r0;
    let mut scale = fit_scale(FONT_8X16, &t, img.width.saturating_sub(16).max(1), 3);
    while scale > 1 && i64::from(FONT_8X16.height() * scale) + 4 > band_h {
        scale -= 1;
    }
    let s = i64::from(scale);
    let tw = i64::from(FONT_8X16.text_width(&t)) * s;
    let th = i64::from(FONT_8X16.height()) * s;
    let x = ((i64::from(img.width) - tw) / 2).max(0);
    let y = r0 + (band_h - th) / 2;
    let fg = readable(palette_color(meta, 1), BLACK);
    text_clipped(img, FONT_8X16, &t, x, y, scale, fg, BLACK);
}

/// Playfield art drawn from the table's layout (RGB; see the
/// [module docs](self) for the frame).
///
/// In paint order: (a) the theme background (gradient from `meta`'s palette
/// and the motif `table.effective_theme().motif`, see [`MOTIFS`]); (b) each
/// `lanes[i]` outlined by its two rails offset ±`width / 2`, stroked
/// [`LANE_STROKE_MM`] wide in exactly `palette_color(meta, 1)`; (c) in front
/// of each lane a filled arrow ([`LANE_ARROW_LENGTH_MM`] ×
/// [`LANE_ARROW_WIDTH_MM`], centroid [`LANE_ARROW_SETBACK_MM`] behind
/// `points[0]`, tip along `points[0] → points[1]`) in exactly
/// `palette_color(meta, 2)`; (d) each insert's shape filled with its lamp
/// colour mixed half with black and outlined [`INSERT_STROKE_MM`] outward in
/// exactly the lamp's colour (white without one); (e) its label (the lamp id
/// upper-cased, `_` as a space) below it in another colour; (f) the
/// [`title_band_mm`] band and the upper-cased `table.effective_theme().title`
/// (`[theme] title`, else `meta.name` of `table.toml`).
///
/// The random choices come from the kit's [`Pcg32`] seeded from
/// [`crate::meta_seed`] and the motif id. Never panics; clipped; non-finite
/// values are skipped.
pub fn playfield_from_layout(
    meta: &TableMeta,
    layout: &LayoutManifest,
    table: &TableManifest,
) -> Image {
    draw(meta, layout, table, 1, None)
}

/// Render an illustrated kit at up to 2 px/mm and 2048 px on the long
/// edge. The source paths, outlines, and text are drawn at twice the
/// output dimensions before a 2 × 2 area resolve. Generic motifs keep
/// their original pixel grid, as do layouts already at the output cap.
pub fn playfield_from_layout_hd(
    meta: &TableMeta,
    layout: &LayoutManifest,
    table: &TableManifest,
) -> Image {
    let (w, h) = playfield_mm(layout);
    if super::poster::Print::for_motif(&table.effective_theme().motif).is_none()
        || max_f32(w, h) >= PLAYFIELD_MAX_SIDE_PX as f32
    {
        return playfield_from_layout(meta, layout, table);
    }
    let img = draw(meta, layout, table, 4, None);
    let mut out = Image::new(img.width / 2, img.height / 2, ColorType::Rgb);
    let stride = img.width as usize * 3;
    for (row, dst) in img
        .data
        .chunks_exact(2 * stride)
        .zip(out.data.chunks_exact_mut(stride / 2))
    {
        for (x, pixel) in dst.chunks_exact_mut(3).enumerate() {
            for (ch, value) in pixel.iter_mut().enumerate() {
                let i = x * 6 + ch;
                let sum = [i, i + 3, i + stride, i + stride + 3]
                    .map(|j| u16::from(row[j]))
                    .into_iter()
                    .sum::<u16>();
                *value = ((sum + 2) / 4) as u8;
            }
        }
    }
    out
}

fn draw(
    meta: &TableMeta,
    layout: &LayoutManifest,
    table: &TableManifest,
    density: u32,
    mut probes: Option<&mut Vec<LabelProbe>>,
) -> Image {
    let (width, length) = playfield_mm(layout);
    let ((w, h), s) = if density == 1 {
        (playfield_size_px(layout), playfield_px_per_mm(layout))
    } else {
        let s = min_f32(2.0, PLAYFIELD_MAX_SIDE_PX as f32 / max_f32(width, length));
        let side = |n: f32| 2 * ((n * s).round() as u32).clamp(1, PLAYFIELD_MAX_SIDE_PX);
        ((side(width), side(length)), 2. * s)
    };
    let f = Frame {
        s: f64::from(s),
        length: f64::from(length),
    };
    let theme = table.effective_theme();
    let look = super::look::Look::of(&theme);
    let house = look.house();
    let motif = theme.motif;
    let mut rng = Pcg32::new(layout_seed(meta, &motif), STREAM_LAYOUT_PLAYFIELD);
    let mut img = Image::new(w, h, ColorType::Rgb);
    if density == 1 {
        background(&mut img, meta, &motif, f.s, &mut rng);
    }
    let print = super::poster::Print::for_motif(&motif);
    if let Some(print) = print {
        let ink = TableMeta {
            palette: theme.palette.clone(),
            ..meta.clone()
        };
        print.playfield(&mut img, &ink, layout, density, look);
    }
    let mut bufs = LaneBufs::default();
    let lane_colors = (palette_color(meta, 1), palette_color(meta, 2));
    // A themed table draws an uncoloured lamp's insert in its own
    // palette (entries after the ground colour, in insert order).
    let ink_of = |i: usize, lamp: &str| -> [u8; 3] {
        match (house, lamp_color(table, lamp)) {
            (_, Some(c)) => c,
            (Some(_), None) if theme.palette.len() > 1 => {
                theme.palette[1 + i % (theme.palette.len() - 1)]
            }
            _ => WHITE,
        }
    };
    let shapes = layout.inserts.iter().enumerate().filter_map(|(i, ins)| {
        let c = finite2(ins.position)?;
        let size = f64::from(ins.size);
        (size.is_finite() && size > 0.0).then_some((ins, c, size, ink_of(i, &ins.lamp)))
    });
    // Route stripes terminate behind the dial. A stripe sharing the
    // lamp colour must never visually extend the arrow into its lane.
    for l in &layout.lanes {
        lane(&mut img, f, &l.points, l.width, lane_colors, &mut bufs);
    }
    if print.is_some() {
        for (ins, c, size, rgb) in shapes.clone() {
            // A triangular insert is specified at its centroid. Its visible
            // bounding box is higher by one sixth of its full height.
            let mut socket = c;
            if ins.shape == InsertShape::Triangle {
                socket[1] += size * libm::sqrt(0.75) / 6.;
            }
            bezel(&mut img, f, socket, size, rgb, house);
        }
    }
    for (ins, c, size, rgb) in shapes.clone() {
        insert(&mut img, f, ins.shape, c, size, rgb, &mut bufs);
    }
    let mut placed = Vec::new();
    for (ins, c, size, rgb) in shapes {
        let bottom = insert_min_y(ins.shape, c, size) - INSERT_STROKE_MM;
        let caption = insert_caption(&motif, &ins.lamp);
        let side_tag = print.is_some() && ins.shape == InsertShape::Triangle;
        label(
            &mut img,
            f,
            meta,
            caption,
            c[0],
            if side_tag { bottom - 7.0 } else { bottom },
            rgb,
            &mut placed,
            print.map(|_| ins.shape),
            look,
            probes.as_deref_mut(),
        );
    }
    let band = title_band_mm(layout);
    if let Some(print) = print {
        let top = f.px([0.0, f64::from(band[3])])[1];
        let bottom = f.px([0.0, f64::from(band[1])])[1];
        let (r0, r1) = centre_range(top, bottom, img.height);
        print.mark(&mut img, meta, &theme.title, [r0, r1], density, look);
    } else {
        title_band(&mut img, f, meta, &theme.title, band);
    }
    img
}

#[cfg(test)]
mod tests;
