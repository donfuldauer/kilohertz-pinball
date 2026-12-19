//! DMD mode: dot frames composed from scenes on the CPU, drawn as a
//! procedural dot grid on the GPU.

#[cfg(not(target_arch = "wasm32"))]
use super::RgbaImage;
use super::faces::{Face, FaceFont, face_font, face_large, face_style, wave_offset};
use super::fonts::DisplayFonts;
#[cfg(not(target_arch = "wasm32"))]
use super::quad::render_offscreen;
use super::quad::{OUTPUT_WGSL, UniformPool, load_pass, scissor, upload_rgba8, write_rgba8};
use super::scene::{Align, FontChoice, LayerKind, Scene, VAlign};
use super::score::{PersistValues, ScoreState, expand_text_with, score_view_layout};
use super::{DisplayError, ImageSet};
use crate::gpu::GpuContext;
#[cfg(not(target_arch = "wasm32"))]
use crate::gpu::GpuError;
use crate::topology::Rect;
use pin_assetgen::fonts::{BitmapFont, GLYPH_SPACING, render_text};
use pin_core::schema::backglass::DmdColor;

/// DMD size and dot colour.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DmdSpec {
    /// Dots across.
    pub width: u32,
    /// Dots down.
    pub height: u32,
    /// Dot colour mode.
    pub color: DmdColor,
}

/// The classic 128 × 32 orange DMD.
pub const DMD_128X32: DmdSpec = DmdSpec {
    width: 128,
    height: 32,
    color: DmdColor::Orange,
};

/// The large 192 × 64 orange DMD.
pub const DMD_192X64: DmdSpec = DmdSpec {
    width: 192,
    height: 64,
    color: DmdColor::Orange,
};

impl DmdSpec {
    /// A spec of `width × height` dots (16..=512 × 8..=256).
    pub fn new(width: u32, height: u32, color: DmdColor) -> Result<DmdSpec, DisplayError> {
        if !(16..=512).contains(&width) || !(8..=256).contains(&height) {
            return Err(DisplayError::BadSize(format!(
                "DMD {width}x{height} (16..=512 x 8..=256 dots)"
            )));
        }
        Ok(DmdSpec {
            width,
            height,
            color,
        })
    }
}

/// Fraction of the tint an unlit dot shows.
pub const DMD_UNLIT_LEVEL: f32 = 0.10;
/// Dot radius as a fraction of the dot pitch.
pub const DMD_DOT_RADIUS: f32 = 0.40;
/// Colour between and around the dots.
pub const DMD_BACKGROUND: [f32; 3] = [0.0, 0.0, 0.0];

/// The full-drive colour of a dot in mode `color` (`rgb`: white; the drive
/// colour then sets the hue).
pub fn dmd_tint(color: DmdColor) -> [f32; 3] {
    match color {
        DmdColor::Orange => [1.0, 0.42, 0.06],
        DmdColor::Red => [1.0, 0.12, 0.08],
        DmdColor::Rgb => [1.0, 1.0, 1.0],
    }
}

/// The colour at a dot's centre for drive level `drive` (CPU reference of
/// the shader): `tint · (UNLIT + (1 − UNLIT) · drive / 255)` per channel.
pub fn dmd_dot_color(color: DmdColor, drive: [u8; 3]) -> [f32; 3] {
    let t = dmd_tint(color);
    core::array::from_fn(|i| {
        t[i] * (DMD_UNLIT_LEVEL + (1.0 - DMD_UNLIT_LEVEL) * f32::from(drive[i]) / 255.0)
    })
}

/// Where the dots of a DMD fall in a viewport.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DmdGeometry {
    /// Top-left corner of dot (0, 0)'s cell, target pixels.
    pub origin: [f32; 2],
    /// Distance between dot centres, pixels.
    pub pitch: f32,
    /// Dot radius, pixels.
    pub radius: f32,
}

impl DmdGeometry {
    /// Centre of dot `(x, y)` in target pixels.
    pub fn dot_center(&self, x: u32, y: u32) -> [f32; 2] {
        [
            self.origin[0] + (x as f32 + 0.5) * self.pitch,
            self.origin[1] + (y as f32 + 0.5) * self.pitch,
        ]
    }
}

