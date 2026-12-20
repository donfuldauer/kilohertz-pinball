//! #532 KP-235 image-quality metrics: Rec. 601 luma, SSIM and the
//! stair-step width of an edge, shared by the pin_render harness tests and
//! the pin_app shipped-tables run (`#[path]`-included there).
//!
//! Definitions (the brief's binding metrics):
//!
//! * **Luma**: `0.299 R + 0.587 G + 0.114 B` of the 8-bit sRGB output bytes.
//! * **SSIM**: the mean structural similarity of two equal-sized luma
//!   images, standard form: Gaussian 11×11 window, σ 1.5, K1 0.01, K2 0.03,
//!   L 255, over every window fully inside the image (no padding).
//! * **Stair-step width** of an edge region: the dark and bright plateau
//!   levels are the medians of the 10 % darkest and 10 % brightest luma of
//!   the *High* frame in the region; scan lines run across the edge; each
//!   scan line gives the single sub-pixel position where luma crosses the
//!   mid level (linear interpolation between adjacent pixel centres; no
//!   crossing or more than one: the line is skipped). A stair-step is a
//!   maximal run of consecutive scan lines `i..=j` over which the Minimum
//!   track stays within 0.2 px of its value at `i` while the High track
//!   moves by at least 0.5 px from `i` to `j`; its width is `j − i + 1`.
#![allow(dead_code)]

/// Window radius of the SSIM Gaussian (11×11).
pub const SSIM_RADIUS: usize = 5;
/// Standard deviation of the SSIM Gaussian (px).
pub const SSIM_SIGMA: f64 = 1.5;
/// SSIM stabiliser `C1 = (K1·L)²`.
pub const SSIM_C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
/// SSIM stabiliser `C2 = (K2·L)²`.
pub const SSIM_C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);
/// A Minimum track this close to its run start (px) counts as "flat".
pub const FLAT_TOLERANCE_PX: f64 = 0.2;
/// The High track must move at least this far (px) for a flat Minimum run
/// to be a stair-step.
pub const HIGH_MOVE_PX: f64 = 0.5;
/// Margin around a feature that makes its edge region (px).
pub const REGION_MARGIN_PX: i64 = 8;

/// A luma image (one `f64` per pixel, row-major).
#[derive(Clone, Debug, PartialEq)]
pub struct Luma {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Luma values, `0.0..=255.0` for images from bytes.
    pub px: Vec<f64>,
}

impl Luma {
    /// Rec. 601 luma of row-major RGBA8 pixels.
    pub fn from_rgba(width: usize, height: usize, rgba: &[[u8; 4]]) -> Luma {
        assert_eq!(rgba.len(), width * height, "pixel count");
        Luma {
            width,
            height,
            px: rgba.iter().map(|p| luma601(*p)).collect(),
        }
    }

    /// An image from a function of the pixel position.
    pub fn from_fn(width: usize, height: usize, f: impl Fn(usize, usize) -> f64) -> Luma {
        let mut px = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                px.push(f(x, y));
            }
        }
        Luma { width, height, px }
    }

    /// Value at column `x`, row `y`.
    pub fn at(&self, x: usize, y: usize) -> f64 {
        self.px[y * self.width + x]
    }
}

/// Rec. 601 luma of an 8-bit sRGB pixel (alpha ignored).
pub fn luma601(p: [u8; 4]) -> f64 {
    0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])
}

/// The normalised 1-D Gaussian of the SSIM window (11 taps, σ 1.5).
pub fn gaussian_taps() -> [f64; 2 * SSIM_RADIUS + 1] {
    let mut w = [0.0; 2 * SSIM_RADIUS + 1];
    for (i, t) in w.iter_mut().enumerate() {
        let d = i as f64 - SSIM_RADIUS as f64;
        *t = (-d * d / (2.0 * SSIM_SIGMA * SSIM_SIGMA)).exp();
    }
    let sum: f64 = w.iter().sum();
    w.map(|t| t / sum)
}

