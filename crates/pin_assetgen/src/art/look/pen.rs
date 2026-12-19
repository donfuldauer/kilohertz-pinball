//! Shaping and rasterising the procedural alphabets: glyph skeletons laid
//! out along a line, transformed per hand (width, slant, bounce, ripple),
//! then inked with the hand's nib into anti-aliased coverage masks.
//!
//! All arithmetic is `f64` in a fixed order with `libm` for the
//! transcendental functions; masks are plain bytes.

use super::Hand;
use super::glyphs::{Path, Skeleton, glyph};
use crate::art::{ColorType, Image};
use pin_core::fmath::{max_f64, min_f64};

/// Coverage, 0–255, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
    /// Coverage per pixel.
    pub data: Vec<u8>,
}

impl Mask {
    /// An empty mask.
    pub fn new(w: u32, h: u32) -> Mask {
        Mask {
            w,
            h,
            data: vec![0; w as usize * h as usize],
        }
    }

    /// Coverage at `(x, y)`; 0 off the mask.
    pub fn at(&self, x: i64, y: i64) -> u8 {
        if x < 0 || y < 0 || x >= i64::from(self.w) || y >= i64::from(self.h) {
            return 0;
        }
        self.data[y as usize * self.w as usize + x as usize]
    }

    fn max_at(&mut self, x: i64, y: i64, v: u8) {
        if x < 0 || y < 0 || x >= i64::from(self.w) || y >= i64::from(self.h) {
            return;
        }
        let i = y as usize * self.w as usize + x as usize;
        self.data[i] = self.data[i].max(v);
    }

    /// Union (per-pixel maximum) with `other` (same size).
    pub fn union(&mut self, other: &Mask) {
        for (a, &b) in self.data.iter_mut().zip(&other.data) {
            *a = (*a).max(b);
        }
    }

    /// Removes `other`'s coverage: `a × (255 − b) / 255`.
    pub fn cut(&mut self, other: &Mask) {
        for (a, &b) in self.data.iter_mut().zip(&other.data) {
            *a = ((u32::from(*a) * (255 - u32::from(b)) + 127) / 255) as u8;
        }
    }

    /// Clears every row in `[y0, y1)` (fractional rows partially).
    pub fn cut_rows(&mut self, y0: f64, y1: f64) {
        for y in 0..self.h {
            let c = (min_f64(y1, f64::from(y) + 1.0) - max_f64(y0, f64::from(y))).clamp(0.0, 1.0);
            if c <= 0.0 {
                continue;
            }
            let keep = 1.0 - c;
            let row = &mut self.data[(y * self.w) as usize..((y + 1) * self.w) as usize];
            for v in row {
                *v = libm::round(f64::from(*v) * keep) as u8;
            }
        }
    }

    /// Pixels with coverage of at least half.
    pub fn solid(&self) -> usize {
        self.data.iter().filter(|&&v| v >= 128).count()
    }

    /// Bounding box `[x0, y0, x1, y1)` of coverage of at least half.
    pub fn bounds(&self) -> Option<[i64; 4]> {
        let mut b: Option<[i64; 4]> = None;
        for (i, &v) in self.data.iter().enumerate() {
            if v < 128 {
                continue;
            }
            let (x, y) = ((i % self.w as usize) as i64, (i / self.w as usize) as i64);
            b = Some(match b {
                None => [x, y, x + 1, y + 1],
                Some([a, c, d, e]) => [a.min(x), c.min(y), d.max(x + 1), e.max(y + 1)],
            });
        }
        b
    }

    /// Dilates by `r` pixels (square neighbourhood), keeping the maximum.
    pub fn grow(&self, r: i64) -> Mask {
        let mut tmp = self.clone();
        let (w, h) = (i64::from(self.w), i64::from(self.h));
        // Separable maximum: rows, then columns.
        for y in 0..h {
            for x in 0..w {
                let mut m = 0;
                for d in -r..=r {
                    m = m.max(self.at(x + d, y));
                }
                tmp.data[(y * w + x) as usize] = m;
            }
        }
        let mut out = tmp.clone();
        for y in 0..h {
            for x in 0..w {
                let mut m = 0;
                for d in -r..=r {
                    m = m.max(tmp.at(x, y + d));
                }
                out.data[(y * w + x) as usize] = m;
            }
        }
        out
    }

