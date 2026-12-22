//! Technology-specific score cells. A score command starts the mechanism;
//! changing scenes or skipping a render never rewinds the wheels.
//!
//! Every period device has an optional style ([`InstrumentStyle`]) parsed
//! from the scene. An unset field keeps today's look exactly: the cell
//! parameters for a device with no customisation are the ones the shader
//! has always received, so it takes the unchanged constant path.
use super::{LcdItem, PersistValues, ScoreState, expand_text_with, quad::glyph_slot};

/// A period score device inside an LCD compositing surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Instrument {
    /// Brass pointer over a printed decade scale.
    Tally,
    /// Cylindrical number wheels, staggered by decade on a carry.
    Reels,
    /// Red seven-segment score display.
    SevenSegment,
    /// Fourteen-segment score or message display.
    Alphanumeric,
    /// Lamps behind printed values on the backglass, lit to spell the score.
    ScoreLamps,
}

impl Instrument {
    pub(super) fn tint(self) -> [u8; 3] {
        match self {
            Self::Tally | Self::Reels => [255, 239, 200],
            Self::SevenSegment => SegmentTechnology::LedRed.lit_color(),
            Self::Alphanumeric => SegmentTechnology::PlasmaOrange.lit_color(),
            Self::ScoreLamps => DEFAULT_LAMP_LIT,
        }
    }
}

/// Brightness of an unlit segment relative to a lit one in today's
/// red-LED and orange-plasma look.
pub const CLASSIC_GHOSTING: f32 = 0.065;
/// Halo multiplier of a lit segment in today's red-LED and orange-plasma
/// look.
pub const CLASSIC_GLOW: f32 = 0.35;
/// Default lit lamp colour of a `score_lamps` layer.
pub const DEFAULT_LAMP_LIT: [u8; 3] = [255, 214, 120];
/// Default unlit lamp colour of a `score_lamps` layer.
pub const DEFAULT_LAMP_UNLIT: [u8; 3] = [0x3a, 0x2c, 0x18];
/// Default printed-value colour of a `score_lamps` layer.
pub const DEFAULT_LAMP_PRINT: [u8; 3] = [0x10, 0x10, 0x10];
/// Default halo of lit score lamps.
pub const DEFAULT_LAMP_GLOW: f32 = 0.5;
/// Default lamp radius, fraction of the layer box height.
pub const DEFAULT_LAMP_RADIUS: f32 = 0.04;
/// Default roll time of one reel decade, ms.
pub const DEFAULT_ADVANCE_MS: u16 = 145;
/// Delay between neighbouring reel decades on a carry, ms.
pub const DECADE_STAGGER_MS: u64 = 22;
/// Most lamps in one `score_lamps` layer.
pub const MAX_SCORE_LAMPS: usize = 128;
/// Longest authored lamp label, characters.
pub const MAX_LAMP_LABEL_CHARS: usize = 12;
/// Highest decade a lamp can stand for (`m × 10^12`).
pub const MAX_LAMP_DECADE: u32 = 12;

/// Segment-display technology preset: lit colour, ghosting of unlit
/// segments and glow of lit ones.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SegmentTechnology {
    /// Red LED: `#ff270e`, ghosting 0.065, glow 0.35.
    LedRed,
    /// Orange gas plasma: `#ff9a27`, ghosting 0.065, glow 0.35.
    PlasmaOrange,
    /// Blue-green vacuum fluorescent: `#5fffd7`, ghosting 0.12, glow 0.55.
    VfdBlueGreen,
    /// Green vacuum fluorescent: `#7dff5a`, ghosting 0.12, glow 0.55.
    VfdGreen,
}

impl SegmentTechnology {
    /// Every preset, in documentation order.
    pub const ALL: [SegmentTechnology; 4] = [
        Self::LedRed,
        Self::PlasmaOrange,
        Self::VfdBlueGreen,
        Self::VfdGreen,
    ];

