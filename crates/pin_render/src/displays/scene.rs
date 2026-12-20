//! The display scene format (GPU-free): parsing, placeholder scenes, the
//! scene library and the scene player.
//!
//! A scene is a TOML file (`[[scenes]] file` in `table.toml`) of layers drawn
//! back to front on the score display, DMD or LCD alike. Positions and sizes
//! are fractions of the display, so one scene fits every display size. See
//! for the full key list.
//!
//! ```toml
//! schema_version = 1
//! duration_ms = 3000          # 0 = until another scene replaces it
//! repeat = false              # loop the timeline (then it never ends)
//! background = "#000000"
//!
//! [[layers]]
//! kind = "text"               # text | rect | image | video | score | tally
//!                             # | reels | seven_segment | alphanumeric | score_lamps
//! text = "JACKPOT {score}"
//! x = 0.5                     # anchor, fraction of the width
//! y = 0.5                     # anchor, fraction of the height
//! align = "center"            # left | center | right
//! valign = "middle"           # top | middle | bottom
//! size = 0.5                  # glyph cell height, fraction of the height
//! color = "#ffd000"
//! blink_ms = 120              # on/off half period
//! ```

use super::faces::Face;
use super::instrument::{
    DEFAULT_LAMP_GLOW, DEFAULT_LAMP_PRINT, DEFAULT_LAMP_RADIUS, DEFAULT_LAMP_UNLIT,
    MAX_LAMP_LABEL_CHARS, MAX_SCORE_LAMPS,
};
use super::media::{MediaHardware, SceneAudioCue, validate_audio};
use super::{Instrument, InstrumentStyle, LampLabel, ReelFont, ScoreLamp, SegmentTechnology};
use pin_core::SceneId;
use pin_core::schema::table::SceneDef;
use pin_core::script::HostCommandQueue;
use serde::Deserialize;

use core::fmt;
use std::collections::BTreeMap;

/// Largest scene file accepted, bytes.
pub const MAX_SCENE_BYTES: usize = 64 * 1024;
/// Most layers in one scene.
pub const MAX_SCENE_LAYERS: usize = 64;
/// Longest text of one layer, characters.
pub const MAX_TEXT_CHARS: usize = 256;
/// Longest time value accepted (one hour), ms.
pub const MAX_TIME_MS: u64 = 3_600_000;
/// Coordinates must lie within `±MAX_COORD` (display fractions).
pub const MAX_COORD: f32 = 4.0;

/// Name of the built-in score-view scene.
pub const SCORE_SCENE: &str = "scene_score";

/// Placeholder scenes `(id, TOML)`: attract, score view, game over, the A.1
/// example's `scene_powerball_mania`, ball saved and jackpot (4.6 hand-off: `display_scenes`
/// commands always have content).
pub const PLACEHOLDER_SCENES: &[(&str, &str)] = &[
    ("scene_attract", include_str!("scenes/scene_attract.toml")),
    (SCORE_SCENE, include_str!("scenes/scene_score.toml")),
    (
        "scene_game_over",
        include_str!("scenes/scene_game_over.toml"),
    ),
    (
        "scene_powerball_mania",
        include_str!("scenes/scene_powerball_mania.toml"),
    ),
    (
        "scene_ball_saved",
        include_str!("scenes/scene_ball_saved.toml"),
    ),
    ("scene_jackpot", include_str!("scenes/scene_jackpot.toml")),
];

/// The placeholder scene `id`, parsed.
pub fn placeholder_scene(id: &str) -> Option<Scene> {
    PLACEHOLDER_SCENES
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, text)| Scene::from_toml_str(text).expect("placeholder scenes are valid"))
}

/// Why a scene could not be loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SceneError {
    /// The file is larger than [`MAX_SCENE_BYTES`].
    TooLarge(usize),
    /// The file is not UTF-8.
    NotUtf8,
    /// TOML syntax or an unknown / mistyped key.
    Parse(String),
    /// `schema_version` is not 1.
    SchemaVersion(u32),
    /// A value is out of range or missing (layer index, reason).
    Invalid(String),
    /// A scene file could not be read and there is no placeholder of that id.
    Read {
        /// Scene id.
        id: String,
        /// Bundle path.
        file: String,
        /// Reader's message.
        reason: String,
    },
    /// A scene file failed to load.
    InFile {
        /// Scene id.
        id: String,
        /// Bundle path.
        file: String,
        /// What was wrong.
        error: Box<SceneError>,
    },
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SceneError::TooLarge(n) => {
                write!(f, "scene file of {n} bytes exceeds {MAX_SCENE_BYTES}")
            }
            SceneError::NotUtf8 => write!(f, "scene file is not UTF-8"),
            SceneError::Parse(e) => write!(f, "scene TOML: {e}"),
            SceneError::SchemaVersion(v) => write!(f, "scene schema_version {v} (expected 1)"),
            SceneError::Invalid(e) => write!(f, "invalid scene: {e}"),
            SceneError::Read { id, file, reason } => {
                write!(f, "scene {id}: cannot read {file}: {reason}")
            }
            SceneError::InFile { id, file, error } => write!(f, "scene {id} ({file}): {error}"),
        }
    }
}

impl std::error::Error for SceneError {}