    /// Blends `ink` over `img` at offset `(ox, oy)` with the coverage
    /// scaled by `alpha`/255. On greyscale and RGBA layers coverage of at
    /// least half paints full white and nothing else (lamp masks stay
    /// binary).
    pub fn paint(&self, img: &mut Image, ox: i64, oy: i64, ink: [u8; 3], alpha: u8) {
        let w = i64::from(self.w);
        for (i, &v) in self.data.iter().enumerate() {
            if v == 0 {
                continue;
            }
            let (x, y) = (ox + i as i64 % w, oy + i as i64 / w);
            if img.color == ColorType::Rgb {
                let a = (u32::from(v) * u32::from(alpha) + 127) / 255;
                img.blend(x, y, ink, a as u8);
            } else if v >= 128 {
                img.blend(x, y, [255; 3], 255);
            }
        }
    }
}

/// A nib: the pixel offsets it covers are those whose image under `m`
/// has norm at most 1 (Euclidean for round and elliptical nibs, maximum
/// norm for square and rectangular ones).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Nib {
    m: [f64; 4],
    square: bool,
    /// Smallest radius in pixels (anti-aliasing scale).
    rmin: f64,
    /// Largest radius in pixels (bounding boxes).
    rmax: f64,
    /// Width ripple: amplitude (fraction) and period in pixels along x.
    ripple: Option<(f64, f64)>,
}

impl Nib {
    /// A round nib of radius `r` pixels.
    pub(crate) fn round(r: f64) -> Nib {
        let r = max_f64(r, 0.35);
        Nib {
            m: [1.0 / r, 0.0, 0.0, 1.0 / r],
            square: false,
            rmin: r,
            rmax: r,
            ripple: None,
        }
    }
    /// An axis-aligned rectangular nib, half sizes in pixels.
    pub(crate) fn rect(hx: f64, hy: f64) -> Nib {
        let (hx, hy) = (max_f64(hx, 0.35), max_f64(hy, 0.35));
        Nib {
            m: [1.0 / hx, 0.0, 0.0, 1.0 / hy],
            square: true,
            rmin: min_f64(hx, hy),
            rmax: libm::sqrt(hx * hx + hy * hy),
            ripple: None,
        }
    }
    /// An elliptical pen, radii in pixels, the long axis at `deg` degrees.
    pub(crate) fn pen(rx: f64, ry: f64, deg: f64) -> Nib {
        let (rx, ry) = (max_f64(rx, 0.35), max_f64(ry, 0.35));
        let a = deg.to_radians();
        let (c, s) = (libm::cos(a), libm::sin(a));
        // Rotate by -a, then scale.
        Nib {
            m: [c / rx, s / rx, -s / ry, c / ry],
            square: false,
            rmin: min_f64(rx, ry),
            rmax: max_f64(rx, ry),
            ripple: None,
        }
    }
    /// This nib with its size rippling along x.
    pub(crate) fn rippled(self, amp: f64, period: f64) -> Nib {
        Nib {
            ripple: Some((amp, max_f64(period, 1.0))),
            ..self
        }
    }
    fn apply(&self, v: [f64; 2]) -> [f64; 2] {
        [
            self.m[0] * v[0] + self.m[1] * v[1],
            self.m[2] * v[0] + self.m[3] * v[1],
        ]
    }
}

