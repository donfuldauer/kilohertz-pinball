//! LCD mode: a 16:9 compositor of rectangles, sprites and vector text.

use super::faces::{
    Face, face_font, face_style, styled_text, text_face, unstyle_char, wave_offset,
};
use super::fonts::DisplayFonts;
#[cfg(not(target_arch = "wasm32"))]
use super::quad::render_offscreen;
use super::quad::{
    GLYPH_SLOTS, QuadDraw, QuadInstance, QuadRenderer, STROKE_HALF_WIDTH, WHITE, glyph_slot,
};
use super::routing::fit_aspect;
use super::scene::{LayerKind, Scene};
use super::score::{PersistValues, ScoreState, expand_text_with, score_view_layout};
use super::{DisplayError, ImageSet, RgbaImage};
use crate::gpu::{GpuContext, GpuError};
use crate::topology::Rect;
use std::collections::BTreeMap;

/// Glyph advance of the vector font, glyph units (5 wide + 1 space).
pub const GLYPH_ADVANCE_UNITS: f32 = 6.0;
/// Stroke half-width of the vector font, glyph units (a glyph cell is 5 × 7
/// units; one unit = cell height / 7).
pub const GLYPH_STROKE_HALF_WIDTH: f32 = STROKE_HALF_WIDTH;

/// Width in pixels of `text` in the vector font with glyph cells `cell`
/// pixels tall: `(6n − 1) · cell / 7` (0 for empty text).
pub fn vector_text_width(text: &str, cell: f32) -> f32 {
    let n = text.chars().count();
    if n == 0 {
        return 0.0;
    }
    (GLYPH_ADVANCE_UNITS * n as f32 - 1.0) * cell / 7.0
}

/// Text wider than this fraction of the canvas (score text: of its box) is
/// shrunk to fit.
pub const TEXT_FIT: f32 = 0.96;

/// LCD canvas size.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LcdSpec {
    /// Canvas width, pixels.
    pub width: u32,
    /// Canvas height, pixels.
    pub height: u32,
}

impl Default for LcdSpec {
    fn default() -> Self {
        LcdSpec {
            width: 1920,
            height: 1080,
        }
    }
}

impl LcdSpec {
    /// A canvas of `width × height` (16..=8192 each).
    pub fn new(width: u32, height: u32) -> Result<LcdSpec, DisplayError> {
        if !(16..=8192).contains(&width) || !(16..=8192).contains(&height) {
            return Err(DisplayError::BadSize(format!(
                "LCD {width}x{height} (16..=8192 each)"
            )));
        }
        Ok(LcdSpec { width, height })
    }
}

/// One LCD draw, canvas pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum LcdItem {
    /// A filled rectangle `[x0, y0, x1, y1]`, straight-alpha colour.
    Rect {
        /// Rectangle.
        rect: [f32; 4],
        /// Colour and opacity.
        color: [u8; 4],
    },
    /// An image stretched over `rect`, multiplied by `color` (alpha =
    /// opacity).
    Image {
        /// Bundle path (an [`ImageSet`] key).
        file: String,
        /// Rectangle.
        rect: [f32; 4],
        /// Tint and opacity.
        color: [u8; 4],
    },
    /// A video sample in a reusable GPU slot.
    Video {
        /// Zero-based video layer index.
        slot: usize,
        /// Shared decoded pixels.
        frame: super::VideoFrame,
        /// Canvas rectangle.
        rect: [f32; 4],
        /// Tint and opacity.
        color: [u8; 4],
    },
    /// One driven cell in a historical score panel.
    Instrument {
        /// Number wheel, dial or segment state.
        cell: super::InstrumentCell,
        /// Cell rectangle.
        rect: [f32; 4],
        /// Paper or emitter tint and opacity.
        color: [u8; 4],
    },
    /// One line of vector text.
    Text {
        /// Text.
        text: String,
        /// Top-left corner of the first glyph cell.
        origin: [f32; 2],
        /// Glyph cell height, pixels.
        cell: f32,
        /// Colour and opacity.
        color: [u8; 4],
    },
}

/// What the LCD shows: a background and items back to front.
#[derive(Clone, Debug, PartialEq)]
pub struct LcdDrawList {
    /// Canvas width.
    pub width: u32,
    /// Canvas height.
    pub height: u32,
    /// Background colour.
    pub background: [u8; 3],
    /// Items, back to front.
    pub items: Vec<LcdItem>,
}

