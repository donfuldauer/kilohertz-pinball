//! Display typefaces beyond the kit's 5×7 / 8×16 fonts.
//!
//! Each [`Face`] is a bitmap font defined in code: either drawn by hand as
//! a const table ([`Face::Readout`]) or derived from the built-in 5×7 /
//! 8×16 forms by a fixed, documented transform (shear, emboldening and
//! stencil cuts, slab feet, doubling with smoothed steps, extension,
//! vertical stretch, a broadened and softened 6×7). Nothing is loaded
//! from a file. A face also carries how the LCD's vector renderer strokes
//! it ([`FaceStyle`]): stroke weight, dots without joins, horizontal
//! condensing and a wave baseline.
//!
//! A scene layer picks a face by name (`font = "stencil"`, see
//! [`FontChoice`](super::FontChoice)); [`Face::Default`] is the existing
//! look, so a scene that names no face renders exactly as before.
//!
//! Coverage: every face has a glyph for each character in ASCII 32–126
//! except [`Face::Readout`], which covers the digits, capitals (lower case
//! folds to capitals) and the punctuation in [`READOUT`]. A character
//! without a glyph draws the face's fallback, a hollow box filling the
//! cell ([`FaceFont::glyph_or_fallback`]); nothing is ever blank or
//! panics.
//!
//! On the LCD, text in a styled face travels through
//! [`LcdItem::Text`](super::LcdItem::Text) as private-use code points
//! ([`styled_char`], [`unstyle_char`]) so the draw list keeps its shape.

use pin_assetgen::fonts::{FIRST_CHAR, FONT_5X7, FONT_8X16, LAST_CHAR};
use std::sync::OnceLock;

/// Glyphs per face: ASCII 32–126.
pub const GLYPH_COUNT: usize = (LAST_CHAR - FIRST_CHAR + 1) as usize;

/// Largest cell side of any face, pixels.
pub const MAX_FACE_CELL: u32 = 16;

/// A display typeface.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Face {
    /// The kit's 5×7 / 8×16 fonts (or a bundle's replacement sheets).
    #[default]
    Default,
    /// Forward-slanted forms: the 5×7 with its upper rows stepped right and
    /// its strokes doubled where no counter closes (6×7, tight enough for a
    /// long caption on a dot matrix, as heavy as the numerals) and the 8×16
    /// sheared to 11×16 for big numerals.
    Italic,
    /// A square 3×5 instrument readout, drawn by hand.
    Readout,
    /// Heavy stencil: doubled stems (6×7), every enclosed counter bridged
    /// to the outside and bars detached from a full-height left stem;
    /// condensed on the LCD.
    Stencil,
    /// Slab feet on the stems of letters (7×7), period wood type.
    Slab,
    /// Soft forms: the 5×7 doubled to 10×14 with its steps smoothed into
    /// curves and diagonals, drawn with a heavy round stroke.
    Rounded,
    /// Extended 7×7 forms with squared outer corners and a hairline stroke.
    Extended,
    /// Tall 5×9 forms drawn as separate lamps (no joins), a lamp route board.
    Board,
    /// Broad soft forms (the 5×7 with its middle column doubled to 6×7 and
    /// its outer corners rounded off) on a wave baseline.
    Wave,
}

impl Face {
    /// Every face, in index order.
    pub const ALL: [Face; 9] = [
        Face::Default,
        Face::Italic,
        Face::Readout,
        Face::Stencil,
        Face::Slab,
        Face::Rounded,
        Face::Extended,
        Face::Board,
        Face::Wave,
    ];

    /// Index used by the LCD atlas and shader (0 = default).
    pub fn index(self) -> u32 {
        Face::ALL.iter().position(|&f| f == self).unwrap_or(0) as u32
    }

    /// Face of index `i` (`None` out of range).
    pub fn from_index(i: u32) -> Option<Face> {
        Face::ALL.get(i as usize).copied()
    }