    /// The scene-file name (`led_red`, `plasma_orange`, `vfd_blue_green`,
    /// `vfd_green`).
    pub fn name(self) -> &'static str {
        match self {
            Self::LedRed => "led_red",
            Self::PlasmaOrange => "plasma_orange",
            Self::VfdBlueGreen => "vfd_blue_green",
            Self::VfdGreen => "vfd_green",
        }
    }

    /// The preset named `name` in a scene file.
    pub fn from_name(name: &str) -> Option<SegmentTechnology> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    /// Lit segment colour, display encoded.
    pub fn lit_color(self) -> [u8; 3] {
        match self {
            Self::LedRed => [0xff, 0x27, 0x0e],
            Self::PlasmaOrange => [0xff, 0x9a, 0x27],
            Self::VfdBlueGreen => [0x5f, 0xff, 0xd7],
            Self::VfdGreen => [0x7d, 0xff, 0x5a],
        }
    }

    /// Unlit-segment brightness relative to a lit segment.
    pub fn ghosting(self) -> f32 {
        match self {
            Self::LedRed | Self::PlasmaOrange => CLASSIC_GHOSTING,
            Self::VfdBlueGreen | Self::VfdGreen => 0.12,
        }
    }

    /// Halo multiplier of a lit segment.
    pub fn glow(self) -> f32 {
        match self {
            Self::LedRed | Self::PlasmaOrange => CLASSIC_GLOW,
            Self::VfdBlueGreen | Self::VfdGreen => 0.55,
        }
    }

    /// The default preset of a segment device (`led_red` for seven-segment,
    /// `plasma_orange` otherwise).
    pub fn default_for(kind: Instrument) -> SegmentTechnology {
        if kind == Instrument::SevenSegment {
            Self::LedRed
        } else {
            Self::PlasmaOrange
        }
    }
}

/// Numeral font of score reels.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReelFont {
    /// Today's vector numerals from the 5×7 glyph set (`"5x7"`).
    #[default]
    Vector5x7,
    /// Numerals drawn from the 8×16 bitmap font (`"8x16"`): the bundle's
    /// `font_dmd_8x16` sheet when the LCD has one, else the kit font.
    Bitmap8x16,
}

/// Printed text of one score lamp: printable ASCII, at most 20 bytes (an
/// authored label is limited to [`MAX_LAMP_LABEL_CHARS`]; a generated
/// value label such as `9,000,000,000,000` is longer).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LampLabel {
    bytes: [u8; 20],
    len: u8,
}

impl LampLabel {
    /// `text` as a label, or `None` unless it is 1..=20 printable ASCII
    /// characters.
    pub fn new(text: &str) -> Option<LampLabel> {
        let b = text.as_bytes();
        if b.is_empty() || b.len() > 20 || !b.iter().all(|c| (0x20..=0x7e).contains(c)) {
            return None;
        }
        let mut bytes = [0u8; 20];
        bytes[..b.len()].copy_from_slice(b);
        Some(LampLabel {
            bytes,
            len: b.len() as u8,
        })
    }

    /// The default label of a lamp worth `value`: the value with comma
    /// grouping (`100,000`).
    pub fn for_value(value: u64) -> LampLabel {
        let digits = value.to_string();
        let mut text = String::with_capacity(20);
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                text.push(',');
            }
            text.push(ch);
        }
        // u64::MAX has 20 digits; lamp values stop at 9e12 (17 with commas).
        LampLabel::new(&text).unwrap_or(LampLabel {
            bytes: [b'?'; 20],
            len: 1,
        })
    }

    /// The label text.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

/// One lamp of a `score_lamps` layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScoreLamp {
    /// Centre x, fraction of the layer box width.
    pub x: f32,
    /// Centre y, fraction of the layer box height.
    pub y: f32,
    /// The value this lamp stands for, `m × 10^k` (`m` 1..=9, `k` 0..=12).
    pub value: u64,
    /// Radius, fraction of the layer box height.
    pub radius: f32,
    /// Printed text on the lamp.
    pub label: LampLabel,
}

impl ScoreLamp {
    /// `(m, k)` of a lamp value `m × 10^k` (`m` 1..=9, `k` 0..=12), or
    /// `None` for any other value.
    pub fn decade_of(value: u64) -> Option<(u8, u32)> {
        if value == 0 {
            return None;
        }
        let (mut m, mut k) = (value, 0u32);
        while m % 10 == 0 {
            m /= 10;
            k += 1;
        }
        (m <= 9 && k <= MAX_LAMP_DECADE).then_some((m as u8, k))
    }