/// Distance (in nib space) from the origin to the segment `a b`.
fn nib_distance(a: [f64; 2], b: [f64; 2], square: bool) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    if !square {
        let len2 = d[0] * d[0] + d[1] * d[1];
        let t = if len2 > 0.0 {
            (-(a[0] * d[0] + a[1] * d[1]) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let p = [a[0] + d[0] * t, a[1] + d[1] * t];
        return libm::sqrt(p[0] * p[0] + p[1] * p[1]);
    }
    // Maximum norm: convex and piecewise linear in t, so the minimum is
    // at an end or where a component vanishes or the two are equal.
    let f = |t: f64| max_f64((a[0] + d[0] * t).abs(), (a[1] + d[1] * t).abs());
    let mut best = min_f64(f(0.0), f(1.0));
    let mut try_t = |num: f64, den: f64| {
        if den != 0.0 {
            let t = num / den;
            if (0.0..=1.0).contains(&t) {
                best = min_f64(best, f(t));
            }
        }
    };
    try_t(-a[0], d[0]);
    try_t(-a[1], d[1]);
    try_t(a[1] - a[0], d[0] - d[1]);
    try_t(-(a[0] + a[1]), d[0] + d[1]);
    best
}

/// Inks the polyline `pts` (pixels) into `mask` with `nib`.
pub(crate) fn ink_path(mask: &mut Mask, pts: &[[f64; 2]], nib: Nib) {
    if pts.is_empty() || pts.iter().any(|p| !(p[0].is_finite() && p[1].is_finite())) {
        return;
    }
    let one = [pts[0]];
    let pts = if pts.len() == 1 { &one[..] } else { pts };
    let grow = nib.rmax * nib.ripple.map_or(1.0, |(a, _)| 1.0 + a.abs()) + 1.5;
    let n = pts.len().max(2) - 1;
    for k in 0..n {
        let a = pts[k];
        let b = pts[(k + 1).min(pts.len() - 1)];
        let x0 = max_f64(libm::floor(min_f64(a[0], b[0]) - grow), 0.0) as i64;
        let x1 = min_f64(libm::ceil(max_f64(a[0], b[0]) + grow), f64::from(mask.w)) as i64;
        let y0 = max_f64(libm::floor(min_f64(a[1], b[1]) - grow), 0.0) as i64;
        let y1 = min_f64(libm::ceil(max_f64(a[1], b[1]) + grow), f64::from(mask.h)) as i64;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let s = nib.ripple.map_or(1.0, |(amp, per)| {
                    1.0 + amp * libm::sin(core::f64::consts::TAU * p[0] / per)
                });
                let ta = nib.apply([a[0] - p[0], a[1] - p[1]]);
                let tb = nib.apply([b[0] - p[0], b[1] - p[1]]);
                let d = nib_distance(ta, tb, nib.square) / s;
                let cov = ((1.0 - d) * nib.rmin * s + 0.5).clamp(0.0, 1.0);
                if cov > 0.0 {
                    mask.max_at(x, y, libm::round(cov * 255.0) as u8);
                }
            }
        }
    }
}

/// A shaped line of text in pixels: one entry per stroke, with whether
/// each end is free (touches no other stroke of its glyph).
#[derive(Clone, Debug, Default)]
pub struct Shape {
    /// Stroke centre lines, pixels relative to the line's origin (left
    /// edge, cap line at `y = 0`).
    pub strokes: Vec<Path>,
    /// Per stroke: `[start free, end free]`.
    pub free: Vec<[bool; 2]>,
    /// Per stroke: whether it closes on itself.
    pub closed: Vec<bool>,
    /// Advance width of the line in pixels.
    pub width: f64,
    /// Cap height in pixels.
    pub cap: f64,
}

/// The per-hand drawing parameters, in glyph units (cap height 10).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spec {
    /// Which glyph skeletons the hand draws.
    pub skeleton: Skeleton,
    /// Horizontal scale of the skeleton.
    pub wide: f64,
    /// Forward slant, units of x per unit of height above the baseline.
    pub slant: f64,
    /// Gap after each glyph.
    pub track: f64,
    /// Width of a space.
    pub space: f64,
    /// Every glyph shares one advance (typewriter).
    pub mono: Option<f64>,
}

/// The drawing parameters of `hand`.
pub(crate) fn spec(hand: Hand) -> Spec {
    use Skeleton::*;
    let s = |skeleton, wide, slant, track, space| Spec {
        skeleton,
        wide,
        slant,
        track,
        space,
        mono: None,
    };
    match hand {
        Hand::Legacy | Hand::Speed => s(Square, 1.45, 0.32, 1.7, 4.0),
        Hand::Instrument => s(Round, 1.0, 0.0, 2.6, 5.0),
        Hand::Stencil => s(Square, 1.12, 0.0, 2.6, 4.5),
        Hand::Tuscan => s(Square, 1.3, 0.0, 3.4, 5.0),
        Hand::Brush => s(Round, 0.92, 0.0, 2.1, 4.2),
        Hand::Inline => s(Round, 1.12, 0.0, 2.8, 5.0),
        Hand::Neon => s(Round, 1.0, 0.2, 2.6, 5.0),
        Hand::Ripple => s(Round, 0.86, 0.0, 2.0, 4.5),
        Hand::Mono => Spec {
            mono: Some(9.0),
            ..s(Round, 0.82, 0.0, 0.0, 9.0)
        },
        Hand::Typewriter => Spec {
            mono: Some(9.4),
            ..s(Round, 0.8, 0.0, 0.0, 9.4)
        },
        Hand::Condensed => s(Square, 0.82, 0.0, 1.6, 3.2),
        Hand::Plain => s(Round, 0.95, 0.0, 1.9, 4.2),
    }
}

