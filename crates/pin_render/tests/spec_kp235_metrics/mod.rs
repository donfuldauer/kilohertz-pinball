//! #532 KP-235 image-quality metrics, written by the independent tester from
//! the brief's definitions alone (not the Implementer's harness).
//!
//! * Luma: Rec. 601 of the 8-bit sRGB output bytes,
//!   `0.299 R + 0.587 G + 0.114 B` (no linearisation).
//! * SSIM: mean structural similarity of two equal-sized luma images in the
//!   standard form: Gaussian 11×11 window (σ 1.5, normalised), K1 0.01,
//!   K2 0.03, L 255, over every window fully inside the image (no padding).
//! * Stair-step width per edge region: plateau levels from the reference
//!   (High) frame, one interpolated crossing of the mid level per scan line,
//!   and the longest run in which the test track stays within 0.2 px of the
//!   run's first value while the reference track moves at least 0.5 px.

#![allow(dead_code)]

/// A luma image, row-major, `values[y * width + x]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Luma {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Luma values (0..=255 for 8-bit inputs).
    pub values: Vec<f64>,
}

impl Luma {
    /// An image from a function of the pixel coordinates.
    pub fn from_fn(width: usize, height: usize, f: impl Fn(usize, usize) -> f64) -> Luma {
        let mut values = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                values.push(f(x, y));
            }
        }
        Luma {
            width,
            height,
            values,
        }
    }

    /// Rec. 601 luma of 8-bit RGBA bytes (`pixels[y * width + x]`).
    pub fn from_rgba8(width: usize, height: usize, pixels: &[[u8; 4]]) -> Luma {
        assert_eq!(pixels.len(), width * height, "pixel count");
        Luma {
            width,
            height,
            values: pixels.iter().map(|p| luma601(*p)).collect(),
        }
    }

    /// The value at `(x, y)`.
    pub fn at(&self, x: usize, y: usize) -> f64 {
        self.values[y * self.width + x]
    }
}

/// Rec. 601 luma of one 8-bit sRGB pixel.
pub fn luma601(p: [u8; 4]) -> f64 {
    0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])
}

/// Side of the SSIM window.
pub const SSIM_WINDOW: usize = 11;
/// Standard deviation of the SSIM Gaussian window.
pub const SSIM_SIGMA: f64 = 1.5;
/// SSIM K1.
pub const SSIM_K1: f64 = 0.01;
/// SSIM K2.
pub const SSIM_K2: f64 = 0.03;
/// SSIM dynamic range L.
pub const SSIM_L: f64 = 255.0;

/// The normalised 1-D Gaussian taps (the 11×11 window is their outer
/// product, which also sums to 1).
pub fn gaussian_taps() -> [f64; SSIM_WINDOW] {
    let c = (SSIM_WINDOW / 2) as f64;
    let mut w = [0.0; SSIM_WINDOW];
    for (i, t) in w.iter_mut().enumerate() {
        let d = i as f64 - c;
        *t = (-(d * d) / (2.0 * SSIM_SIGMA * SSIM_SIGMA)).exp();
    }
    let s: f64 = w.iter().sum();
    for t in &mut w {
        *t /= s;
    }
    w
}

/// Valid-only separable filtering with the Gaussian window: output size
/// `(width - 10) × (height - 10)`.
fn filter_valid(src: &[f64], width: usize, height: usize) -> Vec<f64> {
    let taps = gaussian_taps();
    let ow = width - (SSIM_WINDOW - 1);
    let oh = height - (SSIM_WINDOW - 1);
    // Horizontal pass: ow × height.
    let mut h = vec![0.0; ow * height];
    for y in 0..height {
        let row = &src[y * width..(y + 1) * width];
        for x in 0..ow {
            let mut s = 0.0;
            for (k, t) in taps.iter().enumerate() {
                s += t * row[x + k];
            }
            h[y * ow + x] = s;
        }
    }
    // Vertical pass: ow × oh.
    let mut out = vec![0.0; ow * oh];
    for y in 0..oh {
        for x in 0..ow {
            let mut s = 0.0;
            for (k, t) in taps.iter().enumerate() {
                s += t * h[(y + k) * ow + x];
            }
            out[y * ow + x] = s;
        }
    }
    out
}