/// The dot grid of `spec` in `viewport`: square cells of pitch
/// `min(vw / W, vh / H)`, the grid centred.
pub fn dmd_geometry(spec: &DmdSpec, viewport: Rect) -> DmdGeometry {
    let (w, h) = (spec.width as f32, spec.height as f32);
    let pitch = (viewport.w as f32 / w).min(viewport.h as f32 / h);
    DmdGeometry {
        origin: [
            viewport.x as f32 + (viewport.w as f32 - pitch * w) / 2.0,
            viewport.y as f32 + (viewport.h as f32 - pitch * h) / 2.0,
        ],
        pitch,
        radius: DMD_DOT_RADIUS * pitch,
    }
}

/// A DMD bitmap font.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DmdFont {
    /// `font_dmd_5x7`.
    Font5x7,
    /// `font_dmd_8x16`.
    Font8x16,
}

impl DmdFont {
    fn bitmap(self, fonts: &DisplayFonts) -> &BitmapFont {
        match self {
            DmdFont::Font5x7 => fonts.font_5x7(),
            DmdFont::Font8x16 => fonts.font_8x16(),
        }
    }
}

/// Size in dots of `text` in the built-in `font` at integer `scale`.
pub fn dmd_text_dots(text: &str, font: DmdFont, scale: u32) -> (u32, u32) {
    dmd_text_dots_with(text, font, scale, &DisplayFonts::builtin())
}

/// Size in dots of `text` in `font` of `fonts` at integer `scale`.
pub fn dmd_text_dots_with(
    text: &str,
    font: DmdFont,
    scale: u32,
    fonts: &DisplayFonts,
) -> (u32, u32) {
    let f = font.bitmap(fonts);
    (
        f.text_width(text).saturating_mul(scale),
        f.height().saturating_mul(scale),
    )
}

/// Font and scale for text `size` dots tall that should fit `max_w` dots.
fn pick_font(
    text: &str,
    size: f32,
    choice: FontChoice,
    max_w: u32,
    fonts: &DisplayFonts,
) -> (DmdFont, u32) {
    let fits = |font, s| dmd_text_dots_with(text, font, s, fonts).0 <= max_w;
    if choice != FontChoice::Dmd5x7 {
        let mut s = (size / 16.0).floor().max(0.0) as u32;
        if choice == FontChoice::Dmd8x16 {
            s = s.max(1);
            while s > 1 && !fits(DmdFont::Font8x16, s) {
                s -= 1;
            }
            return (DmdFont::Font8x16, s);
        }
        while s >= 1 {
            if fits(DmdFont::Font8x16, s) {
                return (DmdFont::Font8x16, s);
            }
            s -= 1;
        }
    }
    let mut s = ((size / 7.0).floor() as u32).max(1);
    while s > 1 && !fits(DmdFont::Font5x7, s) {
        s -= 1;
    }
    (DmdFont::Font5x7, s)
}

/// The glyph source of one DMD text run.
#[derive(Copy, Clone)]
enum Glyphs<'a> {
    /// A kit (or bundle) bitmap font.
    Kit(&'a BitmapFont),
    /// A display face.
    Face(&'a FaceFont),
}

impl Glyphs<'_> {
    fn width(self) -> u32 {
        match self {
            Glyphs::Kit(f) => f.width(),
            Glyphs::Face(f) => f.width(),
        }
    }

    fn text_dots(self, text: &str, scale: u32) -> (u32, u32) {
        let (w, h) = match self {
            Glyphs::Kit(f) => (f.text_width(text), f.height()),
            Glyphs::Face(f) => (f.text_width(text), f.height()),
        };
        (w.saturating_mul(scale), h.saturating_mul(scale))
    }

    fn render(self, text: &str, out: &mut Vec<u8>) -> (u32, u32) {
        match self {
            Glyphs::Kit(f) => render_text(f, text, out),
            Glyphs::Face(f) => f.render(text, out),
        }
    }
}

/// Glyphs and scale of `text` in a styled `face` (not the default face):
/// the face's large font at the biggest scale that fits, else its small
/// font at the biggest scale ≤ the size that fits (at least 1).
fn pick_face(text: &str, size: f32, face: Face, max_w: u32) -> Option<(Glyphs<'static>, u32)> {
    let small = face_font(face)?;
    let fits = |g: Glyphs<'_>, s| g.text_dots(text, s).0 <= max_w;
    if let Some(large) = face_large(face) {
        let mut s = (size / large.height() as f32).floor().max(0.0) as u32;
        while s >= 1 {
            if fits(Glyphs::Face(large), s) {
                return Some((Glyphs::Face(large), s));
            }
            s -= 1;
        }
    }
    let mut s = ((size / small.height() as f32).floor() as u32).max(1);
    while s > 1 && !fits(Glyphs::Face(small), s) {
        s -= 1;
    }
    Some((Glyphs::Face(small), s))
}