/// Moves the end of `path` (`at_end`) back along it by `gap`.
fn trim(path: &mut Path, gap: f64, at_end: bool) {
    if path.len() < 2 {
        return;
    }
    if at_end {
        path.reverse();
    }
    let mut left = gap;
    while path.len() >= 2 && left > 0.0 {
        let (a, b) = (path[0], path[1]);
        let len = libm::sqrt((b[0] - a[0]) * (b[0] - a[0]) + (b[1] - a[1]) * (b[1] - a[1]));
        if len > left {
            let t = left / len;
            path[0] = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            left = 0.0;
        } else {
            path.remove(0);
            left -= len;
        }
    }
    if at_end {
        path.reverse();
    }
}

fn dist_point_seg(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    nib_distance(
        [a[0] - p[0], a[1] - p[1]],
        [b[0] - p[0], b[1] - p[1]],
        false,
    )
}

/// Which ends of each path touch another stroke (or the same stroke away
/// from that end), within `tol` units; and which paths are closed.
fn joins(paths: &[Path], tol: f64) -> (Vec<[bool; 2]>, Vec<bool>) {
    let mut free = Vec::with_capacity(paths.len());
    let mut closed = Vec::with_capacity(paths.len());
    for (i, p) in paths.iter().enumerate() {
        let (first, last) = (p[0], p[p.len() - 1]);
        let d = libm::sqrt((first[0] - last[0]).powi(2) + (first[1] - last[1]).powi(2));
        let is_closed = p.len() > 2 && d < 0.05;
        closed.push(is_closed);
        let touches = |e: [f64; 2], skip_from: usize, skip_to: usize| {
            paths.iter().enumerate().any(|(j, q)| {
                let segs = q.len().saturating_sub(1);
                (0..segs).any(|k| {
                    if j == i && (skip_from..skip_to).contains(&k) {
                        return false;
                    }
                    dist_point_seg(e, q[k], q[k + 1]) < tol
                }) || (q.len() == 1 && j != i && dist_point_seg(e, q[0], q[0]) < tol)
            })
        };
        let n = p.len().saturating_sub(1);
        // Skip the segments next to the end itself (two, so a sharp
        // corner at the end is not a join).
        free.push([
            !is_closed && !touches(first, 0, 2.min(n)),
            !is_closed && !touches(last, n.saturating_sub(2), n),
        ]);
    }
    (free, closed)
}

/// Applies the hand's case rule to `text`.
pub(crate) fn cased(hand: Hand, text: &str, title: bool) -> String {
    match (hand, title) {
        (Hand::Inline, true) => text.to_lowercase(),
        (Hand::Brush, true) => {
            let mut out = String::new();
            let mut start = true;
            for c in text.chars() {
                if start {
                    out.extend(c.to_uppercase());
                } else {
                    out.extend(c.to_lowercase());
                }
                start = c == ' ';
            }
            out
        }
        (Hand::Brush | Hand::Inline | Hand::Mono | Hand::Typewriter | Hand::Plain, false) => {
            text.to_owned()
        }
        _ => text.to_uppercase(),
    }
}