/// Horizontal alignment of a layer at its anchor.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    /// Anchor at the left edge.
    Left,
    /// Anchor at the centre.
    Center,
    /// Anchor at the right edge.
    Right,
}

/// Vertical alignment of a layer at its anchor.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VAlign {
    /// Anchor at the top edge.
    Top,
    /// Anchor at the middle.
    Middle,
    /// Anchor at the bottom edge.
    Bottom,
}

impl Align {
    /// Left edge of a box of width `w` anchored at `x`.
    pub fn left_of(self, x: f32, w: f32) -> f32 {
        match self {
            Align::Left => x,
            Align::Center => x - w / 2.0,
            Align::Right => x - w,
        }
    }
}

impl VAlign {
    /// Top edge of a box of height `h` anchored at `y`.
    pub fn top_of(self, y: f32, h: f32) -> f32 {
        match self {
            VAlign::Top => y,
            VAlign::Middle => y - h / 2.0,
            VAlign::Bottom => y - h,
        }
    }
}

/// Font of a text or score layer (layer key `font = "…"`).
///
/// `auto`, `5x7` and `8x16` pick the kit's DMD fonts (the LCD draws them
/// with its vector font); `auto` follows the scene's `font` face when the
/// scene names one ([`Scene::font`]). A [`Face`] name (`italic`, `readout`,
/// `stencil`, `slab`, `rounded`, `extended`, `board`, `wave`) draws the
/// layer in that face on both displays. Any other value is a scene error,
/// as before faces existed. (The scene-level `font` key is lenient
/// instead: an unknown face there falls back to the default look.)
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FontChoice {
    /// 8×16 when it fits the size, else 5×7 (or the scene's face).
    #[default]
    Auto,
    /// The 5×7 font.
    Dmd5x7,
    /// The 8×16 font.
    Dmd8x16,
    /// A display face (never [`Face::Default`], which is [`Auto`](Self::Auto)).
    Face(Face),
}

impl FontChoice {
    /// The choice named `name`, or `None` for an unknown name.
    pub fn from_name(name: &str) -> Option<FontChoice> {
        match name {
            "auto" => Some(FontChoice::Auto),
            "5x7" => Some(FontChoice::Dmd5x7),
            "8x16" => Some(FontChoice::Dmd8x16),
            _ => match Face::from_name(name) {
                Some(Face::Default) => Some(FontChoice::Auto),
                Some(f) => Some(FontChoice::Face(f)),
                None => None,
            },
        }
    }

    /// The face this layer draws with in a scene whose face is
    /// `scene_face`: its own face, the scene's for `auto`, and the kit
    /// fonts ([`Face::Default`]) for an explicit `5x7` / `8x16`.
    pub fn face_in(self, scene_face: Face) -> Face {
        match self {
            FontChoice::Face(f) => f,
            FontChoice::Auto => scene_face,
            FontChoice::Dmd5x7 | FontChoice::Dmd8x16 => Face::Default,
        }
    }
}

impl<'de> Deserialize<'de> for FontChoice {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        FontChoice::from_name(&s).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown font {:?} (auto, 5x7, 8x16 or a face name)",
                s.chars().take(32).collect::<String>()
            ))
        })
    }
}

/// The scene-level face (`font = "…"` at the top of a scene file). Lenient
/// by design: a missing, unknown, over-long or mistyped value is the
/// default face, never an error.
fn scene_face(v: Option<&LenientName>) -> Face {
    v.and_then(|n| n.0.as_deref())
        .filter(|s| s.len() <= 32)
        .and_then(Face::from_name)
        .unwrap_or_default()
}

/// A value read leniently: its text when it is a string, `None` for any
/// other value (number, boolean, date, array, table), which is skipped
/// whole. Reading it this way keeps the scene parser free of the generic
/// TOML value type and its code.
struct LenientName(Option<String>);

