//! Backglass and dual-mode score display.
//!
//! Owner: Subphase 5.3. Stub created by Subphase 1.1.
//!
//! * **Backglass** ([`BackglassRenderer`]): layered translite art; a layer
//!   tied to a lamp is blended through its lamp mask in proportion to the
//!   lamp level (alpha-over), or added on top for flashers.
//! * **Score display**, one of two modes (`backglass.toml`
//!   `[score_display] mode`):
//!   * **DMD** ([`DmdRenderer`]): a procedural dot grid (128 × 32 or 192 × 64
//!     dots; orange, red or RGB). The content is a CPU [`DmdFrame`] of dot
//!     drive levels; the shader draws round dots, unlit dots faintly visible.
//!   * **LCD** ([`LcdRenderer`]): a 16:9 compositor of rectangles, sprites and
//!     scalable "vector" text from an [`LcdDrawList`].
//! * **Fonts** ([`DisplayFonts`]): the kit's built-in 5×7 / 8×16 bitmap
//!   fonts or a bundle's `font_dmd_*` sheets; persist values
//!   ([`PersistValues`]) fill the `{persist:<key>}` scene text placeholder
//!   ([`expand_text_with`]).
//! * **Scenes** ([`Scene`], [`SceneLibrary`], [`ScenePlayer`]): the display
//!   scene format (TOML) shown by the
//!   rules' `display_scenes` commands, plus placeholder scenes
//!   ([`PLACEHOLDER_SCENES`]). Without an active scene the display shows the
//!   score view (formatted by [`format_score`] / [`score_lines`]).
//! * **Routing** ([`display_routes`], [`DisplaySet`]): each display is drawn
//!   into its viewport in the topology plan: a PiP rectangle on the playfield
//!   window or a dedicated window. A dedicated window with a rotated or
//!   mirrored role ([`RoleTransform`](crate::topology::RoleTransform), #539
//!   KP-242) is laid out for the rotated size in a layout texture and copied
//!   onto the window by [`TransformBlit`]; a PiP is never transformed.
//! * **Render to texture** ([`BackglassTexture`], [`ScoreTexture`];
//!   KP-017): the translite and the score display drawn by the
//!   renderers above into their own sampleable [`DISPLAY_TEXTURE_FORMAT`]
//!   texture with a full mip chain (area-weighted average of the stored
//!   bytes; the 2 × 2 box average for exact 2:1 reductions),
//!   for the 3D backbox to sample as emissive surfaces behind glass. The
//!   texture object lives as long as the display, so a material bound to it
//!   is never rebuilt; sampling it in the scene belongs to the backbox
//!   consumer, not to this module. The owner of an LCD [`ScoreTexture`]
//!   registers the scenes' images with [`ScoreTexture::set_image`]; an LCD
//!   image item whose file is not registered is skipped (a missing bundle
//!   image never aborts rendering).
//! * **Change detection**: displays redraw only on change
//!   ([`DmdRenderer::set_frame`], [`LcdRenderer::set_draw_list`],
//!   [`BackglassRenderer::needs_redraw`], [`ChangeTracker`],
//!   [`BackglassTexture::update`], [`ScoreTexture::update`]: an unchanged
//!   frame records no GPU work).
//!
//! Colour: images and compositing are in display-encoded (sRGB-valued)
//! space, as 2D art tools blend. On a non-sRGB target (the preferred
//! surface format and every offscreen target) shader output is written and
//! blended unchanged. On an `*Srgb` target (the fallback surface format) the
//! fixed-function blend would mix in linear space, so the renderers are
//! built for the target's non-sRGB twin
//! ([`LayerTarget::layer_format`](crate::gpu::LayerTarget::layer_format))
//! and draw through a twin-format view of the target, or a twin-format
//! scratch texture copied back where twin views are unavailable
//! ([`LayerCompositor`](crate::gpu::LayerCompositor)); the stored bytes then
//! match the non-sRGB path. Only a renderer built for an `*Srgb` format
//! itself (the degraded last resort, `LayerTarget::Direct` of an `*Srgb`
//! format) still decodes its output in the shader so unblended stored
//! values match, while its blending stays linear.
//!
//! Everything except the renderers is GPU-free.