/// Mean SSIM of two equal-sized luma images (see the module docs). Panics
/// when the sizes differ or a side is below 11.
pub fn ssim(a: &Luma, b: &Luma) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height), "SSIM sizes");
    assert!(
        a.width >= SSIM_WINDOW && a.height >= SSIM_WINDOW,
        "SSIM needs at least an 11x11 image"
    );
    let (w, h) = (a.width, a.height);
    let c1 = (SSIM_K1 * SSIM_L) * (SSIM_K1 * SSIM_L);
    let c2 = (SSIM_K2 * SSIM_L) * (SSIM_K2 * SSIM_L);
    let xx: Vec<f64> = a.values.iter().map(|v| v * v).collect();
    let yy: Vec<f64> = b.values.iter().map(|v| v * v).collect();
    let xy: Vec<f64> = a.values.iter().zip(&b.values).map(|(p, q)| p * q).collect();
    let mx = filter_valid(&a.values, w, h);
    let my = filter_valid(&b.values, w, h);
    let sxx = filter_valid(&xx, w, h);
    let syy = filter_valid(&yy, w, h);
    let sxy = filter_valid(&xy, w, h);
    let mut sum = 0.0;
    for i in 0..mx.len() {
        let (ux, uy) = (mx[i], my[i]);
        let vx = sxx[i] - ux * ux;
        let vy = syy[i] - uy * uy;
        let cov = sxy[i] - ux * uy;
        let num = (2.0 * ux * uy + c1) * (2.0 * cov + c2);
        let den = (ux * ux + uy * uy + c1) * (vx + vy + c2);
        sum += num / den;
    }
    sum / mx.len() as f64
}

/// A pixel rectangle `x0..x1` × `y0..y1` (exclusive ends).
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
    /// The rectangle clamped to a `width`×`height` image.
    pub fn clamped(self, width: usize, height: usize) -> Region {
        Region {
            x0: self.x0.min(width),
            y0: self.y0.min(height),
            x1: self.x1.min(width),
            y1: self.y1.min(height),
        }
    }

    /// Pixel count.
    pub fn area(&self) -> usize {
        self.x1.saturating_sub(self.x0) * self.y1.saturating_sub(self.y0)
    }
}

/// Scan-line direction: rows for an edge closer to vertical, columns for an
/// edge closer to horizontal.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scan {
    /// Each scan line is one row (x varies); the crossing is an x position.
    Rows,
    /// Each scan line is one column (y varies); the crossing is a y position.
    Columns,
}