/// Where one DMD text run lands: its glyphs, integer scale and box in dots
/// (before clipping). `amp` is the wave baseline's reach above and below.
#[derive(Copy, Clone)]
pub(super) struct TextExtent<'a> {
    glyphs: Glyphs<'a>,
    pub(super) scale: u32,
    pub(super) left: i64,
    pub(super) top: i64,
    pub(super) w: i64,
    pub(super) h: i64,
    pub(super) amp: i64,
}

/// The [`TextExtent`] of `text` drawn as [`Canvas::text`] draws it.
#[allow(clippy::too_many_arguments)]
pub(super) fn text_extent<'a>(
    text: &str,
    anchor: [f32; 2],
    size_dots: f32,
    align: Align,
    valign: VAlign,
    font: FontChoice,
    face: Face,
    max_w: u32,
    fonts: &'a DisplayFonts,
) -> TextExtent<'a> {
    let (glyphs, scale) = match pick_face(text, size_dots, face, max_w) {
        Some(picked) => picked,
        None => {
            let (font, scale) = pick_font(text, size_dots, font, max_w, fonts);
            (Glyphs::Kit(font.bitmap(fonts)), scale)
        }
    };
    let (fw_dots, th) = glyphs.text_dots(text, scale);
    let (w, h) = (i64::from(fw_dots), i64::from(th));
    // A wave baseline moves whole characters up or down.
    let wave = face != Face::Default && face_style(face).wave;
    TextExtent {
        glyphs,
        scale,
        left: align.left_of(anchor[0], w as f32).round() as i64,
        top: valign.top_of(anchor[1], h as f32).round() as i64,
        w,
        h,
        amp: if wave { i64::from(scale) } else { 0 },
    }
}

/// One frame of DMD dot drive levels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmdFrame {
    /// Dots across.
    pub width: u32,
    /// Dots down.
    pub height: u32,
    /// Row-major drive levels, row 0 at the top. Mono modes store the same
    /// value, quantised to 16 levels (`round(b·15)·17`), in all channels.
    pub dots: Vec<[u8; 3]>,
}

struct Canvas {
    w: u32,
    h: u32,
    acc: Vec<[f32; 3]>,
    /// Drawable dots `[x0, y0, x1, y1)`, always inside the canvas (a score
    /// layer's box, else the whole canvas).
    clip: [i64; 4],
}

impl Canvas {
    fn full(&self) -> [i64; 4] {
        [0, 0, i64::from(self.w), i64::from(self.h)]
    }

    /// Sets the clip to `[x0, y0, x1, y1)` intersected with the canvas.
    fn set_clip(&mut self, c: [i64; 4]) {
        let [w, h] = [i64::from(self.w), i64::from(self.h)];
        self.clip = [
            c[0].clamp(0, w),
            c[1].clamp(0, h),
            c[2].clamp(0, w),
            c[3].clamp(0, h),
        ];
    }

    /// Blends dot `(x, y)`, which the caller has clipped.
    fn blend_at(&mut self, x: i64, y: i64, col: [f32; 3], a: f32) {
        let d = &mut self.acc[y as usize * self.w as usize + x as usize];
        for i in 0..3 {
            d[i] = d[i] * (1.0 - a) + col[i] * a;
        }
    }

    /// Blends the clipped run `x0..x1` of row `y` with one colour.
    fn blend_run(&mut self, y: i64, x0: i64, x1: i64, col: [f32; 3], a: f32) {
        let row = y as usize * self.w as usize;
        let (inv, ca) = (1.0 - a, col.map(|c| c * a));
        for d in &mut self.acc[row + x0 as usize..row + x1 as usize] {
            for i in 0..3 {
                d[i] = d[i] * inv + ca[i];
            }
        }
    }

    /// The clipped dot range of the box `[x0, x1) × [y0, y1)` (integer dots).
    fn range(&self, x0: i64, y0: i64, x1: i64, y1: i64) -> (i64, i64, i64, i64) {
        let [cx0, cy0, cx1, cy1] = self.clip;
        (x0.max(cx0), y0.max(cy0), x1.min(cx1), y1.min(cy1))
    }