/// Separable "valid" Gaussian filter of `src` (`w`×`h`): the output is
/// `(w − 10)×(h − 10)`, one value per fully inside window.
fn blur_valid(src: &[f64], w: usize, h: usize, taps: &[f64]) -> Vec<f64> {
    let n = taps.len();
    let (ow, oh) = (w + 1 - n, h + 1 - n);
    let mut rows = vec![0.0; ow * h];
    for y in 0..h {
        let line = &src[y * w..(y + 1) * w];
        for x in 0..ow {
            rows[y * ow + x] = taps.iter().zip(&line[x..x + n]).map(|(t, v)| t * v).sum();
        }
    }
    let mut out = vec![0.0; ow * oh];
    for y in 0..oh {
        for x in 0..ow {
            let mut s = 0.0;
            for (k, t) in taps.iter().enumerate() {
                s += t * rows[(y + k) * ow + x];
            }
            out[y * ow + x] = s;
        }
    }
    out
}

/// Mean SSIM of `a` and `b` (equal sizes, at least 11×11) over every
/// 11×11 window fully inside the image. Identical images give 1.0; the
/// index is symmetric.
pub fn ssim(a: &Luma, b: &Luma) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height), "SSIM sizes");
    let n = 2 * SSIM_RADIUS + 1;
    assert!(
        a.width >= n && a.height >= n,
        "SSIM needs at least {n}x{n} pixels"
    );
    let taps = gaussian_taps();
    let (w, h) = (a.width, a.height);
    let sq = |v: &[f64]| v.iter().map(|x| x * x).collect::<Vec<_>>();
    let ab: Vec<f64> = a.px.iter().zip(&b.px).map(|(x, y)| x * y).collect();
    let mu_a = blur_valid(&a.px, w, h, &taps);
    let mu_b = blur_valid(&b.px, w, h, &taps);
    let aa = blur_valid(&sq(&a.px), w, h, &taps);
    let bb = blur_valid(&sq(&b.px), w, h, &taps);
    let abm = blur_valid(&ab, w, h, &taps);
    let mut sum = 0.0;
    for i in 0..mu_a.len() {
        let (ma, mb) = (mu_a[i], mu_b[i]);
        let va = (aa[i] - ma * ma).max(0.0);
        let vb = (bb[i] - mb * mb).max(0.0);
        let cov = abm[i] - ma * mb;
        sum += ((2.0 * ma * mb + SSIM_C1) * (2.0 * cov + SSIM_C2))
            / ((ma * ma + mb * mb + SSIM_C1) * (va + vb + SSIM_C2));
    }
    sum / mu_a.len() as f64
}

/// A rectangle of pixels: columns `x0..x1`, rows `y0..y1` (half-open).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Region {
    /// First column.
    pub x0: usize,
    /// First row.
    pub y0: usize,
    /// One past the last column.
    pub x1: usize,
    /// One past the last row.
    pub y1: usize,
}

impl Region {
    /// The box `[x0, x1) × [y0, y1)` (may extend past the image) grown by
    /// [`REGION_MARGIN_PX`] and clipped to a `width`×`height` image; `None`
    /// when nothing is left.
    pub fn around(
        (x0, y0, x1, y1): (f64, f64, f64, f64),
        width: usize,
        height: usize,
    ) -> Option<Region> {
        let clip = |v: f64, max: usize| -> usize {
            if v.is_nan() {
                0
            } else {
                v.clamp(0.0, max as f64) as usize
            }
        };
        let m = REGION_MARGIN_PX as f64;
        let r = Region {
            x0: clip((x0 - m).floor(), width),
            y0: clip((y0 - m).floor(), height),
            x1: clip((x1 + m).ceil(), width),
            y1: clip((y1 + m).ceil(), height),
        };
        (r.x1 > r.x0 + 1 && r.y1 > r.y0 + 1).then_some(r)
    }
}

/// The direction of the scan lines of an edge region.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scan {
    /// One scan line per row (an edge closer to vertical).
    Rows,
    /// One scan line per column (an edge closer to horizontal).
    Columns,
}