/// Lays out `text` (already cased) in `hand` at cap height `cap` pixels,
/// horizontally condensed by `squeeze` (1 = natural width).
pub(crate) fn shape(hand: Hand, text: &str, cap: f64, squeeze: f64) -> Shape {
    let sp = spec(hand);
    let k = cap / 10.0;
    let mut out = Shape {
        cap,
        ..Shape::default()
    };
    let mut pen = 0.0;
    let mut index = 0usize;
    for c in text.chars() {
        if c == ' ' {
            pen += sp.mono.unwrap_or(sp.space) * squeeze;
            continue;
        }
        let Some(g) = glyph(sp.skeleton, c) else {
            continue;
        };
        let gw = g.width * sp.wide;
        let left = match sp.mono {
            Some(cell) => pen + max_f64(cell - gw, 0.0) / 2.0 * squeeze,
            None => pen,
        };
        // Bounce: alternate glyphs ride up and down, and lean a little.
        let (dy, tilt) = if hand == Hand::Brush {
            let s = if index.is_multiple_of(2) { 1.0 } else { -1.0 };
            (0.5 * s, -0.045 * s)
        } else {
            (0.0, 0.0)
        };
        let (fr, cl) = joins(&g.paths, 0.45);
        for (path, (f, c)) in g.paths.iter().zip(fr.into_iter().zip(cl)) {
            let pts: Path = path
                .iter()
                .map(|&[x, y]| {
                    let cx = gw / 2.0;
                    let x = x * sp.wide;
                    let (x, y) = (x + (y - 5.0) * tilt, y - (x - cx) * tilt + dy);
                    let x = left + x * squeeze + (10.0 - y) * sp.slant;
                    let y = if hand == Hand::Ripple {
                        y + 0.5 * libm::sin(core::f64::consts::TAU * x / 17.0)
                    } else {
                        y
                    };
                    [x * k, y * k]
                })
                .collect();
            out.strokes.push(pts);
            out.free.push(f);
            out.closed.push(c);
        }
        pen += match sp.mono {
            Some(cell) => cell * squeeze,
            None => (gw + sp.track) * squeeze,
        };
        index += 1;
    }
    let tail = if sp.mono.is_some() {
        0.0
    } else {
        sp.track * squeeze
    };
    out.width = max_f64(pen - tail, 0.0) * k;
    out
}

/// The natural width in pixels of `text` (cased) in `hand` at `cap`.
pub(crate) fn measure(hand: Hand, text: &str, cap: f64) -> f64 {
    shape(hand, text, cap, 1.0).width + overhang(hand, cap)
}

/// Extra width taken by slant and nib beyond the advance.
fn overhang(hand: Hand, cap: f64) -> f64 {
    let sp = spec(hand);
    cap * sp.slant + 2.0 * weight(hand) * cap / 10.0
}

/// Shapes `text` to fit `max_w` pixels: condensed down to 86 % first,
/// then smaller. Returns the shape (cap may be below `cap`).
pub(crate) fn fit(hand: Hand, text: &str, cap: f64, max_w: f64) -> Shape {
    let natural = measure(hand, text, cap);
    if natural <= max_w || natural <= 0.0 {
        return shape(hand, text, cap, 1.0);
    }
    let squeeze = max_f64(max_w / natural, 0.86);
    let s = shape(hand, text, cap, squeeze);
    let w = s.width + overhang(hand, cap);
    if w <= max_w {
        return s;
    }
    let smaller = cap * max_w / max_f64(w, 1.0);
    shape(hand, text, max_f64(smaller, 1.0), squeeze)
}

/// Half stroke weight in glyph units.
pub(crate) fn weight(hand: Hand) -> f64 {
    match hand {
        Hand::Legacy | Hand::Speed => 1.05,
        Hand::Instrument => 0.62,
        Hand::Stencil => 1.2,
        Hand::Tuscan => 1.45,
        Hand::Brush => 1.05,
        Hand::Inline => 1.4,
        Hand::Neon => 0.8,
        Hand::Ripple => 0.85,
        Hand::Mono => 0.55,
        Hand::Typewriter => 0.62,
        Hand::Condensed => 0.85,
        Hand::Plain => 0.6,
    }
}

/// The inked layers of a shaped line.
#[derive(Clone, Debug)]
pub struct Inked {
    /// The letter bodies (what reads as the text).
    pub body: Mask,
    /// A thin highlight line inside the strokes (Tuscan inline, neon core).
    pub line: Option<Mask>,
    /// A soft halo around the letters (neon glow, stencil overspray).
    pub glow: Option<Mask>,
    /// Pixel offset of the masks' origin in the target.
    pub at: [i64; 2],
}