    /// Whether the lamp is lit for `score`: the decimal digit of
    /// `max(0, score)` at the lamp's decade equals its multiplier. Higher
    /// decades without a lamp are ignored (the panel rolls over).
    pub fn is_lit(&self, score: i64) -> bool {
        let Some((m, k)) = Self::decade_of(self.value) else {
            return false;
        };
        let s = score.max(0) as u64;
        (s / 10u64.pow(k)) % 10 == u64::from(m)
    }
}

/// The customisation of one period score device (see the authoring guide's
/// "Score devices"). [`Default`] is today's look; fields that do not belong
/// to the layer's kind keep their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct InstrumentStyle {
    /// Tally: printed scale and numeral ink; score lamps: printed value
    /// colour (resolved, default `#101010`). `None` = today's ink.
    pub print_color: Option<[u8; 3]>,
    /// Tally pointer colour; `None` = today's pointer.
    pub pointer_color: Option<[u8; 3]>,
    /// Tally values per scale division: 1, 2 or 5 (10, 5 or 2 tick marks).
    pub values_per_division: u8,
    /// Reel number colour; `None` = today's ink.
    pub number_color: Option<[u8; 3]>,
    /// Reel window bezel colour; `None` = today's rim.
    pub bezel_color: Option<[u8; 3]>,
    /// Reel numeral font.
    pub number_font: ReelFont,
    /// Time one reel decade takes to roll, ms (40..=1000).
    pub advance_ms: u16,
    /// Segment technology preset (segment devices only).
    pub technology: Option<SegmentTechnology>,
    /// Unlit-segment brightness relative to a lit segment (0..=0.5).
    pub ghosting: f32,
    /// Segment halo multiplier, or the halo of lit score lamps (0..=1).
    pub glow: f32,
    /// Segment comma every `n` digits (0 = off, else 2..=6).
    pub comma_every: u8,
    /// Segment period after digit `n` from the right (0 = off).
    pub period_after: u8,
    /// Unlit lamp colour.
    pub unlit_color: [u8; 3],
    /// The lamps of a `score_lamps` layer, in declaration order.
    pub lamps: Vec<ScoreLamp>,
}

impl Default for InstrumentStyle {
    fn default() -> Self {
        InstrumentStyle {
            print_color: None,
            pointer_color: None,
            values_per_division: 1,
            number_color: None,
            bezel_color: None,
            number_font: ReelFont::Vector5x7,
            advance_ms: DEFAULT_ADVANCE_MS,
            technology: None,
            ghosting: CLASSIC_GHOSTING,
            glow: CLASSIC_GLOW,
            comma_every: 0,
            period_after: 0,
            unlit_color: DEFAULT_LAMP_UNLIT,
            lamps: Vec::new(),
        }
    }
}

/// Per-cell look carried with an [`InstrumentCell`] to the renderer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CellStyle {
    /// Tally dial or score reel.
    Mechanical {
        /// Printed ink (tally scale, reel numbers); `None` = today's ink.
        ink: Option<[u8; 3]>,
        /// Tally pointer or reel bezel; `None` = today's colour.
        accent: Option<[u8; 3]>,
        /// Tally values per division (1, 2 or 5).
        values_per_division: u8,
        /// Reel numeral font.
        font: ReelFont,
    },
    /// Seven-segment or alphanumeric character.
    Segments {
        /// Unlit-segment brightness.
        ghosting: f32,
        /// Lit-segment halo.
        glow: f32,
        /// Whether the cell has comma and period dot segments.
        dots: bool,
    },
    /// One score lamp.
    Lamp {
        /// Unlit colour.
        unlit: [u8; 3],
        /// Printed-label colour.
        print: [u8; 3],
        /// Halo of the lit lamp.
        glow: f32,
        /// Printed label.
        label: LampLabel,
    },
}

impl CellStyle {
    const CLASSIC_MECHANICAL: CellStyle = CellStyle::Mechanical {
        ink: None,
        accent: None,
        values_per_division: 1,
        font: ReelFont::Vector5x7,
    };
}