    /// Scene-file name.
    pub fn name(self) -> &'static str {
        match self {
            Face::Default => "default",
            Face::Italic => "italic",
            Face::Readout => "readout",
            Face::Stencil => "stencil",
            Face::Slab => "slab",
            Face::Rounded => "rounded",
            Face::Extended => "extended",
            Face::Board => "board",
            Face::Wave => "wave",
        }
    }

    /// The face named `name` (exact, lower case); `None` otherwise.
    pub fn from_name(name: &str) -> Option<Face> {
        Face::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// How the LCD's vector renderer strokes a face.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FaceStyle {
    /// Stroke half-width, glyph units.
    pub stroke_half_width: f32,
    /// Lit cells are drawn as separate round lamps, never joined.
    pub dots: bool,
    /// Horizontal scale of a glyph unit (1 = square units).
    pub x_scale: f32,
    /// Characters ride a wave baseline ([`wave_offset`]).
    pub wave: bool,
}

/// The LCD stroke of `face`. The default face keeps the original stroke.
pub fn face_style(face: Face) -> FaceStyle {
    let (stroke_half_width, dots, x_scale, wave) = match face {
        Face::Default => (super::quad::STROKE_HALF_WIDTH, false, 1.0, false),
        Face::Italic => (0.46, false, 1.0, false),
        Face::Readout => (0.40, false, 1.0, false),
        Face::Stencil => (0.44, false, 0.74, false),
        Face::Slab => (0.40, false, 0.80, false),
        Face::Rounded => (0.62, false, 1.0, false),
        Face::Extended => (0.32, false, 1.0, false),
        Face::Board => (0.40, true, 0.86, false),
        Face::Wave => (0.50, false, 0.90, true),
    };
    FaceStyle {
        stroke_half_width,
        dots,
        x_scale,
        wave,
    }
}

/// Vertical offset of the `i`-th character on a wave baseline, glyph units
/// (positive = down). A fixed table, so the result is a pure function of
/// the position.
pub fn wave_offset(i: usize) -> f32 {
    const WAVE: [f32; 8] = [0.0, -0.45, -0.7, -0.45, 0.0, 0.45, 0.7, 0.45];
    WAVE[i % WAVE.len()]
}

/// Rows of a glyph cell: bit `width - 1 - x` of row `y` is column `x`.
pub type FaceRows = [u16; MAX_FACE_CELL as usize];

/// A fixed-cell bitmap font of one [`Face`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaceFont {
    width: u32,
    height: u32,
    glyphs: Vec<FaceRows>,
    covered: Vec<bool>,
    fallback: FaceRows,
}

impl FaceFont {
    /// Cell width, pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Cell height, pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The glyph rows of `c`, or `None` when the face has no glyph for it.
    pub fn glyph(&self, c: char) -> Option<&FaceRows> {
        let i = slot(c)?;
        self.covered[i].then(|| &self.glyphs[i])
    }

    /// The face's fallback glyph: a hollow box filling the cell.
    pub fn fallback(&self) -> &FaceRows {
        &self.fallback
    }

    /// [`glyph`](Self::glyph), or the [`fallback`](Self::fallback).
    pub fn glyph_or_fallback(&self, c: char) -> &FaceRows {
        self.glyph(c).unwrap_or(&self.fallback)
    }

    /// Whether pixel `(x, y)` of `rows` is lit (`false` outside the cell).
    pub fn lit(&self, rows: &FaceRows, x: u32, y: u32) -> bool {
        x < self.width && y < self.height && (rows[y as usize] >> (self.width - 1 - x)) & 1 == 1
    }

    /// Width of `text` with one blank column between glyphs, pixels.
    pub fn text_width(&self, text: &str) -> u32 {
        let n = text.chars().count() as u64;
        if n == 0 {
            return 0;
        }
        u32::try_from(n * u64::from(self.width) + (n - 1)).unwrap_or(u32::MAX)
    }