impl<'de> Deserialize<'de> for LenientName {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
        struct AnyValue;
        impl<'de> Visitor<'de> for AnyValue {
            type Value = LenientName;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any value")
            }
            fn visit_str<E>(self, v: &str) -> Result<LenientName, E> {
                Ok(LenientName(Some(v.to_owned())))
            }
            fn visit_bool<E>(self, _: bool) -> Result<LenientName, E> {
                Ok(LenientName(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<LenientName, E> {
                Ok(LenientName(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<LenientName, E> {
                Ok(LenientName(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<LenientName, E> {
                Ok(LenientName(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<LenientName, A::Error> {
                while a.next_element::<IgnoredAny>()?.is_some() {}
                Ok(LenientName(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<LenientName, A::Error> {
                while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(LenientName(None))
            }
        }
        d.deserialize_any(AnyValue)
    }
}

/// What a layer draws.
#[derive(Clone, Debug, PartialEq)]
pub enum LayerKind {
    /// One line of text (placeholders: see [`super::expand_text`]).
    Text(String),
    /// A filled rectangle.
    Rect,
    /// An image (bundle path; supplied through [`super::ImageSet`]).
    Image(String),
    /// Indexed KPV1 clip (bundle path).
    Video(String),
    /// A technology-specific readout on the score panel (its
    /// customisation is [`SceneLayer::style`]).
    Instrument {
        /// Dial, reel, seven-segment, alphanumeric or score lamps.
        kind: Instrument,
        /// Number of visible cells (1..24); the lamp count for score lamps.
        digits: u8,
        /// An alphanumeric message, numeric persist placeholder or live score.
        text: Option<String>,
    },
    /// The score view ([`super::score_view_layout`]) inside the layer box.
    Score,
}

/// One validated scene layer. Coordinates are display fractions.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLayer {
    /// What the layer draws.
    pub kind: LayerKind,
    /// Anchor x.
    pub x: f32,
    /// Anchor y.
    pub y: f32,
    /// Box width (LCD text, rect, image, video, score).
    pub w: f32,
    /// Box height (rect, score; image: 0 keeps the image's aspect).
    pub h: f32,
    /// Horizontal alignment.
    pub align: Align,
    /// Vertical alignment.
    pub valign: VAlign,
    /// Text glyph cell height (fraction of the display height).
    pub size: f32,
    /// DMD font.
    pub font: FontChoice,
    /// Colour (DMD mono modes use its brightest channel).
    pub color: [u8; 3],
    /// Opacity, `0..=1`.
    pub alpha: f32,
    /// First visible ms.
    pub start_ms: u64,
    /// End of visibility, ms (0 = end of the scene).
    pub end_ms: u64,
    /// Blink half period, ms (0 = steady).
    pub blink_ms: u64,
    /// Fade-in after `start_ms`, ms.
    pub fade_in_ms: u64,
    /// Fade-out before the end, ms.
    pub fade_out_ms: u64,
    /// Start of a linear move to `(x, y)`.
    pub from: Option<[f32; 2]>,
    /// Duration of the move from `start_ms`, ms.
    pub move_ms: u64,
    /// Customisation of a period score device ([`LayerKind::Instrument`]);
    /// the default (today's look) for every other layer.
    pub style: InstrumentStyle,
}

/// A layer's animated state at one moment.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LayerState {
    /// Anchor x.
    pub x: f32,
    /// Anchor y.
    pub y: f32,
    /// Opacity in `(0, 1]`.
    pub opacity: f32,
}

impl SceneLayer {
    /// The layer at `elapsed` ms into a scene of `scene_duration_ms` (0 =
    /// open-ended), or `None` while invisible (before `start_ms`, after the
    /// end, in a blink-off phase, or fully transparent).
    ///
    /// Blink: visible while `⌊(t − start) / blink⌋` is even. Fades scale the
    /// opacity linearly. A move interpolates linearly from `from` to `(x, y)`
    /// over `move_ms`.
    pub fn state_at(&self, elapsed: u64, scene_duration_ms: u64) -> Option<LayerState> {
        if elapsed < self.start_ms {
            return None;
        }
        let end = if self.end_ms > 0 {
            self.end_ms
        } else if scene_duration_ms > 0 {
            scene_duration_ms
        } else {
            u64::MAX
        };
        if end != u64::MAX && elapsed >= end {
            return None;
        }
        let t = elapsed - self.start_ms;
        if self.blink_ms > 0 && (t / self.blink_ms) % 2 == 1 {
            return None;
        }
        let mut opacity = self.alpha;
        if self.fade_in_ms > 0 && t < self.fade_in_ms {
            opacity *= t as f32 / self.fade_in_ms as f32;
        }
        if self.fade_out_ms > 0 && end != u64::MAX {
            let left = end - elapsed;
            if left < self.fade_out_ms {
                opacity *= left as f32 / self.fade_out_ms as f32;
            }
        }
        if opacity <= 0.0 {
            return None;
        }
        let (x, y) = match self.from {
            Some([fx, fy]) if self.move_ms > 0 && t < self.move_ms => {
                let s = t as f32 / self.move_ms as f32;
                (fx + (self.x - fx) * s, fy + (self.y - fy) * s)
            }
            _ => (self.x, self.y),
        };
        Some(LayerState { x, y, opacity })
    }
}

/// A parsed, validated display scene.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// Presentation characteristics of authored layers and cues.
    pub hardware: MediaHardware,
    /// Timed sound cues in authored order.
    pub audio: Vec<SceneAudioCue>,
    /// Length in ms; 0 = shown until replaced.
    pub duration_ms: u64,
    /// Loop the timeline (the scene then never ends by itself).
    pub repeat: bool,
    /// Background colour.
    pub background: [u8; 3],
    /// Face of the scene's `auto`-font text and score layers (scene key
    /// `font`; [`Face::Default`] when absent or unknown).
    pub font: Face,
    /// Layers, back to front.
    pub layers: Vec<SceneLayer>,
}

impl Scene {
    /// The face `layer` draws with in this scene.
    pub fn face_of(&self, layer: &SceneLayer) -> Face {
        layer.font.face_in(self.font)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScene {
    #[serde(default)]
    font: Option<LenientName>,
    #[serde(default)]
    hardware: MediaHardware,
    #[serde(default)]
    audio: Vec<SceneAudioCue>,
    schema_version: u32,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    repeat: bool,
    #[serde(default)]
    background: Option<String>,
    #[serde(default)]
    layers: Vec<RawLayer>,
}

#[derive(Deserialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum RawKind {
    Text,
    Rect,
    Image,
    Video,
    Tally,
    Reels,
    SevenSegment,
    Alphanumeric,
    ScoreLamps,
    Score,
}

impl RawKind {
    fn name(self) -> &'static str {
        match self {
            RawKind::Text => "text",
            RawKind::Rect => "rect",
            RawKind::Image => "image",
            RawKind::Video => "video",
            RawKind::Tally => "tally",
            RawKind::Reels => "reels",
            RawKind::SevenSegment => "seven_segment",
            RawKind::Alphanumeric => "alphanumeric",
            RawKind::ScoreLamps => "score_lamps",
            RawKind::Score => "score",
        }
    }
}

/// One `[[layers.lamps]]` entry of a `score_lamps` layer.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLamp {
    x: f64,
    y: f64,
    value: i64,
    radius: Option<f64>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLayer {
    kind: RawKind,
    digits: Option<u8>,
    text: Option<String>,
    file: Option<String>,
    x: Option<f32>,
    y: Option<f32>,
    w: Option<f32>,
    h: Option<f32>,
    align: Option<Align>,
    valign: Option<VAlign>,
    size: Option<f32>,
    #[serde(default)]
    font: FontChoice,
    color: Option<String>,
    alpha: Option<f32>,
    #[serde(default)]
    start_ms: u64,
    #[serde(default)]
    end_ms: u64,
    #[serde(default)]
    blink_ms: u64,
    #[serde(default)]
    fade_in_ms: u64,
    #[serde(default)]
    fade_out_ms: u64,
    from: Option<Vec<f32>>,
    #[serde(default)]
    move_ms: u64,
    // Score-device customisation (validated per kind in `device_style`).
    face_color: Option<String>,
    print_color: Option<String>,
    pointer_color: Option<String>,
    values_per_division: Option<i64>,
    number_color: Option<String>,
    bezel_color: Option<String>,
    number_font: Option<String>,
    advance_ms: Option<i64>,
    technology: Option<String>,
    ghosting: Option<f64>,
    glow: Option<f64>,
    comma_every: Option<i64>,
    period_after: Option<i64>,
    unlit_color: Option<String>,
    lamps: Option<Vec<RawLamp>>,
}

/// `#rrggbb` (case-insensitive) as bytes.
pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn invalid(i: usize, what: impl fmt::Display) -> SceneError {
    SceneError::Invalid(format!("layers[{i}]: {what}"))
}

impl Scene {
    /// Parses and validates a scene from TOML text.
    pub fn from_toml_str(text: &str) -> Result<Scene, SceneError> {
        if text.len() > MAX_SCENE_BYTES {
            return Err(SceneError::TooLarge(text.len()));
        }
        let raw: RawScene = toml::from_str(text).map_err(|e| SceneError::Parse(e.to_string()))?;
        if raw.schema_version != 1 {
            return Err(SceneError::SchemaVersion(raw.schema_version));
        }
        if raw.duration_ms > MAX_TIME_MS {
            return Err(SceneError::Invalid(format!(
                "duration_ms {} > {MAX_TIME_MS}",
                raw.duration_ms
            )));
        }
        if raw.repeat && raw.duration_ms == 0 {
            return Err(SceneError::Invalid("repeat needs a duration_ms > 0".into()));
        }
        let background = match raw.background.as_deref() {
            None => [0, 0, 0],
            Some(s) => parse_color(s)
                .ok_or_else(|| SceneError::Invalid(format!("background {s:?} is not #rrggbb")))?,
        };
        if raw.layers.len() > MAX_SCENE_LAYERS {
            return Err(SceneError::Invalid(format!(
                "{} layers > {MAX_SCENE_LAYERS}",
                raw.layers.len()
            )));
        }
        if raw
            .layers
            .iter()
            .filter(|l| l.kind == RawKind::Video)
            .count()
            > super::video::SLOTS
        {
            return Err(SceneError::Invalid("at most two video layers".into()));
        }
        let layers = raw
            .layers
            .into_iter()
            .enumerate()
            .map(|(i, l)| validate_layer(i, l))
            .collect::<Result<Vec<_>, _>>()?;
        validate_audio(&raw.audio, raw.hardware, raw.duration_ms)?;
        Ok(Scene {
            audio: raw.audio,
            hardware: raw.hardware,
            duration_ms: raw.duration_ms,
            repeat: raw.repeat,
            background,
            font: scene_face(raw.font.as_ref()),
            layers,
        })
    }

    /// [`from_toml_str`](Self::from_toml_str) on file bytes (size checked
    /// first, then UTF-8). Never panics.
    pub fn from_bytes(bytes: &[u8]) -> Result<Scene, SceneError> {
        if bytes.len() > MAX_SCENE_BYTES {
            return Err(SceneError::TooLarge(bytes.len()));
        }
        let text = core::str::from_utf8(bytes).map_err(|_| SceneError::NotUtf8)?;
        Scene::from_toml_str(text)
    }

    /// Bundle paths of the scene's images (in layer order, repeats kept).
    pub fn image_files(&self) -> impl Iterator<Item = &str> {
        self.layers.iter().filter_map(|l| match &l.kind {
            LayerKind::Image(f) => Some(f.as_str()),
            _ => None,
        })
    }
}

/// A `#rrggbb` field, or the error naming it.
fn color_field(i: usize, name: &str, v: Option<&str>) -> Result<Option<[u8; 3]>, SceneError> {
    v.map(|s| parse_color(s).ok_or_else(|| invalid(i, format!("{name} {s:?} is not #rrggbb"))))
        .transpose()
}

/// A finite float field within `range`, or the error naming it.
fn float_field(
    i: usize,
    name: &str,
    v: Option<f64>,
    range: core::ops::RangeInclusive<f64>,
) -> Result<Option<f32>, SceneError> {
    match v {
        None => Ok(None),
        Some(v) if v.is_finite() && range.contains(&v) => Ok(Some(v as f32)),
        Some(v) => Err(invalid(
            i,
            format!("{name} = {v} outside {}..={}", range.start(), range.end()),
        )),
    }
}

/// Checks the score-device fields of `l` against its kind (the field
/// matrix of the authoring guide's "Score devices") and builds the style.
/// Returns the style and the layer colour override (`face_color`, or the
/// technology's lit colour when `color` is unset).
fn device_style(
    i: usize,
    l: &RawLayer,
    digits: u8,
) -> Result<(InstrumentStyle, Option<[u8; 3]>), SceneError> {
    use RawKind::{Alphanumeric, Reels, ScoreLamps, SevenSegment, Tally};
    let fields: [(&str, bool, &[RawKind]); 16] = [
        (
            "digits",
            l.digits.is_some(),
            &[Tally, Reels, SevenSegment, Alphanumeric],
        ),
        ("face_color", l.face_color.is_some(), &[Tally, Reels]),
        ("print_color", l.print_color.is_some(), &[Tally, ScoreLamps]),
        ("pointer_color", l.pointer_color.is_some(), &[Tally]),
        (
            "values_per_division",
            l.values_per_division.is_some(),
            &[Tally],
        ),
        ("number_color", l.number_color.is_some(), &[Reels]),
        ("bezel_color", l.bezel_color.is_some(), &[Reels]),
        ("number_font", l.number_font.is_some(), &[Reels]),
        ("advance_ms", l.advance_ms.is_some(), &[Reels]),
        (
            "technology",
            l.technology.is_some(),
            &[SevenSegment, Alphanumeric],
        ),
        (
            "ghosting",
            l.ghosting.is_some(),
            &[SevenSegment, Alphanumeric],
        ),
        (
            "glow",
            l.glow.is_some(),
            &[SevenSegment, Alphanumeric, ScoreLamps],
        ),
        (
            "comma_every",
            l.comma_every.is_some(),
            &[SevenSegment, Alphanumeric],
        ),
        (
            "period_after",
            l.period_after.is_some(),
            &[SevenSegment, Alphanumeric],
        ),
        ("unlit_color", l.unlit_color.is_some(), &[ScoreLamps]),
        ("lamps", l.lamps.is_some(), &[ScoreLamps]),
    ];
    for (name, present, kinds) in fields {
        if present && !kinds.contains(&l.kind) {
            return Err(invalid(
                i,
                format!("{name} is not valid for kind {}", l.kind.name()),
            ));
        }
    }
    let mut style = InstrumentStyle::default();
    let mut color = None;
    match l.kind {
        Tally | Reels => {
            color = color_field(i, "face_color", l.face_color.as_deref())?;
            style.print_color = color_field(i, "print_color", l.print_color.as_deref())?;
            style.pointer_color = color_field(i, "pointer_color", l.pointer_color.as_deref())?;
            style.number_color = color_field(i, "number_color", l.number_color.as_deref())?;
            style.bezel_color = color_field(i, "bezel_color", l.bezel_color.as_deref())?;
            style.values_per_division = match l.values_per_division {
                None => 1,
                Some(v @ (1 | 2 | 5)) => v as u8,
                Some(v) => {
                    return Err(invalid(
                        i,
                        format!("values_per_division = {v} is not 1, 2 or 5"),
                    ));
                }
            };
            style.number_font = match l.number_font.as_deref() {
                None | Some("5x7") => ReelFont::Vector5x7,
                Some("8x16") => ReelFont::Bitmap8x16,
                Some(f) => {
                    return Err(invalid(
                        i,
                        format!("number_font {f:?} is not \"5x7\" or \"8x16\""),
                    ));
                }
            };
            style.advance_ms = match l.advance_ms {
                None => super::instrument::DEFAULT_ADVANCE_MS,
                Some(v @ 40..=1000) => v as u16,
                Some(v) => return Err(invalid(i, format!("advance_ms = {v} outside 40..=1000"))),
            };
        }
        SevenSegment | Alphanumeric => {
            let kind = if l.kind == SevenSegment {
                Instrument::SevenSegment
            } else {
                Instrument::Alphanumeric
            };
            let tech = match l.technology.as_deref() {
                None => SegmentTechnology::default_for(kind),
                Some(t) => SegmentTechnology::from_name(t).ok_or_else(|| {
                    invalid(
                        i,
                        format!(
                            "technology {t:?} is not led_red, plasma_orange, vfd_blue_green or vfd_green"
                        ),
                    )
                })?,
            };
            style.technology = Some(tech);
            style.ghosting =
                float_field(i, "ghosting", l.ghosting, 0.0..=0.5)?.unwrap_or(tech.ghosting());
            style.glow = float_field(i, "glow", l.glow, 0.0..=1.0)?.unwrap_or(tech.glow());
            style.comma_every = match l.comma_every {
                None => 0,
                Some(v @ (0 | 2..=6)) => v as u8,
                Some(v) => {
                    return Err(invalid(i, format!("comma_every = {v} is not 0 or 2..=6")));
                }
            };
            style.period_after = match l.period_after {
                None => 0,
                Some(v) if (0..i64::from(digits)).contains(&v) => v as u8,
                Some(v) => {
                    return Err(invalid(
                        i,
                        format!("period_after = {v} outside 0..={}", i64::from(digits) - 1),
                    ));
                }
            };
            if l.color.is_none() {
                color = Some(tech.lit_color());
            }
        }
        ScoreLamps => {
            style.print_color = Some(
                color_field(i, "print_color", l.print_color.as_deref())?
                    .unwrap_or(DEFAULT_LAMP_PRINT),
            );
            style.unlit_color = color_field(i, "unlit_color", l.unlit_color.as_deref())?
                .unwrap_or(DEFAULT_LAMP_UNLIT);
            style.glow = float_field(i, "glow", l.glow, 0.0..=1.0)?.unwrap_or(DEFAULT_LAMP_GLOW);
            let lamps = l
                .lamps
                .as_deref()
                .ok_or_else(|| invalid(i, "kind = \"score_lamps\" needs `lamps`"))?;
            if lamps.is_empty() || lamps.len() > MAX_SCORE_LAMPS {
                return Err(invalid(
                    i,
                    format!("{} lamps outside 1..={MAX_SCORE_LAMPS}", lamps.len()),
                ));
            }
            style.lamps = lamps
                .iter()
                .enumerate()
                .map(|(j, lamp)| validate_lamp(i, j, lamp))
                .collect::<Result<_, _>>()?;
        }
        _ => {}
    }
    Ok((style, color))
}

fn validate_lamp(i: usize, j: usize, lamp: &RawLamp) -> Result<ScoreLamp, SceneError> {
    let field =
        |name: &str, v: Option<f64>, range| float_field(i, &format!("lamps[{j}].{name}"), v, range);
    let x = field("x", Some(lamp.x), 0.0..=1.0)?.unwrap_or(0.0);
    let y = field("y", Some(lamp.y), 0.0..=1.0)?.unwrap_or(0.0);
    let radius = field("radius", lamp.radius, 0.005..=0.25)?.unwrap_or(DEFAULT_LAMP_RADIUS);
    let value = u64::try_from(lamp.value)
        .ok()
        .filter(|&v| ScoreLamp::decade_of(v).is_some())
        .ok_or_else(|| {
            invalid(
                i,
                format!(
                    "lamps[{j}].value = {} is not m x 10^k (m 1..=9, k 0..=12)",
                    lamp.value
                ),
            )
        })?;
    let label = match lamp.label.as_deref() {
        None => LampLabel::for_value(value),
        Some(text) => LampLabel::new(text)
            .filter(|_| text.len() <= MAX_LAMP_LABEL_CHARS)
            .ok_or_else(|| {
                invalid(
                    i,
                    format!(
                        "lamps[{j}].label must be 1..={MAX_LAMP_LABEL_CHARS} printable ASCII characters"
                    ),
                )
            })?,
    };
    Ok(ScoreLamp {
        x,
        y,
        value,
        radius,
        label,
    })
}

fn validate_layer(i: usize, l: RawLayer) -> Result<SceneLayer, SceneError> {
    if let Some(text) = l.text.as_deref() {
        match l.kind {
            RawKind::Text | RawKind::Alphanumeric => {}
            RawKind::Reels | RawKind::Tally | RawKind::SevenSegment | RawKind::ScoreLamps
                if text == "{score}" || super::instrument::numeric_key(text).is_some() => {}
            _ => {
                return Err(invalid(
                    i,
                    "text requires a text layer or a supported instrument field",
                ));
            }
        }
    }
    if l.file.is_some() && !matches!(l.kind, RawKind::Image | RawKind::Video) {
        return Err(invalid(i, "`file` is only for images and videos"));
    }
    let digits = l.digits.unwrap_or(6);
    let (style, color_override) = device_style(i, &l, digits)?;
    let kind = match l.kind {
        RawKind::Tally
        | RawKind::Reels
        | RawKind::SevenSegment
        | RawKind::Alphanumeric
        | RawKind::ScoreLamps => {
            let kind = match l.kind {
                RawKind::Tally => Instrument::Tally,
                RawKind::Reels => Instrument::Reels,
                RawKind::SevenSegment => Instrument::SevenSegment,
                RawKind::ScoreLamps => Instrument::ScoreLamps,
                _ => Instrument::Alphanumeric,
            };
            let digits = if kind == Instrument::ScoreLamps {
                style.lamps.len().min(usize::from(u8::MAX)) as u8
            } else {
                digits
            };
            if !(1..=24).contains(&digits) && kind != Instrument::ScoreLamps {
                return Err(invalid(i, "digits must be 1..24"));
            }
            if l.text
                .as_ref()
                .is_some_and(|t| t.chars().count() > MAX_TEXT_CHARS)
            {
                return Err(invalid(i, format!("text longer than {MAX_TEXT_CHARS}")));
            }
            LayerKind::Instrument {
                kind,
                digits,
                text: l.text,
            }
        }
        RawKind::Text => {
            let text = l
                .text
                .ok_or_else(|| invalid(i, "kind = \"text\" needs `text`"))?;
            if text.chars().count() > MAX_TEXT_CHARS {
                return Err(invalid(i, format!("text longer than {MAX_TEXT_CHARS}")));
            }
            LayerKind::Text(text)
        }
        RawKind::Image => {
            let file = l
                .file
                .ok_or_else(|| invalid(i, "kind = \"image\" needs `file`"))?;
            if file.is_empty() || file.len() > 256 {
                return Err(invalid(i, "file must be 1..=256 bytes"));
            }
            LayerKind::Image(file)
        }
        RawKind::Video => {
            let file = l.file.ok_or_else(|| invalid(i, "video needs `file`"))?;
            if file.len() > 256
                || file.contains([':', '\\'])
                || file.chars().any(char::is_control)
                || file.split('/').any(|c| matches!(c, "" | "." | ".."))
            {
                return Err(invalid(
                    i,
                    "video requires a safe relative bundle path (1..256 bytes)",
                ));
            }
            LayerKind::Video(file)
        }
        RawKind::Rect => LayerKind::Rect,
        RawKind::Score => LayerKind::Score,
    };
    let is_text = l.kind == RawKind::Text;
    let (dx, dy, da, dv) = if is_text {
        (0.5, 0.5, Align::Center, VAlign::Middle)
    } else {
        (0.0, 0.0, Align::Left, VAlign::Top)
    };
    let x = l.x.unwrap_or(dx);
    let y = l.y.unwrap_or(dy);
    let w = l.w.unwrap_or(1.0);
    let h =
        l.h.unwrap_or(if l.kind == RawKind::Image { 0.0 } else { 1.0 });
    let size = l.size.unwrap_or(0.5);
    let alpha = l.alpha.unwrap_or(1.0);
    let coord = |name: &str, v: f32| {
        if v.is_finite() && v.abs() <= MAX_COORD {
            Ok(())
        } else {
            Err(invalid(i, format!("{name} = {v} outside ±{MAX_COORD}")))
        }
    };
    coord("x", x)?;
    coord("y", y)?;
    let from = match l.from.as_deref() {
        None => None,
        Some(&[fx, fy]) => {
            coord("from[0]", fx)?;
            coord("from[1]", fy)?;
            Some([fx, fy])
        }
        Some(v) => {
            return Err(invalid(
                i,
                format!("from needs exactly 2 numbers, got {}", v.len()),
            ));
        }
    };
    for (name, v) in [("w", w), ("h", h)] {
        if !(v.is_finite() && (0.0..=MAX_COORD).contains(&v)) {
            return Err(invalid(i, format!("{name} = {v} outside 0..={MAX_COORD}")));
        }
    }
    if !(size.is_finite() && size > 0.0 && size <= MAX_COORD) {
        return Err(invalid(
            i,
            format!("size = {size} outside (0, {MAX_COORD}]"),
        ));
    }
    if !(alpha.is_finite() && (0.0..=1.0).contains(&alpha)) {
        return Err(invalid(i, format!("alpha = {alpha} outside 0..=1")));
    }
    for (name, v) in [
        ("start_ms", l.start_ms),
        ("end_ms", l.end_ms),
        ("blink_ms", l.blink_ms),
        ("fade_in_ms", l.fade_in_ms),
        ("fade_out_ms", l.fade_out_ms),
        ("move_ms", l.move_ms),
    ] {
        if v > MAX_TIME_MS {
            return Err(invalid(i, format!("{name} = {v} > {MAX_TIME_MS}")));
        }
    }
    // `face_color` wins over `color`; a segment technology supplies the lit
    // colour only when `color` is unset.
    let authored = color_field(i, "color", l.color.as_deref())?;
    let color = if l.face_color.is_some() {
        color_override
    } else {
        authored.or(color_override)
    }
    .unwrap_or_else(|| match &kind {
        LayerKind::Instrument { kind, .. } => kind.tint(),
        _ => [255, 255, 255],
    });
    Ok(SceneLayer {
        kind,
        x,
        y,
        w,
        h,
        align: l.align.unwrap_or(da),
        valign: l.valign.unwrap_or(dv),
        size,
        font: l.font,
        color,
        alpha,
        start_ms: l.start_ms,
        end_ms: l.end_ms,
        blink_ms: l.blink_ms,
        fade_in_ms: l.fade_in_ms,
        fade_out_ms: l.fade_out_ms,
        from,
        move_ms: l.move_ms,
        style,
    })
}

/// The scenes of a table, by [`SceneId`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneLibrary {
    pub(super) videos: super::video::Videos,
    scenes: Vec<Option<(String, Scene)>>,
    names: BTreeMap<String, SceneId>,
}

impl SceneLibrary {
    pub(super) fn video_files(&self) -> impl Iterator<Item = &str> {
        self.scenes.iter().flatten().flat_map(|(_, scene)| {
            scene.layers.iter().filter_map(|l| match &l.kind {
                LayerKind::Video(file) => Some(file.as_str()),
                _ => None,
            })
        })
    }

    /// An empty library.
    pub fn new() -> SceneLibrary {
        SceneLibrary::default()
    }

    /// The placeholder scenes, `SceneId(i)` = position in
    /// [`PLACEHOLDER_SCENES`].
    pub fn placeholders() -> SceneLibrary {
        let mut lib = SceneLibrary::new();
        for (i, (name, _)) in PLACEHOLDER_SCENES.iter().enumerate() {
            let scene = placeholder_scene(name).expect("listed placeholder");
            lib.insert(SceneId(i as u16), name, scene);
        }
        lib
    }

    /// Adds or replaces scene `id` named `name`. Names are unique: a scene
    /// that already has `name` under another id is removed (the name moves),
    /// so `get`, `name`, `id_of` and `len` always agree.
    pub fn insert(&mut self, id: SceneId, name: &str, scene: Scene) {
        let i = usize::from(id.0);
        if self.scenes.len() <= i {
            self.scenes.resize(i + 1, None);
        }
        if let Some((old, _)) = &self.scenes[i] {
            self.names.remove(old);
        }
        self.scenes[i] = Some((name.to_owned(), scene));
        if let Some(prev) = self.names.insert(name.to_owned(), id)
            && prev != id
        {
            self.scenes[usize::from(prev.0)] = None;
        }
    }

    /// Loads `table.toml`'s `[[scenes]]`: `SceneId(i)` is declaration index
    /// `i` (as `pin_assets` interns scene names). `read` returns a bundle
    /// file's bytes. A file that cannot be read falls back to the
    /// placeholder scene of the same id, if there is one (so the A.1 example
    /// table shows content before real scenes exist); a file that reads but
    /// does not parse is an error.
    pub fn load(
        defs: &[SceneDef],
        mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<SceneLibrary, SceneError> {
        if defs.len() > usize::from(u16::MAX) + 1 {
            return Err(SceneError::Invalid(format!("{} scenes", defs.len())));
        }
        let mut lib = SceneLibrary::new();
        for (i, def) in defs.iter().enumerate() {
            let scene = match read(&def.file) {
                Ok(bytes) => Scene::from_bytes(&bytes).map_err(|e| SceneError::InFile {
                    id: def.id.clone(),
                    file: def.file.clone(),
                    error: Box::new(e),
                })?,
                Err(reason) => placeholder_scene(&def.id).ok_or_else(|| SceneError::Read {
                    id: def.id.clone(),
                    file: def.file.clone(),
                    reason,
                })?,
            };
            if lib.id_of(&def.id).is_some() {
                return Err(SceneError::Invalid(format!(
                    "duplicate scene id {:?}",
                    def.id
                )));
            }
            lib.insert(SceneId(i as u16), &def.id, scene);
        }
        Ok(lib)
    }

    /// Scene `id`.
    pub fn get(&self, id: SceneId) -> Option<&Scene> {
        self.scenes
            .get(usize::from(id.0))
            .and_then(|s| s.as_ref())
            .map(|(_, s)| s)
    }

    /// Name of scene `id`.
    pub fn name(&self, id: SceneId) -> Option<&str> {
        self.scenes
            .get(usize::from(id.0))
            .and_then(|s| s.as_ref())
            .map(|(n, _)| n.as_str())
    }

    /// Id of the scene named `name`.
    pub fn id_of(&self, name: &str) -> Option<SceneId> {
        self.names.get(name).copied()
    }

    /// Number of scenes.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Whether the library is empty.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// Which scene is on the display, and since when.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ScenePlayer {
    current: Option<(SceneId, u64)>,
}

impl ScenePlayer {
    /// A player showing nothing (the score view).
    pub fn new() -> ScenePlayer {
        ScenePlayer::default()
    }

    /// Starts scene `id` at `now_ms` (restarts it if already showing).
    pub fn show(&mut self, id: SceneId, now_ms: u64) {
        self.current = Some((id, now_ms));
    }

    /// Applies the rules' `display_scenes` commands: the last one wins.
    pub fn apply_commands(&mut self, q: &HostCommandQueue, now_ms: u64) {
        if let Some(&id) = q.display_scenes.last() {
            self.show(id, now_ms);
        }
    }

    /// Back to the score view.
    pub fn clear(&mut self) {
        self.current = None;
    }

    /// The last scene shown and its start time.
    pub fn current(&self) -> Option<(SceneId, u64)> {
        self.current
    }

    /// The scene on the display at `now_ms` and the ms elapsed in it (wrapped
    /// for `repeat` scenes); `None` once a timed scene has ended, for unknown
    /// ids, and when nothing was shown.
    pub fn active<'a>(&self, lib: &'a SceneLibrary, now_ms: u64) -> Option<(&'a Scene, u64)> {
        let (id, start) = self.current?;
        let scene = lib.get(id)?;
        let mut elapsed = now_ms.saturating_sub(start);
        if scene.duration_ms > 0 {
            if scene.repeat {
                elapsed %= scene.duration_ms;
            } else if elapsed >= scene.duration_ms {
                return None;
            }
        }
        Some((scene, elapsed))
    }
}