mod backglass;
mod dmd;
mod fonts;
mod instrument;
pub use instrument::{
    CLASSIC_GHOSTING, CLASSIC_GLOW, COMMA_BIT, CellStyle, DECADE_STAGGER_MS, DEFAULT_ADVANCE_MS,
    DEFAULT_LAMP_GLOW, DEFAULT_LAMP_LIT, DEFAULT_LAMP_PRINT, DEFAULT_LAMP_RADIUS,
    DEFAULT_LAMP_UNLIT, Instrument, InstrumentCell, InstrumentStyle, LampLabel, MAX_LAMP_DECADE,
    MAX_LAMP_LABEL_CHARS, MAX_SCORE_LAMPS, PERIOD_BIT, ReelFont, ScoreLamp, SegmentTechnology,
};
mod lcd;
mod media;
pub use media::{MediaHardware, SceneAudioAction, SceneAudioCue};
mod quad;
pub use quad::TransformBlit;
#[cfg(not(target_arch = "wasm32"))]
pub use quad::render_transformed_to_image;
mod routing;
mod scene;
mod score;
mod texture;
mod video;
pub(crate) use texture::{MIP_LINEAR_WGSL, MIP_WGSL};
pub use video::{VideoClip, VideoFrame};

#[cfg(test)]
mod tests;

#[cfg(not(target_arch = "wasm32"))]
pub use backglass::render_backglass_to_image;
pub use backglass::{
    BackglassDesc, BackglassLayer, BackglassRenderer, LAMP_REDRAW_EPSILON, LayerBlend, LayerLamp,
};
#[cfg(not(target_arch = "wasm32"))]
pub use dmd::render_dmd_to_image;
pub use dmd::{
    DMD_128X32, DMD_192X64, DMD_BACKGROUND, DMD_DOT_RADIUS, DMD_UNLIT_LEVEL, DmdFont, DmdFrame,
    DmdGeometry, DmdRenderer, DmdSpec, dmd_dot_color, dmd_geometry, dmd_text_dots,
    dmd_text_dots_with, dmd_tint,
};
pub use fonts::{DisplayFonts, FONT_5X7_ASSET, FONT_8X16_ASSET, MAX_ASSETS_TOML_BYTES};
#[cfg(not(target_arch = "wasm32"))]
pub use lcd::render_lcd_to_image;
pub use lcd::{
    GLYPH_ADVANCE_UNITS, GLYPH_STROKE_HALF_WIDTH, LcdDrawList, LcdItem, LcdRenderer, LcdSpec,
    MAX_STYLE_TEXTURES, TEXT_FIT, vector_text_width,
};
pub use routing::{
    ChangeTracker, DisplayContent, DisplayDirty, DisplayRoute, DisplaySet, ScoreDisplayConfig,
    ScoreDisplayModel, ScoreRenderer, display_routes, fit_aspect,
};
pub use scene::{
    Align, FontChoice, LayerKind, LayerState, MAX_SCENE_BYTES, MAX_SCENE_LAYERS, MAX_TEXT_CHARS,
    PLACEHOLDER_SCENES, SCORE_SCENE, Scene, SceneError, SceneLayer, SceneLibrary, ScenePlayer,
    VAlign, parse_color, placeholder_scene,
};
pub use score::{
    MAX_PERSIST_KEYS, MAX_PLAYERS, OTHER_PLAYER_EMPHASIS, PersistValues, PlayerRow,
    SCORE_COLUMN_WIDTH, ScoreLines, ScoreState, ScoreText, expand_text, expand_text_with,
    format_score, format_score_with, score_lines, score_view_layout,
};
pub use texture::{
    BackglassTexture, DISPLAY_TEXTURE_FORMAT, DISPLAY_TEXTURE_SRGB_FORMAT, ScoreTexture,
    mip_level_count,
};

use core::fmt;

/// WGSL sources of the display shaders `(name, source)` (for naga
/// validation in tests): the quad compositor and the DMD dot grid.
pub fn shader_sources() -> [(&'static str, String); 2] {
    [
        ("display_quads", quad::quad_shader_source()),
        ("dmd", dmd::dmd_shader_source()),
    ]
}

/// WGSL source of the native-only role-transform blit ([`TransformBlit`],
/// #539 KP-242), for naga validation in tests. Not part of the browser
/// shader inventory (the browser shows one window, never transformed).
pub fn transform_blit_shader_source() -> &'static str {
    quad::transform_blit_shader_source()
}
use std::collections::BTreeMap;