    /// Renders `text` like [`pin_assetgen::fonts::render_text`]: `out` is
    /// cleared and filled row-major with `0` / `255`; returns `(w, h)`.
    pub fn render(&self, text: &str, out: &mut Vec<u8>) -> (u32, u32) {
        out.clear();
        let (w, h) = (self.text_width(text), self.height);
        out.resize(w as usize * h as usize, 0);
        let cell = self.width + 1;
        for (i, c) in text.chars().enumerate() {
            let x0 = i as u64 * u64::from(cell);
            if x0 >= u64::from(w) {
                break;
            }
            let rows = self.glyph_or_fallback(c);
            for y in 0..h {
                for x in 0..self.width {
                    if self.lit(rows, x, y) {
                        out[y as usize * w as usize + x0 as usize + x as usize] = 255;
                    }
                }
            }
        }
        (w, h)
    }
}

/// Glyph index of `c` (ASCII 32–126).
fn slot(c: char) -> Option<usize> {
    let code = c as u32;
    (FIRST_CHAR..=LAST_CHAR)
        .contains(&code)
        .then(|| (code - FIRST_CHAR) as usize)
}

/// The small font of `face` (LCD vector text and small DMD text);
/// `None` for [`Face::Default`], which uses [`super::DisplayFonts`].
pub fn face_font(face: Face) -> Option<&'static FaceFont> {
    let i = face.index() as usize;
    fonts().small.get(i).and_then(Option::as_ref)
}

/// The large DMD font of `face`, if it has one (else the small font is
/// scaled up).
pub fn face_large(face: Face) -> Option<&'static FaceFont> {
    let i = face.index() as usize;
    fonts().large.get(i).and_then(Option::as_ref)
}

struct Fonts {
    small: Vec<Option<FaceFont>>,
    large: Vec<Option<FaceFont>>,
}

fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| Fonts {
        small: Face::ALL.iter().map(|&f| build_small(f)).collect(),
        large: Face::ALL
            .iter()
            .map(|&f| (f == Face::Italic).then(italic_large))
            .collect(),
    })
}

// ---------------------------------------------------------------------------
// Pixel grids and the transforms.
// ---------------------------------------------------------------------------

const N: usize = MAX_FACE_CELL as usize;

#[derive(Clone, Copy)]
struct Grid {
    w: usize,
    h: usize,
    px: [[bool; N]; N],
}

impl Grid {
    fn new(w: usize, h: usize) -> Grid {
        Grid {
            w,
            h,
            px: [[false; N]; N],
        }
    }

    fn get(&self, x: isize, y: isize) -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < self.w
            && (y as usize) < self.h
            && self.px[y as usize][x as usize]
    }

    fn set(&mut self, x: isize, y: isize, v: bool) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.px[y as usize][x as usize] = v;
        }
    }

    fn rows(&self) -> FaceRows {
        let mut out = [0u16; N];
        for (y, row) in out.iter_mut().enumerate().take(self.h) {
            for x in 0..self.w {
                if self.px[y][x] {
                    *row |= 1 << (self.w - 1 - x);
                }
            }
        }
        out
    }
}

fn base_5x7(c: char) -> Grid {
    let g = FONT_5X7.glyph_or_fallback(c);
    let mut out = Grid::new(5, 7);
    for y in 0..7 {
        for x in 0..5 {
            out.px[y][x] = g.pixel(x as u32, y as u32);
        }
    }
    out
}

fn box_rows(w: usize, h: usize) -> FaceRows {
    let mut g = Grid::new(w, h);
    for y in 0..h {
        for x in 0..w {
            g.px[y][x] = y == 0 || y == h - 1 || x == 0 || x == w - 1;
        }
    }
    g.rows()
}