impl Scan {
    /// The scan direction across an edge with direction `(dx, dy)`: rows
    /// when the edge is closer to vertical (`|dy| ≥ |dx|`).
    pub fn across(dx: f64, dy: f64) -> Scan {
        if dy.abs() >= dx.abs() {
            Scan::Rows
        } else {
            Scan::Columns
        }
    }
}

/// The dark and bright plateau levels of `img` in `r`: the medians of the
/// 10 % darkest and the 10 % brightest values (at least one value each).
pub fn plateaus(img: &Luma, r: Region) -> (f64, f64) {
    let mut v: Vec<f64> = (r.y0..r.y1)
        .flat_map(|y| (r.x0..r.x1).map(move |x| (x, y)))
        .map(|(x, y)| img.at(x, y))
        .collect();
    assert!(!v.is_empty(), "empty region");
    v.sort_by(f64::total_cmp);
    let k = (v.len() / 10).max(1);
    let median = |s: &[f64]| {
        let m = s.len() / 2;
        if s.len() % 2 == 1 {
            s[m]
        } else {
            0.5 * (s[m - 1] + s[m])
        }
    };
    (median(&v[..k]), median(&v[v.len() - k..]))
}

/// The single position along `line` (pixel-centre index units) where the
/// values cross `level`, linearly interpolated between adjacent centres;
/// `None` when there is no crossing or more than one. A crossing is a pair
/// of neighbours on different sides of `level` (`v < level` against
/// `v ≥ level`).
pub fn single_crossing(line: &[f64], level: f64) -> Option<f64> {
    let mut found = None;
    for k in 0..line.len().saturating_sub(1) {
        let (a, b) = (line[k], line[k + 1]);
        if (a < level) != (b < level) {
            if found.is_some() {
                return None;
            }
            found = Some(k as f64 + (level - a) / (b - a));
        }
    }
    found
}

/// The crossing track of `img` in `r` along `scan` at `level`: one entry
/// per scan line (rows top to bottom, or columns left to right).
pub fn track(img: &Luma, r: Region, scan: Scan, level: f64) -> Vec<Option<f64>> {
    match scan {
        Scan::Rows => (r.y0..r.y1)
            .map(|y| {
                let line: Vec<f64> = (r.x0..r.x1).map(|x| img.at(x, y)).collect();
                single_crossing(&line, level)
            })
            .collect(),
        Scan::Columns => (r.x0..r.x1)
            .map(|x| {
                let line: Vec<f64> = (r.y0..r.y1).map(|y| img.at(x, y)).collect();
                single_crossing(&line, level)
            })
            .collect(),
    }
}

/// The widest stair-step (scan lines) of two crossing tracks of equal
/// length: the longest run `i..=j` of consecutive lines where both tracks
/// are defined, `|p_min[k] − p_min[i]| ≤ 0.2` for every `k` in the run
/// (the run is extended as far as that holds), and `|p_high[j] −
/// p_high[i]| ≥ 0.5`. 0 when there is none.
pub fn widest_stair_step(p_min: &[Option<f64>], p_high: &[Option<f64>]) -> usize {
    assert_eq!(p_min.len(), p_high.len(), "track lengths");
    let both = |k: usize| p_min[k].zip(p_high[k]);
    let mut widest = 0;
    for i in 0..p_min.len() {
        let Some((m0, h0)) = both(i) else { continue };
        let mut j = i;
        while j + 1 < p_min.len() {
            match both(j + 1) {
                Some((m, _)) if (m - m0).abs() <= FLAT_TOLERANCE_PX => j += 1,
                _ => break,
            }
        }
        let (_, hj) = both(j).expect("defined in the run");
        if (hj - h0).abs() >= HIGH_MOVE_PX {
            widest = widest.max(j - i + 1);
        }
    }
    widest
}