/// One independently driven decade, LED or alphanumeric character, or one
/// score lamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstrumentCell {
    /// Physical technology to simulate.
    pub kind: Instrument,
    /// Number glyph for mechanical devices, segment mask for segment
    /// devices (bit 14 period dot, bit 15 comma), 1 lit / 0 unlit for a
    /// score lamp.
    pub value: u16,
    /// Previous mechanical digit.
    pub previous: u8,
    /// Fraction of a mechanical advance, 1 while stationary.
    pub phase: f32,
    /// The device's customisation.
    pub style: CellStyle,
}

/// Segment mask bit of the period dot.
pub const PERIOD_BIT: u16 = 0x4000;
/// Segment mask bit of the comma.
pub const COMMA_BIT: u16 = 0x8000;

/// Texels (RGB, alpha 255) of a customised cell's style texture.
pub(super) const STYLE_TEXELS: usize = 5;

/// `value` in `0..=max` as a 16-bit fraction `(hi, lo)`.
fn unorm16(value: f32, max: f32) -> [u8; 2] {
    let q = ((value / max).clamp(0.0, 1.0) * 65535.0).round() as u16;
    q.to_be_bytes()
}

impl InstrumentCell {
    /// The style texture of a customised tally, reel or segment cell
    /// ([`STYLE_TEXELS`] RGBA texels, alpha 255), or `None` for today's
    /// look (the shader then takes its unchanged constant path).
    ///
    /// Texels: 0 ink RGB; 1 pointer or bezel RGB; 2 flags (bit 0 ink set,
    /// bit 1 accent set, bit 2 8×16 numerals, bit 3 dot segments), tick
    /// count, 0; 3 ghosting / 0.5 as 16 bits, 0; 4 glow as 16 bits, 0.
    pub(super) fn style_texels(self) -> Option<[u8; STYLE_TEXELS * 4]> {
        let mut t = [0u8; STYLE_TEXELS * 4];
        for px in t.chunks_exact_mut(4) {
            px[3] = 255;
        }
        match (self.kind, self.style) {
            (Instrument::Tally | Instrument::Reels, style)
                if style == CellStyle::CLASSIC_MECHANICAL =>
            {
                None
            }
            (
                Instrument::Tally | Instrument::Reels,
                CellStyle::Mechanical {
                    ink,
                    accent,
                    values_per_division,
                    font,
                },
            ) => {
                t[..3].copy_from_slice(&ink.unwrap_or_default());
                t[4..7].copy_from_slice(&accent.unwrap_or_default());
                t[8] = u8::from(ink.is_some())
                    | u8::from(accent.is_some()) << 1
                    | u8::from(font == ReelFont::Bitmap8x16) << 2;
                t[9] = 10 / values_per_division.clamp(1, 10);
                Some(t)
            }
            (
                Instrument::SevenSegment | Instrument::Alphanumeric,
                CellStyle::Segments {
                    ghosting,
                    glow,
                    dots,
                },
            ) if dots || ghosting != CLASSIC_GHOSTING || glow != CLASSIC_GLOW => {
                t[8] = u8::from(dots) << 3;
                t[9] = 10;
                t[12..14].copy_from_slice(&unorm16(ghosting, 0.5));
                t[16..18].copy_from_slice(&unorm16(glow, 1.0));
                Some(t)
            }
            _ => None,
        }
    }