fn build_small(face: Face) -> Option<FaceFont> {
    let (w, h, transform): (usize, usize, fn(char, Grid) -> Grid) = match face {
        Face::Default => return None,
        Face::Readout => return Some(readout()),
        Face::Italic => (6, 7, |_, g| oblique_bold(&g)),
        Face::Stencil => (6, 7, |_, g| stencil(bold(g))),
        Face::Slab => (7, 7, slab),
        Face::Rounded => (10, 14, |_, g| rounded(g)),
        Face::Extended => (7, 7, |_, g| extended(g)),
        Face::Board => (5, 9, |_, g| stretch(g, &[0, 1, 2, 2, 3, 4, 4, 5, 6])),
        Face::Wave => (6, 7, |_, g| soften(stretch_x(g, &[0, 1, 2, 2, 3, 4]))),
    };
    let mut glyphs = Vec::with_capacity(GLYPH_COUNT);
    for i in 0..GLYPH_COUNT {
        let c = char::from_u32(FIRST_CHAR + i as u32).unwrap_or(' ');
        let g = transform(c, base_5x7(c));
        debug_assert_eq!((g.w, g.h), (w, h));
        glyphs.push(g.rows());
    }
    Some(FaceFont {
        width: w as u32,
        height: h as u32,
        glyphs,
        covered: vec![true; GLYPH_COUNT],
        fallback: box_rows(w, h),
    })
}

/// Shifts row `y` right by `shift(y)` into a cell `w` wide.
fn shear(g: &Grid, w: usize, shift: impl Fn(usize) -> usize) -> Grid {
    let mut out = Grid::new(w, g.h);
    for y in 0..g.h {
        for x in 0..g.w {
            if g.px[y][x] {
                out.set((x + shift(y)) as isize, y as isize, true);
            }
        }
    }
    out
}

/// The small italic: the 5 × 7 glyph with its top three rows shifted one
/// dot right (the slant) and every stroke doubled to the right where that
/// closes no one-dot counter, in a cell six wide. Two-dot strokes keep the
/// small DMD lines (the score view's status line) as heavy as the large
/// italic numerals above them; single-dot strokes read at half the light
/// once the dots are drawn about 2 px apart.
fn oblique_bold(g: &Grid) -> Grid {
    let mut out = Grid::new(6, g.h);
    for y in 0..g.h {
        let s = usize::from(y < 3);
        for x in 0..g.w {
            if g.px[y][x] {
                out.set((x + s) as isize, y as isize, true);
                let open = |i: usize| i >= g.w || !g.px[y][i];
                if open(x + 1) && open(x + 2) {
                    out.set((x + s + 1) as isize, y as isize, true);
                }
            }
        }
    }
    out
}

fn italic_large() -> FaceFont {
    let mut glyphs = Vec::with_capacity(GLYPH_COUNT);
    for i in 0..GLYPH_COUNT {
        let c = char::from_u32(FIRST_CHAR + i as u32).unwrap_or(' ');
        let src = FONT_8X16.glyph_or_fallback(c);
        let mut g = Grid::new(8, 16);
        for y in 0..16 {
            for x in 0..8 {
                g.px[y][x] = src.pixel(x as u32, y as u32);
            }
        }
        glyphs.push(shear(&g, 11, |y| (15 - y) / 4).rows());
    }
    FaceFont {
        width: 11,
        height: 16,
        glyphs,
        covered: vec![true; GLYPH_COUNT],
        fallback: box_rows(11, 16),
    }
}

/// Background cells reachable from outside the cell (4-connected).
fn outside(g: &Grid) -> [[bool; N]; N] {
    let mut seen = [[false; N]; N];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for (y, row) in seen.iter_mut().enumerate().take(g.h) {
        for (x, cell) in row.iter_mut().enumerate().take(g.w) {
            if (x == 0 || y == 0 || x == g.w - 1 || y == g.h - 1) && !g.px[y][x] {
                *cell = true;
                stack.push((x, y));
            }
        }
    }
    while let Some((x, y)) = stack.pop() {
        for (dx, dy) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
            let (nx, ny) = (x as isize + dx, y as isize + dy);
            if nx < 0 || ny < 0 || nx as usize >= g.w || ny as usize >= g.h {
                continue;
            }
            let (nx, ny) = (nx as usize, ny as usize);
            if !g.px[ny][nx] && !seen[ny][nx] {
                seen[ny][nx] = true;
                stack.push((nx, ny));
            }
        }
    }
    seen
}