    /// Draws `text`; only the dots inside the clip are visited, so the cost
    /// is bounded by the clip area whatever the text's size (D25).
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        text: &str,
        anchor: [f32; 2],
        size_dots: f32,
        align: Align,
        valign: VAlign,
        font: FontChoice,
        face: Face,
        col: [f32; 3],
        a: f32,
        max_w: u32,
        fonts: &DisplayFonts,
    ) {
        let ext = text_extent(
            text, anchor, size_dots, align, valign, font, face, max_w, fonts,
        );
        let TextExtent {
            glyphs,
            left,
            top,
            w,
            h,
            amp,
            ..
        } = ext;
        let s = i64::from(ext.scale);
        let wave = amp > 0;
        let (x0, y0, x1, y1) = self.range(
            left,
            top - amp,
            left.saturating_add(w),
            top.saturating_add(h + amp),
        );
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        // Rasterise only the characters that reach the clip.
        let cell = i64::from(glyphs.width() + GLYPH_SPACING) * s;
        let first = ((x0 - left) / cell).max(0) as usize;
        let last = ((x1 - 1 - left) / cell).max(0) as usize;
        let visible: String = text.chars().skip(first).take(last + 1 - first).collect();
        let left = left + first as i64 * cell;
        let mut bits = Vec::new();
        let (tw, th) = glyphs.render(&visible, &mut bits);
        if wave {
            // Character `i` (of the whole text) drops by its wave offset.
            let sh: Vec<i64> = (0..visible.chars().count())
                .map(|i| (wave_offset(first + i) * s as f32).round() as i64)
                .collect();
            for (i, &d) in sh.iter().enumerate() {
                let cx0 = i * (glyphs.width() + GLYPH_SPACING) as usize;
                let cx1 = (cx0 + glyphs.width() as usize).min(tw as usize);
                for x in cx0..cx1 {
                    for y in 0..th as i64 {
                        let lit = bits[y as usize * tw as usize + x] != 0;
                        let ty = top + y * s + d;
                        if !lit {
                            continue;
                        }
                        let (px0, py0, px1, py1) =
                            self.range(left + x as i64 * s, ty, left + (x as i64 + 1) * s, ty + s);
                        for yy in py0..py1 {
                            if px0 < px1 {
                                self.blend_run(yy, px0, px1, col, a);
                            }
                        }
                    }
                }
            }
            return;
        }
        let (x1, y1) = (
            x1.min(left + i64::from(tw) * s),
            y1.min(top + i64::from(th) * s),
        );
        let y0 = y0.max(top);
        // Lit runs of each glyph row, as clipped dot spans; each source row is
        // reused for its `scale` output rows.
        let mut spans: Vec<(i64, i64)> = Vec::new();
        let mut src_row = usize::MAX;
        for y in y0..y1 {
            let r = ((y - top) / s) as usize;
            if r != src_row {
                src_row = r;
                spans.clear();
                let bits_row = &bits[r * tw as usize..(r + 1) * tw as usize];
                let mut j = 0;
                while j < bits_row.len() {
                    if bits_row[j] == 0 {
                        j += 1;
                        continue;
                    }
                    let start = j;
                    while j < bits_row.len() && bits_row[j] != 0 {
                        j += 1;
                    }
                    let sx0 = (left + start as i64 * s).max(x0);
                    let sx1 = (left + j as i64 * s).min(x1);
                    if sx0 < sx1 {
                        spans.push((sx0, sx1));
                    }
                }
            }
            for &(sx0, sx1) in &spans {
                self.blend_run(y, sx0, sx1, col, a);
            }
        }
    }

    /// Clipped dots whose centres lie in `[x0, x1) × [y0, y1)` (dot units).
    fn cells(&self, b: [f32; 4]) -> (i64, i64, i64, i64) {
        let edge = |v: f32| (v - 0.5).ceil() as i64;
        self.range(edge(b[0]), edge(b[1]), edge(b[2]), edge(b[3]))
    }
}

fn rgb01(c: [u8; 3]) -> [f32; 3] {
    c.map(|v| f32::from(v) / 255.0)
}

impl DmdFrame {
    /// An all-off frame.
    pub fn new(width: u32, height: u32) -> DmdFrame {
        DmdFrame {
            width,
            height,
            dots: vec![[0; 3]; width as usize * height as usize],
        }
    }