/// Errors from building displays from manifests or images.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayError {
    /// A size outside the supported range.
    BadSize(String),
    /// An image could not be loaded (path, reason).
    Image(String, String),
    /// A lamp mask, lamp or layer reference is unknown.
    Reference(String),
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DisplayError::BadSize(e) => write!(f, "bad display size: {e}"),
            DisplayError::Image(p, e) => write!(f, "image {p}: {e}"),
            DisplayError::Reference(e) => write!(f, "unknown reference: {e}"),
        }
    }
}

impl std::error::Error for DisplayError {}

/// An 8-bit straight-alpha RGBA image, display-encoded (the sRGB values a
/// PNG stores), row 0 at the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width · height · 4` bytes, row-major.
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// A transparent black image. A size whose byte count overflows `usize`
    /// gives an empty pixel buffer, which [`is_valid`](Self::is_valid)
    /// rejects (never a panic from the size arithmetic).
    pub fn new(width: u32, height: u32) -> RgbaImage {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .unwrap_or(0);
        RgbaImage {
            width,
            height,
            pixels: vec![0; len],
        }
    }

    /// Both sides ≥ 1 and `pixels.len() == width · height · 4`. Renderers
    /// refuse (GPU upload) or skip (CPU composition) invalid images.
    pub fn is_valid(&self) -> bool {
        Self::checked(self.width, self.height, &self.pixels, 4)
    }

    fn checked(width: u32, height: u32, data: &[u8], channels: usize) -> bool {
        width > 0
            && height > 0
            && (width as usize)
                .checked_mul(height as usize)
                .and_then(|n| n.checked_mul(channels))
                == Some(data.len())
    }

    /// An opaque image from one grey byte per pixel; `None` on a size mismatch
    /// or a zero size.
    pub fn from_gray(width: u32, height: u32, data: Vec<u8>) -> Option<RgbaImage> {
        if !Self::checked(width, height, &data, 1) {
            return None;
        }
        let pixels = data.iter().flat_map(|&g| [g, g, g, 255]).collect();
        Some(RgbaImage {
            width,
            height,
            pixels,
        })
    }

    /// An opaque image from RGB bytes; `None` on a size mismatch or a zero size.
    pub fn from_rgb(width: u32, height: u32, data: Vec<u8>) -> Option<RgbaImage> {
        if !Self::checked(width, height, &data, 3) {
            return None;
        }
        let pixels = data
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect();
        Some(RgbaImage {
            width,
            height,
            pixels,
        })
    }

    /// An image from RGBA bytes; `None` on a size mismatch or a zero size.
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Option<RgbaImage> {
        if !Self::checked(width, height, &data, 4) {
            return None;
        }
        Some(RgbaImage {
            width,
            height,
            pixels: data,
        })
    }

    /// Pixel `(x, y)`; transparent black outside the image (or the buffer).
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        // Checked: `width`/`height` are public, so an oversized (invalid)
        // image must read as transparent rather than overflow the offset.
        let range = (y as usize)
            .checked_mul(self.width as usize)
            .and_then(|n| n.checked_add(x as usize))
            .and_then(|n| n.checked_mul(4))
            .and_then(|o| Some(o..o.checked_add(4)?));
        match range.and_then(|r| self.pixels.get(r)) {
            Some(p) => [p[0], p[1], p[2], p[3]],
            None => [0; 4],
        }
    }

    /// The pixels with colour multiplied by alpha (for GPU upload).
    pub(crate) fn premultiplied(&self) -> Vec<u8> {
        self.pixels
            .chunks_exact(4)
            .flat_map(|p| {
                let a = u32::from(p[3]);
                let m = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
                [m(p[0]), m(p[1]), m(p[2]), p[3]]
            })
            .collect()
    }
}

/// Images referenced by scenes (`kind = "image"` layers), by bundle path.
/// The caller decodes them (through `pin_assets`' VFS); the displays only
/// read pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageSet {
    videos: video::Videos,
    images: BTreeMap<String, RgbaImage>,
}

impl ImageSet {
    /// An empty set.
    pub fn new() -> ImageSet {
        ImageSet::default()
    }

    /// Adds or replaces the image of `file`.
    pub fn insert(&mut self, file: &str, image: RgbaImage) {
        self.images.insert(file.to_owned(), image);
    }

    /// The image of `file`.
    pub fn get(&self, file: &str) -> Option<&RgbaImage> {
        self.images.get(file)
    }

    /// `(file, image)` pairs in path order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &RgbaImage)> {
        self.images.iter().map(|(k, v)| (k.as_str(), v))
    }
}