/// Stencil: bars detach from a full-height left stem, then every enclosed
/// counter gets a bridge cut (the lit cell nearest its top centre, and one
/// nearest its bottom centre, whose far side is outside).
fn stencil(mut g: Grid) -> Grid {
    // A heavy left stem (two columns after `bold`) stands apart from the
    // bars that leave it.
    if (0..g.h).all(|y| g.px[y][0] && g.px[y][1]) {
        for y in 0..g.h {
            if g.px[y][2] && g.px[y][3] {
                g.px[y][2] = false;
            }
        }
    }
    for _ in 0..8 {
        let out = outside(&g);
        // First enclosed background cell, in row-major order.
        let Some((cx, cy)) = (0..g.h)
            .flat_map(|y| (0..g.w).map(move |x| (x, y)))
            .find(|&(x, y)| !g.px[y][x] && !out[y][x])
        else {
            break;
        };
        // The counter containing it.
        let mut counter = [[false; N]; N];
        let mut stack = vec![(cx, cy)];
        counter[cy][cx] = true;
        while let Some((x, y)) = stack.pop() {
            for (dx, dy) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                let (nx, ny) = (x as isize + dx, y as isize + dy);
                if g.get(nx, ny) || nx < 0 || ny < 0 || nx as usize >= g.w || ny as usize >= g.h {
                    continue;
                }
                let (nx, ny) = (nx as usize, ny as usize);
                if !counter[ny][nx] {
                    counter[ny][nx] = true;
                    stack.push((nx, ny));
                }
            }
        }
        // Bridge candidates: lit cells with the counter on one side and
        // the outside (or the cell edge) straight across.
        let mut cands: Vec<(usize, usize)> = Vec::new();
        let mut sum_x = 0;
        let mut count = 0;
        for y in 0..g.h {
            for x in 0..g.w {
                if counter[y][x] {
                    sum_x += x;
                    count += 1;
                }
                if !g.px[y][x] {
                    continue;
                }
                for (dx, dy) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                    let (ix, iy) = (x as isize - dx, y as isize - dy);
                    let (ox, oy) = (x as isize + dx, y as isize + dy);
                    let inside = ix >= 0
                        && iy >= 0
                        && (ix as usize) < g.w
                        && (iy as usize) < g.h
                        && counter[iy as usize][ix as usize];
                    let open = ox < 0
                        || oy < 0
                        || ox as usize >= g.w
                        || oy as usize >= g.h
                        || out[oy as usize][ox as usize];
                    if inside && open && dx == 0 {
                        cands.push((x, y));
                    }
                }
            }
        }
        let centre = 2 * sum_x / count.max(1);
        let pick = |rows: &mut dyn Iterator<Item = &(usize, usize)>| {
            rows.min_by_key(|&&(x, _)| (2 * x).abs_diff(centre))
                .copied()
        };
        let top = cands.iter().map(|c| c.1).min();
        let bottom = cands.iter().map(|c| c.1).max();
        let mut cut = false;
        for row in [top, bottom].into_iter().flatten() {
            if let Some((x, y)) = pick(&mut cands.iter().filter(|c| c.1 == row)) {
                cut |= g.px[y][x];
                g.px[y][x] = false;
            }
        }
        if !cut {
            // No vertical bridge: open the counter sideways instead.
            if let Some(&(x, y)) = cands.first() {
                g.px[y][x] = false;
            } else {
                break;
            }
        }
    }
    g
}

/// Doubles every stem sideways: a 5-wide glyph becomes a heavy 6-wide one.
fn bold(g: Grid) -> Grid {
    let mut out = Grid::new(g.w + 1, g.h);
    for y in 0..g.h {
        for x in 0..g.w {
            if g.px[y][x] {
                out.px[y][x] = true;
                out.px[y][x + 1] = true;
            }
        }
    }
    out
}