    /// Drive of dot `(x, y)`; `[0; 3]` (an off dot) outside the frame or when
    /// `dots` is shorter than `width * height`. Never panics.
    pub fn get(&self, x: u32, y: u32) -> [u8; 3] {
        if x >= self.width || y >= self.height {
            return [0; 3];
        }
        let idx = u64::from(y) * u64::from(self.width) + u64::from(x);
        usize::try_from(idx)
            .ok()
            .and_then(|i| self.dots.get(i))
            .copied()
            .unwrap_or([0; 3])
    }

    /// Sets dot `(x, y)` (ignored outside).
    pub fn set(&mut self, x: u32, y: u32, drive: [u8; 3]) {
        if x < self.width && y < self.height {
            let idx = u64::from(y) * u64::from(self.width) + u64::from(x);
            if let Some(d) = usize::try_from(idx).ok().and_then(|i| self.dots.get_mut(i)) {
                *d = drive;
            }
        }
    }

    /// Dots with any channel above 0.
    pub fn lit_count(&self) -> usize {
        self.dots
            .iter()
            .filter(|d| d.iter().any(|&c| c > 0))
            .count()
    }

    /// Composes `scene` at `elapsed_ms` for `spec`: background, then each
    /// visible layer back to front ("over" with the layer's opacity), then
    /// quantised (mono modes: brightest channel to 16 levels). Text uses the
    /// built-in fonts and no persist values: [`compose_with`](Self::compose_with)
    /// with [`DisplayFonts::builtin`] and empty [`PersistValues`].
    pub fn compose(
        spec: &DmdSpec,
        scene: &Scene,
        elapsed_ms: u64,
        scores: &ScoreState,
        images: &ImageSet,
    ) -> DmdFrame {
        DmdFrame::compose_with(
            spec,
            scene,
            elapsed_ms,
            scores,
            images,
            &DisplayFonts::builtin(),
            &PersistValues::default(),
        )
    }