/// The result of one edge region (see [`stair_step`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct StairStep {
    /// Widest stair-step (output pixels).
    pub width: usize,
    /// Scan lines with a crossing in both frames.
    pub lines: usize,
    /// Dark and bright plateau of the High frame.
    pub plateaus: (f64, f64),
}

/// The stair-step measurement of the Minimum frame `min` against the High
/// frame `high` in region `r` with scan lines along `scan`.
pub fn stair_step(min: &Luma, high: &Luma, r: Region, scan: Scan) -> StairStep {
    assert_eq!((min.width, min.height), (high.width, high.height));
    let (dark, bright) = plateaus(high, r);
    let level = 0.5 * (dark + bright);
    let p_min = track(min, r, scan, level);
    let p_high = track(high, r, scan, level);
    let lines = p_min
        .iter()
        .zip(&p_high)
        .filter(|(a, b)| a.is_some() && b.is_some())
        .count();
    StairStep {
        width: widest_stair_step(&p_min, &p_high),
        lines,
        plateaus: (dark, bright),
    }
}

/// The four edge regions of a ball silhouette of centre `(cx, cy)` and
/// radius `r` (px): left and right arcs (scanned by rows, the rows within
/// `r·sin 45°` of the centre) and top and bottom arcs (scanned by columns),
/// each from the centre to the silhouette plus [`REGION_MARGIN_PX`]. Each
/// arc is closer to vertical or horizontal so every scan line crosses it
/// once.
pub fn ball_regions(
    (cx, cy): (f64, f64),
    r: f64,
    width: usize,
    height: usize,
) -> Vec<(&'static str, Region, Scan)> {
    let s = r * std::f64::consts::FRAC_1_SQRT_2;
    let m = REGION_MARGIN_PX as f64;
    // `around` adds the margin on every side; the inner side is taken back
    // so the region ends at the centre line (one crossing per line).
    let boxes = [
        (
            "ball left",
            (cx - r, cy - s + m, cx - m, cy + s - m),
            Scan::Rows,
        ),
        (
            "ball right",
            (cx + m, cy - s + m, cx + r, cy + s - m),
            Scan::Rows,
        ),
        (
            "ball top",
            (cx - s + m, cy - r, cx + s - m, cy - m),
            Scan::Columns,
        ),
        (
            "ball bottom",
            (cx - s + m, cy + m, cx + s - m, cy + r),
            Scan::Columns,
        ),
    ];
    boxes
        .into_iter()
        .filter_map(|(n, b, scan)| Region::around(b, width, height).map(|reg| (n, reg, scan)))
        .collect()
}

/// Nearest-neighbour upscale of `src` by an integer `factor`.
pub fn nearest_upscale(src: &Luma, factor: usize) -> Luma {
    Luma::from_fn(src.width * factor, src.height * factor, |x, y| {
        src.at(x / factor, y / factor)
    })
}

/// A straight edge `x = x0 + slope · y` (output pixel coordinates; an
/// image of `size`×`size` output pixels rendered at `scale`, so
/// `ceil(size · scale)` pixels on a side): dark (`dark`) left of the edge,
/// bright (`bright`) right of it, each pixel the mean of `sx`×`sy` point
/// samples on a regular grid (`(1, 1)`: aliased, sampled at the pixel
/// centre; many samples approach the exact area coverage).
pub fn edge_image(
    size: usize,
    scale: f64,
    x0: f64,
    slope: f64,
    (dark, bright): (f64, f64),
    (sx, sy): (usize, usize),
) -> Luma {
    let n = (size as f64 * scale).ceil() as usize;
    Luma::from_fn(n, n, |x, y| {
        let mut lit = 0usize;
        for j in 0..sy {
            let py = (y as f64 + (j as f64 + 0.5) / sy as f64) / scale;
            let edge = x0 + slope * py;
            for i in 0..sx {
                let px = (x as f64 + (i as f64 + 0.5) / sx as f64) / scale;
                lit += usize::from(px > edge);
            }
        }
        let f = lit as f64 / (sx * sy) as f64;
        dark + (bright - dark) * f
    })
}