/// Slab feet: letters get a one-pixel spur either side of every stem end.
fn slab(c: char, g: Grid) -> Grid {
    let mut out = Grid::new(7, 7);
    for y in 0..7 {
        for x in 0..5 {
            out.px[y][x + 1] = g.px[y][x];
        }
    }
    if !c.is_ascii_alphabetic() && c != '1' {
        return out;
    }
    let src = out;
    for x in 1..6isize {
        let top = c.is_ascii_alphabetic() && src.get(x, 0) && src.get(x, 1);
        let bottom = src.get(x, 6) && src.get(x, 5);
        if top {
            out.set(x - 1, 0, true);
            out.set(x + 1, 0, true);
        }
        if bottom {
            out.set(x - 1, 6, true);
            out.set(x + 1, 6, true);
        }
    }
    out
}

/// Rounded: the 5×7 glyph doubled to 10×14 with its stair steps filled
/// into smooth diagonals and curves (the Scale2x rule); a heavy round
/// stroke does the rest.
fn rounded(g: Grid) -> Grid {
    let mut out = Grid::new(g.w * 2, g.h * 2);
    for y in 0..g.h as isize {
        for x in 0..g.w as isize {
            let p = g.get(x, y);
            let (a, b, c, d) = (
                g.get(x, y - 1),
                g.get(x + 1, y),
                g.get(x - 1, y),
                g.get(x, y + 1),
            );
            let e = [
                if c == a && c != d && a != b { a } else { p },
                if a == b && a != c && b != d { b } else { p },
                if d == c && d != b && c != a { c } else { p },
                if b == d && b != a && d != c { d } else { p },
            ];
            for (k, v) in e.into_iter().enumerate() {
                out.set(2 * x + (k as isize & 1), 2 * y + (k as isize >> 1), v);
            }
        }
    }
    out
}

/// Columns of `g` resampled: output column `i` copies source column
/// `cols[i]`.
fn stretch_x(g: Grid, cols: &[usize]) -> Grid {
    let mut out = Grid::new(cols.len(), g.h);
    for y in 0..g.h {
        for (x, &c) in cols.iter().enumerate() {
            out.px[y][x] = g.px[y][c];
        }
    }
    out
}

/// Soft corners: a lit cell joining exactly one horizontal and one
/// vertical neighbour, with the diagonal between them dark, is cut away.
fn soften(g: Grid) -> Grid {
    let mut out = g;
    for y in 0..g.h as isize {
        for x in 0..g.w as isize {
            if !g.get(x, y) {
                continue;
            }
            let (l, r, u, d) = (
                g.get(x - 1, y),
                g.get(x + 1, y),
                g.get(x, y - 1),
                g.get(x, y + 1),
            );
            if [l, r, u, d].iter().filter(|&&v| v).count() != 2 || l == r || u == d {
                continue;
            }
            let (hx, vy) = (if r { x + 1 } else { x - 1 }, if d { y + 1 } else { y - 1 });
            if !g.get(hx, vy) {
                out.set(x, y, false);
            }
        }
    }
    out
}

/// Extended: columns 1 and 3 doubled (7 wide), outer corners squared.
fn extended(g: Grid) -> Grid {
    let mut out = Grid::new(7, 7);
    for y in 0..7 {
        for (dst, src) in [0usize, 1, 1, 2, 3, 3, 4].into_iter().enumerate() {
            out.px[y][dst] = g.px[y][src];
        }
    }
    let src = out;
    for y in 0..7isize {
        for x in 0..7isize {
            let edge = x == 0 || y == 0 || x == 6 || y == 6;
            if !edge || src.get(x, y) {
                continue;
            }
            for (dx, dy) in [(1isize, 1isize), (-1, 1), (1, -1), (-1, -1)] {
                if src.get(x + dx, y) && src.get(x, y + dy) && !src.get(x + dx, y + dy) {
                    out.set(x, y, true);
                }
            }
        }
    }
    out
}