    /// [`compose`](Self::compose) with the table's `fonts` (a bundle's
    /// `font_dmd_*` sheets, D32) and `persist` values for the
    /// `{persist:<key>}` text placeholder (SPEC §4 5.3).
    pub fn compose_with(
        spec: &DmdSpec,
        scene: &Scene,
        elapsed_ms: u64,
        scores: &ScoreState,
        images: &ImageSet,
        fonts: &DisplayFonts,
        persist: &PersistValues,
    ) -> DmdFrame {
        let (w, h) = (spec.width, spec.height);
        let (fw, fh) = (w as f32, h as f32);
        let mut c = Canvas {
            w,
            h,
            acc: vec![rgb01(scene.background); w as usize * h as usize],
            clip: [0, 0, i64::from(w), i64::from(h)],
        };
        let full = c.full();
        let mut video_count = 0;
        for layer in &scene.layers {
            let slot = video_count;
            video_count += usize::from(matches!(layer.kind, LayerKind::Video(_)));
            let Some((st, age)) = scene.presentation(layer, elapsed_ms) else {
                continue;
            };
            let col = rgb01(layer.color);
            let a = st.opacity;
            let box_px = |bw: f32, bh: f32| {
                let x0 = layer.align.left_of(st.x * fw, bw);
                let y0 = layer.valign.top_of(st.y * fh, bh);
                [x0, y0, x0 + bw, y0 + bh]
            };
            match &layer.kind {
                LayerKind::Text(t) => {
                    // A minimum-scale glyph can still exceed the requested
                    // width. Clip the final raster to the anchored layer.
                    let [l, _, r, _] = box_px(layer.w * fw, 0.0);
                    let (x0, _, x1, _) = c.cells([l, 0.0, r, fh]);
                    if x0 >= x1 {
                        continue;
                    }
                    c.set_clip([x0, 0, x1, i64::from(h)]);
                    let text = expand_text_with(t, scores, persist);
                    c.text(
                        &text,
                        [st.x * fw, st.y * fh],
                        layer.size * fh,
                        layer.align,
                        layer.valign,
                        layer.font,
                        scene.face_of(layer),
                        col,
                        a,
                        (fw * layer.w.min(1.0)).round() as u32,
                        fonts,
                    );
                    c.clip = full;
                }
                LayerKind::Rect => {
                    let (x0, y0, x1, y1) = c.cells(box_px(layer.w * fw, layer.h * fh));
                    if x0 < x1 {
                        for y in y0..y1 {
                            c.blend_run(y, x0, x1, col, a);
                        }
                    }
                }
                LayerKind::Image(file) | LayerKind::Video(file) => {
                    let frame;
                    let source = if matches!(layer.kind, LayerKind::Video(_)) {
                        frame = images.videos.sample(slot, file, age);
                        frame.as_ref().map(super::VideoFrame::image)
                    } else {
                        images.get(file)
                    };
                    let Some(img) = source.filter(|i| i.is_valid()) else {
                        continue;
                    };
                    let bw = layer.w * fw;
                    let bh = if layer.h > 0.0 {
                        layer.h * fh
                    } else {
                        bw * img.height as f32 / img.width as f32
                    };
                    if bw <= 0.0 || bh <= 0.0 {
                        continue;
                    }
                    let b = box_px(bw, bh);
                    let (x0, y0, x1, y1) = c.cells(b);
                    // Nearest texel per column, computed once (byte offsets).
                    let us: Vec<usize> = (x0..x1)
                        .map(|x| {
                            (((x as f32 + 0.5 - b[0]) / bw * img.width as f32) as u32)
                                .min(img.width - 1) as usize
                                * 4
                        })
                        .collect();
                    let stride = img.width as usize * 4;
                    let tint = col.map(|v| v / 255.0);
                    for y in y0..y1 {
                        let v = (((y as f32 + 0.5 - b[1]) / bh * img.height as f32) as u32)
                            .min(img.height - 1) as usize;
                        let src = &img.pixels[v * stride..(v + 1) * stride];
                        for (x, &u) in (x0..x1).zip(&us) {
                            let p = &src[u..u + 4];
                            if p[3] == 0 {
                                continue;
                            }
                            let pa = f32::from(p[3]) / 255.0;
                            let tinted = core::array::from_fn(|i| f32::from(p[i]) * tint[i]);
                            c.blend_at(x, y, tinted, a * pa);
                        }
                    }
                }
                // Physical instruments live on LCD canvases. Keep the
                // live score legible if a host substitutes a dot panel.
                LayerKind::Score | LayerKind::Instrument { .. } => {
                    // The layout box is the layer box ∩ the display, so a huge or
                    // off-screen box cannot blow up text sizes (D25).
                    let b = box_px(layer.w * fw, layer.h * fh);
                    let b = [b[0].max(0.0), b[1].max(0.0), b[2].min(fw), b[3].min(fh)];
                    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
                    if bw <= 0.0 || bh <= 0.0 {
                        continue;
                    }
                    // Score text stays inside the box: dots whose centres lie in it.
                    let edge = |v: f32| (v - 0.5).ceil() as i64;
                    c.set_clip([edge(b[0]), edge(b[1]), edge(b[2]), edge(b[3])]);
                    for t in score_view_layout(scores) {
                        let tc = col.map(|v| v * t.emphasis);
                        c.text(
                            &t.text,
                            [b[0] + t.x * bw, b[1] + t.y * bh],
                            t.size * bh,
                            t.align,
                            t.valign,
                            layer.font,
                            scene.face_of(layer),
                            tc,
                            a,
                            (bw * t.max_w).max(0.0) as u32,
                            fonts,
                        );
                    }
                    c.clip = full;
                }
            }
        }
        let mono = spec.color != DmdColor::Rgb;
        let dots = c
            .acc
            .iter()
            .map(|p| {
                if mono {
                    let b = p[0].max(p[1]).max(p[2]).clamp(0.0, 1.0);
                    let v = ((b * 15.0).round() as u8) * 17;
                    [v; 3]
                } else {
                    p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
                }
            })
            .collect();
        DmdFrame {
            width: w,
            height: h,
            dots,
        }
    }
}