/// Inks `shape` in `hand` into masks covering `[x, y, x + w, y + h)` of
/// the target; `(ox, oy)` places the shape's origin in target pixels.
pub(crate) fn ink(hand: Hand, shape: &Shape, ox: f64, oy: f64, area: [i64; 4]) -> Inked {
    let [x0, y0, x1, y1] = area;
    let (w, h) = ((x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32);
    let k = shape.cap / 10.0;
    let r = weight(hand) * k;
    let place = |p: &Path| -> Path {
        p.iter()
            .map(|&[x, y]| [x + ox - x0 as f64, y + oy - y0 as f64])
            .collect()
    };
    let mut paths: Vec<Path> = shape.strokes.iter().map(place).collect();
    // Bridges and tube gaps: open strokes where they meet another.
    let gap = match hand {
        Hand::Stencil => (2.0 * weight(hand) + 1.0) * k,
        Hand::Neon => (2.0 * weight(hand) + 0.7) * k,
        _ => 0.0,
    };
    if gap > 0.0 {
        let mut split = Vec::new();
        for (i, p) in paths.iter_mut().enumerate() {
            if shape.closed[i] && p.len() > 3 {
                // Open a loop at its top and bottom.
                let top = (0..p.len())
                    .min_by(|&a, &b| p[a][1].total_cmp(&p[b][1]))
                    .unwrap_or(0);
                let bottom = (0..p.len())
                    .max_by(|&a, &b| p[a][1].total_cmp(&p[b][1]))
                    .unwrap_or(0);
                let mut ring: Path = p[..p.len() - 1].to_vec();
                ring.rotate_left(top);
                let b = (bottom + ring.len() - top) % ring.len();
                let mut first: Path = ring[..=b].to_vec();
                let mut second: Path = ring[b..].to_vec();
                second.push(ring[0]);
                for q in [&mut first, &mut second] {
                    trim(q, gap / 2.0, false);
                    trim(q, gap / 2.0, true);
                }
                *p = first;
                split.push(second);
                continue;
            }
            if !shape.free[i][0] {
                trim(p, gap, false);
            }
            if !shape.free[i][1] {
                trim(p, gap, true);
            }
        }
        paths.extend(split);
    }
    let nib = match hand {
        Hand::Legacy | Hand::Speed | Hand::Stencil => Nib::rect(r, r),
        Hand::Condensed => Nib::rect(r, r * 0.8),
        Hand::Tuscan => Nib::rect(r, r * 0.32),
        Hand::Brush => Nib::pen(r, r * 0.38, -38.0),
        Hand::Ripple => Nib::round(r).rippled(0.38, 0.9 * shape.cap),
        _ => Nib::round(r),
    };
    let mut body = Mask::new(w, h);
    for p in &paths {
        ink_path(&mut body, p, nib);
    }
    let mut line = None;
    let mut glow = None;
    match hand {
        Hand::Speed => {
            // Two horizontal speed cuts across the lower half.
            for (a, b) in [(5.5, 6.1), (7.3, 7.85)] {
                body.cut_rows(oy - y0 as f64 + a * k, oy - y0 as f64 + b * k);
            }
        }
        Hand::Tuscan => {
            // Split serifs at the free ends of upright strokes.
            for (i, p) in shape.strokes.iter().enumerate() {
                let p = place(p);
                for (end, free) in [(0usize, shape.free[i][0]), (1, shape.free[i][1])] {
                    if !free || p.len() < 2 {
                        continue;
                    }
                    let (e, n) = if end == 0 {
                        (p[0], p[1])
                    } else {
                        (p[p.len() - 1], p[p.len() - 2])
                    };
                    let (dx, dy) = (n[0] - e[0], n[1] - e[1]);
                    if dy.abs() < 1.5 * dx.abs() {
                        continue;
                    }
                    let up = if dy > 0.0 { -1.0 } else { 1.0 };
                    let y = e[1] + up * 0.15 * k;
                    let half = 2.4 * r;
                    let mut bar = Mask::new(w, h);
                    ink_path(
                        &mut bar,
                        &[[e[0] - half, y], [e[0] + half, y]],
                        Nib::rect(0.1 * r, 0.55 * r),
                    );
                    // The split: a small notch at the outer edge.
                    let mut notch = Mask::new(w, h);
                    let tip = [e[0], y + up * 0.75 * r];
                    ink_path(
                        &mut notch,
                        &[[e[0], y - up * 0.05 * r], tip],
                        Nib::round(0.32 * r),
                    );
                    bar.cut(&notch);
                    body.union(&bar);
                }
            }
            let mut hi = Mask::new(w, h);
            for p in &paths {
                ink_path(&mut hi, p, Nib::rect(0.2 * r, 0.06 * r));
            }
            line = Some(hi);
        }
        Hand::Brush | Hand::Ripple => {
            // Round, bubbled terminals at free ends.
            let t = if hand == Hand::Brush { 0.62 } else { 1.3 };
            for (i, p) in paths.iter().enumerate() {
                if p.len() < 2 || i >= shape.free.len() {
                    continue;
                }
                for (j, free) in [(0, shape.free[i][0]), (p.len() - 1, shape.free[i][1])] {
                    if free {
                        ink_path(&mut body, &[p[j]], Nib::round(r * t));
                    }
                }
            }
        }
        Hand::Inline => {
            let mut mid = Mask::new(w, h);
            let mut core = Mask::new(w, h);
            for p in &paths {
                ink_path(&mut mid, p, Nib::round(r * 0.64));
                ink_path(&mut core, p, Nib::round(r * 0.22));
            }
            body.cut(&mid);
            body.union(&core);
        }
        Hand::Neon => {
            let mut bore = Mask::new(w, h);
            for p in &paths {
                ink_path(&mut bore, p, Nib::round(r * 0.42));
            }
            let mut tube = body.clone();
            tube.cut(&bore);
            let mut halo = Mask::new(w, h);
            for p in &paths {
                ink_path(&mut halo, p, Nib::round(r * 3.2));
            }
            glow = Some(halo);
            line = Some(bore);
            body = tube;
        }
        Hand::Stencil => {
            glow = Some(body.grow(max_f64(0.35 * k, 1.0) as i64));
        }
        _ => {}
    }
    Inked {
        body,
        line,
        glow,
        at: [x0, y0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nib_coverage_is_bounded_and_centred() {
        for nib in [
            Nib::round(3.0),
            Nib::rect(3.0, 1.0),
            Nib::pen(4.0, 1.5, 30.0),
            Nib::round(2.0).rippled(0.3, 12.0),
        ] {
            let mut m = Mask::new(40, 40);
            ink_path(&mut m, &[[10.0, 20.0], [30.0, 20.0]], nib);
            assert_eq!(m.at(20, 19), 255);
            assert_eq!(m.at(20, 2), 0);
            assert_eq!(m.at(2, 20), 0);
        }
        // Non-finite input draws nothing and never panics.
        let mut m = Mask::new(8, 8);
        ink_path(&mut m, &[[f64::NAN, 1.0], [2.0, 2.0]], Nib::round(2.0));
        assert!(m.data.iter().all(|&v| v == 0));
        ink_path(&mut m, &[], Nib::round(2.0));
    }

    #[test]
    fn square_nib_distance_matches_brute_force() {
        let a = [-3.0, 2.0];
        let b = [5.0, -1.5];
        let mut best = f64::MAX;
        for i in 0..=10_000 {
            let t = f64::from(i) / 10_000.0;
            let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            best = min_f64(best, max_f64(p[0].abs(), p[1].abs()));
        }
        assert!((nib_distance(a, b, true) - best).abs() < 1e-3);
    }

    #[test]
    fn trim_shortens_by_arc_length() {
        let mut p = vec![[0.0, 0.0], [3.0, 0.0], [3.0, 4.0]];
        trim(&mut p, 4.0, false);
        assert_eq!(p, vec![[3.0, 1.0], [3.0, 4.0]]);
        trim(&mut p, 1.0, true);
        assert_eq!(p, vec![[3.0, 1.0], [3.0, 3.0]]);
    }

    #[test]
    fn joins_find_free_ends() {
        // A "T": both ends of the bar are free; the stem's top is joined.
        let bar = vec![[0.0, 0.0], [8.0, 0.0]];
        let stem = vec![[4.0, 0.0], [4.0, 10.0]];
        let (free, closed) = joins(&[bar, stem], 0.45);
        assert_eq!(free, vec![[true, true], [false, true]]);
        assert_eq!(closed, vec![false, false]);
    }
}