/// Vertical stretch: output row `i` repeats source row `map[i]`.
fn stretch(g: Grid, map: &[usize]) -> Grid {
    let mut out = Grid::new(g.w, map.len());
    for (dst, &src) in map.iter().enumerate() {
        out.px[dst] = g.px[src];
    }
    out
}

/// The hand-drawn 3×5 readout glyphs: `(char, rows top to bottom)`.
#[rustfmt::skip]
pub const READOUT: &[(char, [&str; 5])] = &[
    ('0', ["###", "#.#", "#.#", "#.#", "###"]),
    ('1', [".#.", "##.", ".#.", ".#.", "###"]),
    ('2', ["###", "..#", "###", "#..", "###"]),
    ('3', ["###", "..#", ".##", "..#", "###"]),
    ('4', ["#.#", "#.#", "###", "..#", "..#"]),
    ('5', ["###", "#..", "###", "..#", "###"]),
    ('6', ["###", "#..", "###", "#.#", "###"]),
    ('7', ["###", "..#", "..#", ".#.", ".#."]),
    ('8', ["###", "#.#", "###", "#.#", "###"]),
    ('9', ["###", "#.#", "###", "..#", "###"]),
    ('A', ["###", "#.#", "###", "#.#", "#.#"]),
    ('B', ["##.", "#.#", "##.", "#.#", "##."]),
    ('C', ["###", "#..", "#..", "#..", "###"]),
    ('D', ["##.", "#.#", "#.#", "#.#", "##."]),
    ('E', ["###", "#..", "##.", "#..", "###"]),
    ('F', ["###", "#..", "##.", "#..", "#.."]),
    ('G', ["###", "#..", "#.#", "#.#", "###"]),
    ('H', ["#.#", "#.#", "###", "#.#", "#.#"]),
    ('I', ["###", ".#.", ".#.", ".#.", "###"]),
    ('J', ["..#", "..#", "..#", "#.#", "###"]),
    ('K', ["#.#", "#.#", "##.", "#.#", "#.#"]),
    ('L', ["#..", "#..", "#..", "#..", "###"]),
    ('M', ["#.#", "###", "###", "#.#", "#.#"]),
    ('N', ["###", "#.#", "#.#", "#.#", "#.#"]),
    ('O', [".#.", "#.#", "#.#", "#.#", ".#."]),
    ('P', ["###", "#.#", "###", "#..", "#.."]),
    ('Q', ["###", "#.#", "#.#", "###", "..#"]),
    ('R', ["###", "#.#", "##.", "#.#", "#.#"]),
    ('S', [".##", "#..", ".#.", "..#", "##."]),
    ('T', ["###", ".#.", ".#.", ".#.", ".#."]),
    ('U', ["#.#", "#.#", "#.#", "#.#", "###"]),
    ('V', ["#.#", "#.#", "#.#", "#.#", ".#."]),
    ('W', ["#.#", "#.#", "###", "###", "#.#"]),
    ('X', ["#.#", "#.#", ".#.", "#.#", "#.#"]),
    ('Y', ["#.#", "#.#", ".#.", ".#.", ".#."]),
    ('Z', ["###", "..#", ".#.", "#..", "###"]),
    (' ', ["...", "...", "...", "...", "..."]),
    ('.', ["...", "...", "...", "...", ".#."]),
    (',', ["...", "...", "...", ".#.", "#.."]),
    (':', ["...", ".#.", "...", ".#.", "..."]),
    (';', ["...", ".#.", "...", ".#.", "#.."]),
    ('!', [".#.", ".#.", ".#.", "...", ".#."]),
    ('?', ["###", "..#", ".##", "...", ".#."]),
    ('+', ["...", ".#.", "###", ".#.", "..."]),
    ('-', ["...", "...", "###", "...", "..."]),
    ('/', ["..#", "..#", ".#.", "#..", "#.."]),
    ('\'', [".#.", ".#.", "...", "...", "..."]),
    ('"', ["#.#", "#.#", "...", "...", "..."]),
    ('(', [".#.", "#..", "#..", "#..", ".#."]),
    (')', [".#.", "..#", "..#", "..#", ".#."]),
    ('=', ["...", "###", "...", "###", "..."]),
    ('*', ["#.#", ".#.", "###", ".#.", "#.#"]),
    ('#', ["#.#", "###", "#.#", "###", "#.#"]),
    ('%', ["#.#", "..#", ".#.", "#..", "#.#"]),
    ('&', [".#.", "#.#", ".#.", "#.#", ".##"]),
    ('<', ["..#", ".#.", "#..", ".#.", "..#"]),
    ('>', ["#..", ".#.", "..#", ".#.", "#.."]),
    ('_', ["...", "...", "...", "...", "###"]),
    ('x', ["...", "...", "#.#", ".#.", "#.#"]),
];