const DMD_WGSL: &str = r#"
struct U {
    origin: vec2<f32>,
    dims: vec2<f32>,
    pitch: f32,
    radius: f32,
    unlit: f32,
    srgb: f32,
    tint: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var dots: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4<f32>(p, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let local = (pos.xy - u.origin) / u.pitch;
    let cell = floor(local);
    var col = BACKGROUND;
    if (all(cell >= vec2<f32>(0.0)) && all(cell < u.dims)) {
        let centre = u.origin + (cell + vec2<f32>(0.5)) * u.pitch;
        let d = distance(pos.xy, centre);
        let cov = clamp(u.radius - d + 0.5, 0.0, 1.0);
        let drive = textureLoad(dots, vec2<i32>(cell), 0).rgb;
        let dot_col = u.tint.rgb * (vec3<f32>(u.unlit) + (1.0 - u.unlit) * drive);
        col = mix(BACKGROUND, dot_col, cov);
    }
    return encode_output(vec4<f32>(col, 1.0), u.srgb);
}
"#;

pub(super) fn dmd_shader_source() -> String {
    let [r, g, b] = DMD_BACKGROUND;
    format!(
        "const BACKGROUND: vec3<f32> = vec3<f32>({r:?}, {g:?}, {b:?});\n{OUTPUT_WGSL}\n{DMD_WGSL}"
    )
}

/// Draws [`DmdFrame`]s as a procedural dot grid. Its dot texture lives on
/// the device of the context it was created with, and every frame upload
/// goes through that context's queue (kept here), never a caller's (#163
/// round 12, finding 21).
pub struct DmdRenderer {
    // Keep ScoreRenderer compact even where wgpu handles are large.
    // Allocate once at display creation, just like the LCD quad renderer.
    gpu: Box<DmdResources>,
    spec: DmdSpec,
    frame: Option<DmdFrame>,
    dirty: bool,
    srgb: bool,
}

struct DmdResources {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    dots: wgpu::Texture,
    dots_view: wgpu::TextureView,
    /// Per-viewport uniform slots (persistent, DECISIONS "#132 —
    /// Persistent display buffers").
    uniforms: UniformPool<48>,
    /// Bind group of the uniform pool and the dot texture, and the pool
    /// generation it was built for.
    group: (wgpu::BindGroup, u64),
}

impl DmdRenderer {
    /// A renderer of `spec` for targets of `format`.
    pub fn new(ctx: &GpuContext, format: wgpu::TextureFormat, spec: DmdSpec) -> DmdRenderer {
        let device = ctx.device();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("dmd"),
            source: wgpu::ShaderSource::Wgsl(dmd_shader_source().into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dmd"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(48),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("dmd"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("dmd"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let blank = vec![0u8; spec.width as usize * spec.height as usize * 4];
        let dots = upload_rgba8(
            device,
            ctx.queue(),
            "dmd dots",
            spec.width,
            spec.height,
            &blank,
        );
        let dots_view = dots.create_view(&Default::default());
        let uniforms = UniformPool::new(device, ctx.queue(), "dmd uniform");
        let group = (
            Self::bind_group(device, &layout, &uniforms, &dots_view),
            uniforms.generation(),
        );
        DmdRenderer {
            gpu: Box::new(DmdResources {
                device: device.clone(),
                queue: ctx.queue().clone(),
                pipeline,
                layout,
                dots,
                dots_view,
                uniforms,
                group,
            }),
            spec,
            frame: None,
            dirty: true,
            srgb: format.has_srgb_suffix(),
        }
    }

    fn bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniforms: &UniformPool<48>,
        dots_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dmd"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(dots_view),
                },
            ],
        })
    }

    /// Uniform slots in use (one per distinct viewport drawn since the pool
    /// was last replaced); for tests of the persistent buffers.
    #[doc(hidden)]
    pub fn uniform_slots_in_use(&self) -> usize {
        self.gpu.uniforms.len()
    }

    /// The display spec.
    pub fn spec(&self) -> DmdSpec {
        self.spec
    }

    /// Forces the next [`set_frame`](Self::set_frame) to report a change
    /// (resize, expose).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Uploads `frame` if it differs from the current one; returns whether it
    /// changed or [`mark_dirty`](Self::mark_dirty) was called since the last
    /// call (the display then needs a redraw). A frame of another size is
    /// cropped / padded with off dots.
    ///
    /// `queue` must belong to the context the renderer was created with. The
    /// upload always uses the queue of that creating context (kept by the
    /// renderer), so another queue can neither panic wgpu nor lose the frame.
    pub fn set_frame(&mut self, queue: &wgpu::Queue, frame: &DmdFrame) -> bool {
        let _ = queue; // the owning queue is used (see above)
        let dirty = core::mem::take(&mut self.dirty);
        if self.frame.as_ref() == Some(frame) {
            return dirty;
        }
        let (w, h) = (self.spec.width, self.spec.height);
        let mut data = vec![0u8; w as usize * h as usize * 4];
        for y in 0..h {
            for x in 0..w {
                let d = frame.get(x, y);
                let o = (y as usize * w as usize + x as usize) * 4;
                data[o..o + 3].copy_from_slice(&d);
                data[o + 3] = 255;
            }
        }
        write_rgba8(&self.gpu.queue, &self.gpu.dots, &data);
        self.frame = Some(frame.clone());
        true
    }

    /// Records the display into `viewport` of `view` (a texture of
    /// `target_size`): background, unlit and lit dots over the whole viewport.
    pub fn encode(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        target_size: (u32, u32),
        viewport: Rect,
    ) {
        let Some((sx, sy, sw, sh)) = scissor(viewport, target_size) else {
            return;
        };
        let g = dmd_geometry(&self.spec, viewport);
        let tint = dmd_tint(self.spec.color);
        let uniform: [f32; 12] = [
            g.origin[0],
            g.origin[1],
            self.spec.width as f32,
            self.spec.height as f32,
            g.pitch,
            g.radius,
            DMD_UNLIT_LEVEL,
            if self.srgb { 1.0 } else { 0.0 },
            tint[0],
            tint[1],
            tint[2],
            1.0,
        ];
        let gpu = &mut *self.gpu;
        let offset = gpu.uniforms.slot(bytemuck::cast(uniform));
        if gpu.group.1 != gpu.uniforms.generation() {
            gpu.group = (
                Self::bind_group(&gpu.device, &gpu.layout, &gpu.uniforms, &gpu.dots_view),
                gpu.uniforms.generation(),
            );
        }
        let mut pass = load_pass(encoder, view, "dmd");
        pass.set_scissor_rect(sx, sy, sw, sh);
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.group.0, &[offset]);
        pass.draw(0..3, 0..1);
    }
}