/// Median of a sorted, non-empty slice.
fn median_sorted(v: &[f64]) -> f64 {
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

/// `(dark, bright)`: the medians of the 10 % darkest and the 10 % brightest
/// luma values of `img` in `region` (at least one value each).
pub fn plateau_levels(img: &Luma, region: Region) -> (f64, f64) {
    let mut v = Vec::with_capacity(region.area());
    for y in region.y0..region.y1 {
        for x in region.x0..region.x1 {
            v.push(img.at(x, y));
        }
    }
    assert!(!v.is_empty(), "empty region {region:?}");
    v.sort_by(f64::total_cmp);
    let k = ((v.len() as f64) * 0.1).ceil().max(1.0) as usize;
    (median_sorted(&v[..k]), median_sorted(&v[v.len() - k..]))
}

/// The crossing track of `img` in `region`: per scan line, the sub-pixel
/// position (image coordinates of pixel centres, i.e. pixel index) where the
/// luma crosses `level`, by linear interpolation between adjacent pixel
/// centres; `None` for a line with no crossing or more than one.
pub fn crossing_track(img: &Luma, region: Region, scan: Scan, level: f64) -> Vec<Option<f64>> {
    let (lines, along) = match scan {
        Scan::Rows => (region.y0..region.y1, region.x0..region.x1),
        Scan::Columns => (region.x0..region.x1, region.y0..region.y1),
    };
    let mut out = Vec::with_capacity(lines.len());
    for l in lines {
        let value = |t: usize| match scan {
            Scan::Rows => img.at(t, l),
            Scan::Columns => img.at(l, t),
        };
        let mut found = None;
        let mut count = 0;
        let mut t = along.start;
        while t + 1 < along.end {
            let (a, b) = (value(t), value(t + 1));
            if (a < level) != (b < level) {
                count += 1;
                // a != b here, since exactly one is below the level.
                found = Some(t as f64 + (level - a) / (b - a));
            }
            t += 1;
        }
        out.push(if count == 1 { found } else { None });
    }
    out
}

/// The longest stair-step (in scan lines) of the test track `p_test` against
/// the reference track `p_ref` (same scan lines): a maximal run of
/// consecutive scan lines `i..=j` (each with a crossing in both tracks) in
/// which every `p_test[k]` stays within 0.2 px of `p_test[i]`, while
/// `p_ref` moves by at least 0.5 px between `i` and `j`. 0 when there is
/// none.
pub fn max_stair_step(p_test: &[Option<f64>], p_ref: &[Option<f64>]) -> usize {
    assert_eq!(p_test.len(), p_ref.len(), "track lengths");
    let n = p_test.len();
    let mut worst = 0;
    for i in 0..n {
        let (Some(t0), Some(r0)) = (p_test[i], p_ref[i]) else {
            continue;
        };
        let mut j = i;
        while j + 1 < n {
            match (p_test[j + 1], p_ref[j + 1]) {
                (Some(t), Some(_)) if (t - t0).abs() <= 0.2 => j += 1,
                _ => break,
            }
        }
        let r1 = p_ref[j].expect("checked in the loop");
        if (r1 - r0).abs() >= 0.5 {
            worst = worst.max(j - i + 1);
        }
    }
    worst
}

/// Stair-step width of `test` against `reference` in one edge region: the
/// plateau levels from `reference`, both tracks at their mid level, then
/// [`max_stair_step`]. Also returns the number of scan lines where both
/// tracks have a crossing (so a caller can check the measure is not vacuous).
pub fn stair_step_width(
    test: &Luma,
    reference: &Luma,
    region: Region,
    scan: Scan,
) -> (usize, usize) {
    let (dark, bright) = plateau_levels(reference, region);
    let level = 0.5 * (dark + bright);
    let pt = crossing_track(test, region, scan, level);
    let pr = crossing_track(reference, region, scan, level);
    let valid = pt
        .iter()
        .zip(&pr)
        .filter(|(a, b)| a.is_some() && b.is_some())
        .count();
    (max_stair_step(&pt, &pr), valid)
}

/// Nearest-neighbour resampling of `img` to `width`×`height` (output pixel
/// centre mapped back to the source, `floor`).
pub fn nearest_upscale(img: &Luma, width: usize, height: usize) -> Luma {
    let sx = img.width as f64 / width as f64;
    let sy = img.height as f64 / height as f64;
    Luma::from_fn(width, height, |x, y| {
        let u = (((x as f64 + 0.5) * sx).floor() as usize).min(img.width - 1);
        let v = (((y as f64 + 0.5) * sy).floor() as usize).min(img.height - 1);
        img.at(u, v)
    })
}

/// `img` with rows and columns swapped.
pub fn transpose(img: &Luma) -> Luma {
    Luma::from_fn(img.height, img.width, |x, y| img.at(y, x))
}

/// An ideally anti-aliased straight edge: each pixel's value is
/// `dark + coverage · (bright − dark)`, with the exact-enough coverage (16×16
/// point samples) of the half plane `y_px > y0 + slope · x_px` (image
/// coordinates: bright below the line, dark above it).
pub fn ideal_edge(
    width: usize,
    height: usize,
    y0: f64,
    slope: f64,
    dark: f64,
    bright: f64,
) -> Luma {
    Luma::from_fn(width, height, |x, y| {
        let mut c = 0u32;
        for sy in 0..16 {
            for sx in 0..16 {
                let px = x as f64 + (f64::from(sx) + 0.5) / 16.0;
                let py = y as f64 + (f64::from(sy) + 0.5) / 16.0;
                if py > y0 + slope * px {
                    c += 1;
                }
            }
        }
        dark + f64::from(c) / 256.0 * (bright - dark)
    })
}