fn readout() -> FaceFont {
    let mut glyphs = vec![[0u16; N]; GLYPH_COUNT];
    let mut covered = vec![false; GLYPH_COUNT];
    for &(c, rows) in READOUT {
        let mut g = Grid::new(3, 5);
        for (y, row) in rows.iter().enumerate() {
            for (x, b) in row.bytes().enumerate().take(3) {
                g.px[y][x] = b == b'#';
            }
        }
        if let Some(i) = slot(c) {
            glyphs[i] = g.rows();
            covered[i] = true;
        }
    }
    // Lower case folds to the capitals (keeping a drawn lower-case form).
    for c in 'a'..='z' {
        let (Some(lo), Some(up)) = (slot(c), slot(c.to_ascii_uppercase())) else {
            continue;
        };
        if !covered[lo] && covered[up] {
            glyphs[lo] = glyphs[up];
            covered[lo] = true;
        }
    }
    FaceFont {
        width: 3,
        height: 5,
        glyphs,
        covered,
        fallback: box_rows(3, 5),
    }
}

// ---------------------------------------------------------------------------
// Styled characters on the LCD.
// ---------------------------------------------------------------------------

/// First private-use code point of styled LCD text.
pub const STYLED_BASE: u32 = 0xF_0000;

/// `c` in `face` as carried in an LCD text item: [`Face::Default`] keeps
/// `c`; any other face maps ASCII 32–126 to `STYLED_BASE + 128·face + c`
/// and every other character to that face's fallback slot (`+ 127`).
pub fn styled_char(face: Face, c: char) -> char {
    if face == Face::Default {
        return c;
    }
    let low = match slot(c) {
        Some(_) => c as u32,
        None => 127,
    };
    char::from_u32(STYLED_BASE + 128 * face.index() + low).unwrap_or(c)
}

/// The face and character of an LCD text character ([`styled_char`]'s
/// inverse); `None` as the character for a face's fallback slot.
pub fn unstyle_char(ch: char) -> (Face, Option<char>) {
    let code = ch as u32;
    if code < STYLED_BASE + 128 {
        return (Face::Default, Some(ch));
    }
    let rel = code - STYLED_BASE;
    match Face::from_index(rel / 128) {
        Some(face) if face != Face::Default => {
            let low = rel % 128;
            let c = (FIRST_CHAR..=LAST_CHAR)
                .contains(&low)
                .then(|| char::from_u32(low))
                .flatten();
            (face, c)
        }
        _ => (Face::Default, Some(ch)),
    }
}

/// `text` styled in `face` ([`styled_char`] per character).
pub fn styled_text(face: Face, text: &str) -> String {
    if face == Face::Default {
        return text.to_owned();
    }
    text.chars().map(|c| styled_char(face, c)).collect()
}

/// The face of an LCD text string (the face of its first character;
/// default for empty text).
pub fn text_face(text: &str) -> Face {
    text.chars()
        .next()
        .map_or(Face::Default, |c| unstyle_char(c).0)
}

/// `text` with styled characters turned back into plain ones (a face's
/// fallback slot reads as U+FFFD).
pub fn plain_text(text: &str) -> String {
    text.chars()
        .map(|c| unstyle_char(c).1.unwrap_or('\u{FFFD}'))
        .collect()
}