    /// Quad parameters. Without customisation (`styled` false) these are
    /// exactly today's values; a customised cell adds 16 to the mode and
    /// the shader reads its look from the cell's style texture
    /// ([`style_texels`](Self::style_texels)).
    pub(super) fn params(self, height: f32, styled: bool) -> [f32; 4] {
        let flag = if styled { 16.0 } else { 0.0 };
        match self.kind {
            Instrument::ScoreLamps => {
                let glow = match self.style {
                    CellStyle::Lamp { glow, .. } if self.value != 0 => glow,
                    _ => 0.0,
                };
                [8.0, glow, height * 0.25, 0.0]
            }
            Instrument::Reels => [
                4.0 + flag,
                self.previous as f32 + glyph_slot('0') as f32,
                self.value as f32 + glyph_slot('0') as f32,
                self.phase,
            ],
            Instrument::Tally => [
                5.0 + flag,
                self.previous as f32,
                self.value as f32,
                self.phase,
            ],
            Instrument::SevenSegment | Instrument::Alphanumeric => [
                if self.kind == Instrument::SevenSegment {
                    6.0
                } else {
                    7.0
                } + flag,
                self.value as f32,
                height,
                0.0,
            ],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Advance {
    pub before: i64,
    pub after: i64,
    pub tick: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Readout<'a> {
    pub scores: &'a ScoreState,
    pub persist: &'a PersistValues,
    pub advance: Option<(i64, u64)>,
}

// Bit order: ABCDEF, left/right centre, upper-left diagonal, top centre,
// upper-right diagonal, lower-right diagonal, bottom centre, lower-left
// diagonal. Digits use both centre halves, exactly seven logical drives.
const DIGITS: [u16; 10] = [0x3f, 0x06, 0xdb, 0xcf, 0xe6, 0xed, 0xfd, 0x07, 0xff, 0xef];
const LETTERS: [u16; 26] = [
    0xf7, 0x128f, 0x39, 0x120f, 0xf9, 0xf1, 0xbd, 0xf6, 0x1209, 0x1e, 0xc70, 0x38, 0x536, 0x936,
    0x3f, 0xf3, 0x83f, 0x8f3, 0xed, 0x1201, 0x3e, 0x2430, 0x2836, 0x2d00, 0x1500, 0x2409,
];
fn segments(ch: char) -> u16 {
    let c = ch.to_ascii_uppercase();
    match c {
        '0'..='9' => DIGITS[c as usize - '0' as usize],
        'A'..='Z' => LETTERS[c as usize - 'A' as usize],
        '-' => 0xc0,
        '+' => 0x12c0,
        '/' => 0x2400,
        '_' => 8,
        '=' => 0xc8,
        '!' => 0x1200,
        _ => 0,
    }
}

pub(super) fn numeric_key(text: &str) -> Option<&str> {
    text.strip_prefix("{persist:")?
        .strip_suffix('}')
        .filter(|s| !s.is_empty() && !s.contains(['{', '}']))
}

/// The score a numeric device shows: the named persist value for
/// `{persist:key}` text, else the current player's score.
fn source_score<'t>(text: Option<&'t str>, read: Readout<'_>) -> (Option<&'t str>, i64) {
    let key = text.and_then(numeric_key);
    let score = key.map_or_else(
        || read.scores.current_score(),
        |k| read.persist.get(k).unwrap_or(0),
    );
    (key, score)
}

/// Reel advance of one decade: `smoothstep(clamp((age - 22·decade) /
/// advance_ms, 0, 1))`.
pub(super) fn reel_phase(age: u64, decade: usize, advance_ms: u16) -> f32 {
    let advance = u64::from(advance_ms.max(1));
    let delay = DECADE_STAGGER_MS.saturating_mul(decade as u64);
    let t = age.saturating_sub(delay).min(advance) as f32 / advance as f32;
    t * t * (3.0 - 2.0 * t)
}

fn cells(
    kind: Instrument,
    digits: u8,
    text: Option<&str>,
    style: &InstrumentStyle,
    read: Readout<'_>,
) -> Vec<InstrumentCell> {
    let n = usize::from(digits);
    let mechanical = matches!(kind, Instrument::Reels | Instrument::Tally);
    let (key, score) = source_score(text, read);
    let mut current = if mechanical {
        score.max(0) as u64
    } else {
        score.unsigned_abs()
    };
    let (before, age) = read
        .advance
        .filter(|_| key.is_none())
        .unwrap_or((score, u64::MAX));
    let mut previous = before.max(0) as u64;
    let mut output = Vec::with_capacity(n);
    let cell_style = if mechanical {
        let tally = kind == Instrument::Tally;
        CellStyle::Mechanical {
            ink: if tally {
                style.print_color
            } else {
                style.number_color
            },
            accent: if tally {
                style.pointer_color
            } else {
                style.bezel_color
            },
            values_per_division: if tally { style.values_per_division } else { 1 },
            font: if tally {
                ReelFont::Vector5x7
            } else {
                style.number_font
            },
        }
    } else {
        CellStyle::Segments {
            ghosting: style.ghosting,
            glow: style.glow,
            dots: false,
        }
    };
    if let Some(text) = text.filter(|s| *s != "{score}" && key.is_none()) {
        let expanded = expand_text_with(text, read.scores, read.persist);
        // This hardware has no thousands-separator cell. Keep numeric
        // columns together and centre labels within the available glass.
        let count = expanded.chars().filter(|&c| c != ',').count();
        let mut chars = std::iter::repeat_n(' ', n.saturating_sub(count) / 2)
            .chain(expanded.chars().filter(|&c| c != ','));
        for _ in 0..n {
            output.push(InstrumentCell {
                kind,
                value: chars.next().map_or(0, segments),
                previous: 0,
                phase: 1.0,
                style: cell_style,
            });
        }
        return output;
    }
    // Comma and period dots belong to numeric readouts only.
    let (comma, period) = (
        usize::from(style.comma_every),
        usize::from(style.period_after),
    );
    let style_numeric = match cell_style {
        CellStyle::Segments { ghosting, glow, .. } => CellStyle::Segments {
            ghosting,
            glow,
            dots: comma > 0 || period > 0,
        },
        other => other,
    };
    let advance_ms = if kind == Instrument::Reels {
        style.advance_ms
    } else {
        DEFAULT_ADVANCE_MS
    };
    let mut sign = score < 0;
    for i in 0..n {
        let a = (previous % 10) as u8;
        let b = (current % 10) as u8;
        let mut cell = InstrumentCell {
            kind,
            value: 0,
            previous: 0,
            phase: 1.0,
            style: style_numeric,
        };
        if mechanical {
            if a != b {
                cell.phase = reel_phase(age, i, advance_ms);
            }
            cell.previous = if cell.phase == 1.0 { b } else { a };
            cell.value = u16::from(b);
        } else if current != 0 || i == 0 || (period > 0 && i <= period) {
            cell.value = DIGITS[b as usize];
            if comma > 0 && i > 0 && i.is_multiple_of(comma) {
                cell.value |= COMMA_BIT;
            }
            if period > 0 && i == period {
                cell.value |= PERIOD_BIT;
            }
        } else if sign {
            cell.value = segments('-');
            sign = false;
        }
        output.push(cell);
        current /= 10;
        previous /= 10;
    }
    output.reverse();
    output
}

/// One item per lamp, in declaration order: `value` 1 when lit, else 0.
/// `rect` is the lamp's glow square (twice the radius on each side).
fn draw_lamps(
    items: &mut Vec<LcdItem>,
    text: Option<&str>,
    style: &InstrumentStyle,
    read: Readout<'_>,
    rect: [f32; 4],
    color: [u8; 4],
) {
    let [x, y, right, bottom] = rect;
    let (w, h) = (right - x, bottom - y);
    let (_, score) = source_score(text, read);
    let print = style.print_color.unwrap_or(DEFAULT_LAMP_PRINT);
    for lamp in &style.lamps {
        let (cx, cy, r) = (x + lamp.x * w, y + lamp.y * h, lamp.radius * h);
        items.push(LcdItem::Instrument {
            cell: InstrumentCell {
                kind: Instrument::ScoreLamps,
                value: u16::from(lamp.is_lit(score)),
                previous: 0,
                phase: 1.0,
                style: CellStyle::Lamp {
                    unlit: style.unlit_color,
                    print,
                    glow: style.glow,
                    label: lamp.label,
                },
            },
            rect: [cx - 2.0 * r, cy - 2.0 * r, cx + 2.0 * r, cy + 2.0 * r],
            color,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_cells(
    items: &mut Vec<LcdItem>,
    kind: Instrument,
    digits: u8,
    text: Option<&str>,
    style: &InstrumentStyle,
    read: Readout<'_>,
    rect: [f32; 4],
    color: [u8; 4],
) {
    if kind == Instrument::ScoreLamps {
        return draw_lamps(items, text, style, read, rect, color);
    }
    let [x, y, right, bottom] = rect;
    let pitch = (right - x) / f32::from(digits);
    if pitch <= 0.0 || bottom <= y {
        return;
    }
    for (i, cell) in cells(kind, digits, text, style, read)
        .into_iter()
        .enumerate()
    {
        let left = x + pitch * i as f32;
        items.push(LcdItem::Instrument {
            cell,
            rect: [left, y, left + pitch, bottom],
            color,
        });
    }
}

#[cfg(test)]
mod tests;