fn rgba(c: [u8; 3], opacity: f32) -> [u8; 4] {
    [
        c[0],
        c[1],
        c[2],
        (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Width in pixels of `chars` characters of `face` with glyph cells
/// `cell` pixels tall: `(n·(w + 1) − 1) · x_scale · cell / h` for a face of
/// `w × h` units ([`vector_text_width`] for the default face).
pub fn face_text_width(face: Face, chars: usize, cell: f32) -> f32 {
    let Some(ff) = face_font(face) else {
        let n = chars;
        if n == 0 {
            return 0.0;
        }
        return (GLYPH_ADVANCE_UNITS * n as f32 - 1.0) * cell / 7.0;
    };
    if chars == 0 {
        return 0.0;
    }
    let adv = (ff.width() + 1) as f32;
    (adv * chars as f32 - 1.0) * face_style(face).x_scale * cell / ff.height() as f32
}

#[allow(clippy::too_many_arguments)]
fn text_item(
    text: String,
    face: Face,
    anchor: [f32; 2],
    cell: f32,
    align: super::Align,
    valign: super::VAlign,
    color: [u8; 4],
    max_w: f32,
) -> LcdItem {
    let mut cell = cell;
    let n = text.chars().count();
    let w = face_text_width(face, n, cell);
    if w > max_w && w > 0.0 {
        cell *= max_w / w;
    }
    let w = face_text_width(face, n, cell);
    LcdItem::Text {
        origin: [align.left_of(anchor[0], w), valign.top_of(anchor[1], cell)],
        text: styled_text(face, &text),
        cell,
        color,
    }
}

impl LcdDrawList {
    /// Composes `scene` at `elapsed_ms` on a `spec` canvas. Text is shrunk to
    /// [`TEXT_FIT`] of the text box width (default canvas width, score text: of its box width, or of its
    /// column in the multi-player grid). Images with `h = 0`
    /// keep their aspect (from `images`; skipped when missing). No persist
    /// values: [`compose_with`](Self::compose_with) with empty
    /// [`PersistValues`].
    pub fn compose(
        spec: &LcdSpec,
        scene: &Scene,
        elapsed_ms: u64,
        scores: &ScoreState,
        images: &ImageSet,
    ) -> LcdDrawList {
        LcdDrawList::compose_with(
            spec,
            scene,
            elapsed_ms,
            scores,
            images,
            &PersistValues::default(),
        )
    }

    /// [`compose`](Self::compose) with `persist` values for the
    /// `{persist:<key>}` text placeholder.
    pub fn compose_with(
        spec: &LcdSpec,
        scene: &Scene,
        elapsed_ms: u64,
        scores: &ScoreState,
        images: &ImageSet,
        persist: &PersistValues,
    ) -> LcdDrawList {
        Self::compose_rolling(spec, scene, elapsed_ms, scores, images, persist, None)
    }

    pub(super) fn compose_rolling(
        spec: &LcdSpec,
        scene: &Scene,
        elapsed_ms: u64,
        scores: &ScoreState,
        images: &ImageSet,
        persist: &PersistValues,
        advance: Option<(i64, u64)>,
    ) -> Self {
        let (fw, fh) = (spec.width as f32, spec.height as f32);
        let mut items = Vec::new();
        let mut video_count = 0;
        for layer in &scene.layers {
            let slot = video_count;
            video_count += usize::from(matches!(layer.kind, LayerKind::Video(_)));
            let Some((st, age)) = scene.presentation(layer, elapsed_ms) else {
                continue;
            };
            let bx = |bw: f32, bh: f32| {
                let x0 = layer.align.left_of(st.x * fw, bw);
                let y0 = layer.valign.top_of(st.y * fh, bh);
                [x0, y0, x0 + bw, y0 + bh]
            };
            let color = rgba(layer.color, st.opacity);
            match &layer.kind {
                LayerKind::Text(t) => items.push(text_item(
                    expand_text_with(t, scores, persist),
                    scene.face_of(layer),
                    [st.x * fw, st.y * fh],
                    layer.size * fh,
                    layer.align,
                    layer.valign,
                    color,
                    fw * TEXT_FIT * layer.w.min(1.0),
                )),
                LayerKind::Rect => items.push(LcdItem::Rect {
                    rect: bx(layer.w * fw, layer.h * fh),
                    color,
                }),
                LayerKind::Image(file) => {
                    let bw = layer.w * fw;
                    let bh = if layer.h > 0.0 {
                        layer.h * fh
                    } else {
                        match images.get(file).filter(|i| i.is_valid()) {
                            Some(img) => bw * img.height as f32 / img.width as f32,
                            None => continue,
                        }
                    };
                    items.push(LcdItem::Image {
                        file: file.clone(),
                        rect: bx(bw, bh),
                        color,
                    });
                }
                LayerKind::Video(file) => {
                    let Some(frame) = images.videos.sample(slot, file, age) else {
                        continue;
                    };
                    let bw = layer.w * fw;
                    let bh = if layer.h > 0.0 {
                        layer.h * fh
                    } else {
                        bw * frame.image().height as f32 / frame.image().width as f32
                    };
                    items.push(LcdItem::Video {
                        slot,
                        frame,
                        rect: bx(bw, bh),
                        color,
                    });
                }
                LayerKind::Instrument { kind, digits, text } => super::instrument::draw_cells(
                    &mut items,
                    *kind,
                    *digits,
                    text.as_deref(),
                    &layer.style,
                    super::instrument::Readout {
                        scores,
                        persist,
                        advance,
                    },
                    bx(layer.w * fw, layer.h * fh),
                    color,
                ),
                LayerKind::Score => {
                    let b = bx(layer.w * fw, layer.h * fh);
                    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
                    for t in score_view_layout(scores) {
                        let c = layer
                            .color
                            .map(|v| (f32::from(v) * t.emphasis).round() as u8);
                        items.push(text_item(
                            t.text,
                            scene.face_of(layer),
                            [b[0] + t.x * bw, b[1] + t.y * bh],
                            t.size * bh,
                            t.align,
                            t.valign,
                            rgba(c, st.opacity),
                            bw * t.max_w * TEXT_FIT,
                        ));
                    }
                }
            }
        }
        LcdDrawList {
            width: spec.width,
            height: spec.height,
            background: scene.background,
            items,
        }
    }
}

fn premul(c: [u8; 4]) -> [f32; 4] {
    let a = f32::from(c[3]) / 255.0;
    [
        f32::from(c[0]) / 255.0 * a,
        f32::from(c[1]) / 255.0 * a,
        f32::from(c[2]) / 255.0 * a,
        a,
    ]
}

/// Draws [`LcdDrawList`]s.
pub struct LcdRenderer {
    // Keep ScoreRenderer compact on DX12, where the quad pipeline has
    // larger native handles. Allocate once at display creation.
    quads: Box<QuadRenderer>,
    spec: LcdSpec,
    images: BTreeMap<String, usize>,
    videos: [Option<usize>; super::video::SLOTS],
    /// Style textures of customised instrument cells, by content. Never
    /// replaced (a recorded draw may still sample one); at most
    /// [`MAX_STYLE_TEXTURES`].
    styles: BTreeMap<[u8; STYLE_BYTES], usize>,
    list: Option<LcdDrawList>,
    dirty: bool,
}

const STYLE_BYTES: usize = super::instrument::STYLE_TEXELS * 4;

/// Most distinct instrument styles one LCD keeps textures for. Styles come
/// from the table's scenes (at most 64 layers each); a cell whose style
/// finds the cache full is drawn with today's look.
pub const MAX_STYLE_TEXTURES: usize = 1024;

impl LcdRenderer {
    /// A renderer of a `spec` canvas for targets of `format`.
    pub fn new(ctx: &GpuContext, format: wgpu::TextureFormat, spec: LcdSpec) -> LcdRenderer {
        LcdRenderer {
            quads: Box::new(QuadRenderer::new(ctx, format)),
            spec,
            images: BTreeMap::new(),
            videos: [None; super::video::SLOTS],
            styles: BTreeMap::new(),
            list: None,
            dirty: true,
        }
    }

    /// The canvas spec.
    pub fn spec(&self) -> LcdSpec {
        self.spec
    }

    /// Uploads the image used by scene layers with `file = <file>` (setting
    /// the same file again replaces its texture in place). Marks the display
    /// changed. An invalid image, or one with a side above the device's
    /// `max_texture_dimension_2d` (untrusted bundles), is refused with
    /// [`GpuError::InvalidArgument`]; a previous image of that file stays
    /// and the display is not marked changed.
    ///
    /// `ctx` must be the context the renderer was created with. The upload
    /// always goes through the queue of that creating context (kept by the
    /// renderer), never `ctx`'s, so another context can neither panic wgpu
    /// nor leave a texture without its pixels (#163 round 12, finding 21).
    pub fn set_image(
        &mut self,
        ctx: &GpuContext,
        file: &str,
        image: &RgbaImage,
    ) -> Result<(), GpuError> {
        let _ = ctx; // the owning queue is used (see above)
        match self.images.get(file) {
            Some(&i) => self.quads.replace_image(i, image)?,
            None => {
                let i = self.quads.add_image(image)?;
                self.images.insert(file.to_owned(), i);
            }
        }
        self.dirty = true;
        Ok(())
    }

    /// Rebuilds the vector-font atlas from `fonts.font_5x7()` (the LCD's
    /// vector font is the 5×7 glyph set, so a bundle's `font_dmd_5x7` sheet
    /// drives it) and the reel numerals of `number_font = "8x16"` from
    /// `fonts.font_8x16()`, and marks the display changed. Like [`set_image`](Self::set_image), the upload uses the
    /// queue of the context the renderer was created with.
    pub fn set_fonts(&mut self, ctx: &GpuContext, fonts: &DisplayFonts) {
        let _ = ctx; // the owning queue is used (see set_image)
        self.quads.set_fonts(fonts.font_5x7(), fonts.font_8x16());
        self.dirty = true;
    }

    /// `(uniform slots in use, instance ring capacity)` of the persistent
    /// buffers; for tests that repeated encodes do not grow them.
    #[doc(hidden)]
    pub fn buffer_stats(&self) -> (usize, usize) {
        self.quads.buffer_stats()
    }

    /// Textures held (the built-in white one included); for tests of
    /// in-place replacement.
    #[doc(hidden)]
    pub fn texture_count(&self) -> usize {
        self.quads.texture_count()
    }

    /// Forces the next [`set_draw_list`](Self::set_draw_list) to report a
    /// change (resize, expose).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Takes `list` as the content; returns whether the display needs a
    /// redraw: the content differs from the current one, or an image was set
    /// or [`mark_dirty`](Self::mark_dirty) was called since the last call.
    ///
    /// `queue` must belong to the context the renderer was created with; it
    /// is not used (video and image uploads
    /// use the renderer's own queue).
    pub fn set_draw_list(&mut self, _queue: &wgpu::Queue, list: &LcdDrawList) -> bool {
        let dirty = core::mem::take(&mut self.dirty);
        if self.list.as_ref() == Some(list) {
            return dirty;
        }
        for item in &list.items {
            if let LcdItem::Instrument { cell, .. } = item
                && let Some(texels) = cell.style_texels()
                && !self.styles.contains_key(&texels)
                && self.styles.len() < MAX_STYLE_TEXTURES
            {
                let image = RgbaImage {
                    width: super::instrument::STYLE_TEXELS as u32,
                    height: 1,
                    pixels: texels.to_vec(),
                };
                if let Ok(index) = self.quads.add_image(&image) {
                    self.styles.insert(texels, index);
                }
            }
            let LcdItem::Video { slot, frame, .. } = item else {
                continue;
            };
            let Some(texture) = self.videos.get_mut(*slot) else {
                continue;
            };
            if self.list.as_ref().is_some_and(|old| {
                old.items
                    .iter()
                    .any(|it| matches!(it,LcdItem::Video{slot:i,frame:f,..} if i==slot && f==frame))
            }) {
                continue;
            }
            if let Some(index) = *texture {
                // A recorded draw may still sample this slot. Queue writes
                // run before all pending draws, so even a same-size change
                // needs a new texture. Unchanged frames reuse the old one.
                self.quads
                    .replace_image(index, frame.image())
                    .expect("validated video dimensions");
            } else {
                *texture = Some(
                    self.quads
                        .add_image(frame.image())
                        .expect("validated video dimensions"),
                );
            }
        }
        self.list = Some(list.clone());
        true
    }

    /// Records the current content into `viewport` of `view` (a texture of
    /// `target_size`): letterbox black, the canvas fitted to its aspect.
    pub fn encode(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        target_size: (u32, u32),
        viewport: Rect,
    ) {
        let canvas = fit_aspect(viewport, self.spec.width, self.spec.height);
        let s = canvas.w as f32 / self.spec.width as f32;
        let (ox, oy) = (canvas.x as f32, canvas.y as f32);
        let map = |r: [f32; 4]| [ox + r[0] * s, oy + r[1] * s, ox + r[2] * s, oy + r[3] * s];
        let vp = [
            viewport.x as f32,
            viewport.y as f32,
            viewport.right() as f32,
            viewport.bottom() as f32,
        ];
        let mut draws = vec![QuadDraw::solid(vp, [0.0, 0.0, 0.0, 1.0])];
        if let Some(list) = &self.list {
            let full = [0.0, 0.0, self.spec.width as f32, self.spec.height as f32];
            draws.push(QuadDraw::solid(
                map(full),
                premul(rgba(list.background, 1.0)),
            ));
            for item in &list.items {
                match item {
                    LcdItem::Rect { rect, color } => {
                        draws.push(QuadDraw::solid(map(*rect), premul(*color)));
                    }
                    LcdItem::Image { rect, color, .. } | LcdItem::Video { rect, color, .. } => {
                        let texture = match item {
                            LcdItem::Image { file, .. } => self.images.get(file).copied(),
                            LcdItem::Video { slot, .. } => {
                                self.videos.get(*slot).copied().flatten()
                            }
                            _ => None,
                        };
                        let Some(tex) = texture else {
                            continue;
                        };
                        draws.push(QuadDraw {
                            inst: QuadInstance {
                                rect: map(*rect),
                                uv: [0.0, 0.0, 1.0, 1.0],
                                color: premul(*color),
                                params: [1.0, 0.0, 0.0, 0.0],
                            },
                            tex: (tex, WHITE),
                            blend: super::quad::Blend::Over,
                        });
                    }
                    LcdItem::Instrument { cell, rect, color } => {
                        let rect = map(*rect);
                        let uv = if cell.kind == super::Instrument::Tally {
                            let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
                            let side = w.min(h).max(0.01);
                            let (x, y) = (0.5 * w / side, 0.5 * h / side);
                            [0.5 - x, 0.5 - y, 0.5 + x, 0.5 + y]
                        } else {
                            [0.0, 0.0, 1.0, 1.0]
                        };
                        let lamp = match cell.style {
                            super::CellStyle::Lamp {
                                unlit,
                                print,
                                label,
                                ..
                            } if cell.kind == super::Instrument::ScoreLamps => {
                                Some((unlit, print, label))
                            }
                            _ => None,
                        };
                        let tint = match lamp {
                            Some((unlit, ..)) if cell.value == 0 => {
                                [unlit[0], unlit[1], unlit[2], color[3]]
                            }
                            _ => *color,
                        };
                        let style = cell
                            .style_texels()
                            .and_then(|t| self.styles.get(&t).copied());
                        draws.push(QuadDraw {
                            inst: QuadInstance {
                                rect,
                                uv,
                                color: premul(tint),
                                params: cell.params(rect[3] - rect[1], style.is_some()),
                            },
                            tex: (style.unwrap_or(WHITE), WHITE),
                            blend: super::quad::Blend::Over,
                        });
                        if let Some((_, print, label)) = lamp {
                            lamp_label(&mut draws, rect, label.as_str(), print, color[3]);
                        }
                    }
                    LcdItem::Text {
                        text,
                        origin,
                        cell,
                        color,
                    } => {
                        let face = text_face(text);
                        if face == Face::Default {
                            let unit = cell / 7.0;
                            for (i, ch) in text.chars().enumerate() {
                                if ch == ' ' {
                                    continue;
                                }
                                let x = origin[0] + i as f32 * GLYPH_ADVANCE_UNITS * unit;
                                let r = [x, origin[1], x + 5.0 * unit, origin[1] + 7.0 * unit];
                                draws.push(QuadDraw {
                                    inst: QuadInstance {
                                        rect: map(r),
                                        uv: [0.0, 0.0, 5.0, 7.0],
                                        color: premul(*color),
                                        params: [3.0, glyph_slot(ch) as f32, unit * s, 0.0],
                                    },
                                    tex: (WHITE, WHITE),
                                    blend: super::quad::Blend::Over,
                                });
                            }
                            continue;
                        }
                        let (gw, gh) = face_font(face)
                            .map_or((5.0, 7.0), |f| (f.width() as f32, f.height() as f32));
                        let style = face_style(face);
                        let unit = cell / gh;
                        let ux = unit * style.x_scale;
                        for (i, ch) in text.chars().enumerate() {
                            let (f, plain) = unstyle_char(ch);
                            if plain == Some(' ') {
                                continue;
                            }
                            // A plain character inside styled text keeps the
                            // face's cell, drawn with the face's glyph.
                            let slot = plain.map_or(GLYPH_SLOTS - 1, glyph_slot);
                            let x = origin[0] + i as f32 * (gw + 1.0) * ux;
                            let y = origin[1]
                                + if style.wave {
                                    wave_offset(i) * unit
                                } else {
                                    0.0
                                };
                            let r = [x, y, x + gw * ux, y + gh * unit];
                            draws.push(QuadDraw {
                                inst: QuadInstance {
                                    rect: map(r),
                                    uv: [0.0, 0.0, gw, gh],
                                    color: premul(*color),
                                    params: [
                                        3.0,
                                        slot as f32,
                                        ux.min(unit) * s,
                                        if f == face { face.index() as f32 } else { 0.0 },
                                    ],
                                },
                                tex: (WHITE, WHITE),
                                blend: super::quad::Blend::Over,
                            });
                        }
                    }
                }
            }
        }
        self.quads
            .encode(encoder, view, target_size, viewport, &draws);
    }
}

/// The printed value of a score lamp whose glow square is `rect` (target
/// pixels): vector glyphs centred on the lamp, sized so the whole label
/// box stays within 0.75 of the lamp radius (one pixel of margin).
fn lamp_label(draws: &mut Vec<QuadDraw>, rect: [f32; 4], label: &str, print: [u8; 3], alpha: u8) {
    let n = label.chars().count();
    let radius = (rect[3] - rect[1]) * 0.25;
    let reach = 0.75 * radius - 1.0;
    if n == 0 || reach <= 0.0 {
        return;
    }
    // Half-width of the label box per unit of cell height, and half-height.
    let half_w = (GLYPH_ADVANCE_UNITS * n as f32 - 1.0) / 14.0;
    let cell = (reach / (half_w * half_w + 0.25).sqrt()).min(0.6 * radius);
    let unit = cell / 7.0;
    let (cx, cy) = (0.5 * (rect[0] + rect[2]), 0.5 * (rect[1] + rect[3]));
    let (x0, y0) = (cx - half_w * cell, cy - 0.5 * cell);
    let color = premul([print[0], print[1], print[2], alpha]);
    for (i, ch) in label.chars().enumerate() {
        if ch == ' ' {
            continue;
        }
        let x = x0 + i as f32 * GLYPH_ADVANCE_UNITS * unit;
        draws.push(QuadDraw {
            inst: QuadInstance {
                rect: [x, y0, x + 5.0 * unit, y0 + 7.0 * unit],
                uv: [0.0, 0.0, 5.0, 7.0],
                color,
                params: [3.0, glyph_slot(ch) as f32, unit, 0.0],
            },
            tex: (WHITE, WHITE),
            blend: super::quad::Blend::Over,
        });
    }
}

/// Renders `list` on a `spec` LCD filling a `width × height` image
/// (`Rgba8Unorm`, viewport = whole image) and reads it back. `images`
/// supplies the image items; an invalid or oversized one is an error.
#[cfg(not(target_arch = "wasm32"))]
pub fn render_lcd_to_image(
    ctx: &GpuContext,
    spec: LcdSpec,
    list: &LcdDrawList,
    images: &ImageSet,
    width: u32,
    height: u32,
) -> Result<RgbaImage, GpuError> {
    let mut r = LcdRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, spec);
    for (file, img) in images.iter() {
        r.set_image(ctx, file, img)?;
    }
    r.set_draw_list(ctx.queue(), list);
    render_offscreen(ctx, width, height, |encoder, view| {
        r.encode(
            encoder,
            view,
            (width, height),
            Rect::new(0, 0, width, height),
        );
    })
}