/// Renders `frame` on a `spec` DMD filling a `width × height` image
/// (`Rgba8Unorm`, viewport = whole image) and reads it back.
#[cfg(not(target_arch = "wasm32"))]
pub fn render_dmd_to_image(
    ctx: &GpuContext,
    spec: DmdSpec,
    frame: &DmdFrame,
    width: u32,
    height: u32,
) -> Result<RgbaImage, GpuError> {
    let mut r = DmdRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, spec);
    r.set_frame(ctx.queue(), frame);
    render_offscreen(ctx, width, height, |encoder, view| {
        r.encode(
            encoder,
            view,
            (width, height),
            Rect::new(0, 0, width, height),
        );
    })
}

#[cfg(test)]
mod frame_get_tests {
    use super::DmdFrame;
    use proptest::prelude::*;

    /// SPEC section 4 displays: `get` returns the off dot for a missing
    /// entry (short or empty `dots`) and for out-of-range coordinates, equal
    /// to an unlit in-range dot, and never panics.
    #[test]
    fn spec_4_dmd_frame_get_short_dots_is_off() {
        let off = DmdFrame::new(4, 3).get(1, 1);
        assert_eq!(off, [0; 3]);
        let mut f = DmdFrame::new(4, 3);
        f.dots.truncate(5);
        f.dots[4] = [9, 8, 7];
        assert_eq!(f.get(0, 1), [9, 8, 7]);
        assert_eq!(f.get(1, 1), off);
        assert_eq!(f.get(3, 2), off);
        f.dots.clear();
        assert_eq!(f.get(0, 0), off);
        assert_eq!(f.get(4, 0), off);
        assert_eq!(f.get(0, 3), off);
        f.set(1, 1, [1, 1, 1]);
        assert_eq!(f.get(1, 1), off);
        let big = DmdFrame {
            width: u32::MAX,
            height: u32::MAX,
            dots: Vec::new(),
        };
        assert_eq!(big.get(u32::MAX - 1, u32::MAX - 1), off);
    }

    proptest! {
        /// `get` and `set` never panic for any geometry, length and index.
        #[test]
        fn spec_4_dmd_frame_get_never_panics(
            w in any::<u32>(), h in any::<u32>(), len in 0usize..64,
            x in any::<u32>(), y in any::<u32>(),
        ) {
            let mut f = DmdFrame { width: w, height: h, dots: vec![[1, 2, 3]; len] };
            let _ = f.get(x, y);
            f.set(x, y, [4, 5, 6]);
            if x >= w || y >= h || (y as u64 * w as u64 + x as u64) >= len as u64 {
                prop_assert_eq!(f.get(x, y), if x < w && y < h && ((y as u64 * w as u64 + x as u64) < len as u64) { [4,5,6] } else { [0; 3] });
            }
        }
    }
}
