//! `[graphics.trails]` sub-section of `config.toml`: the ball trail settings
//! (#534 KP-237).
//!
//! ```toml
//! [graphics.trails]
//! enabled = true
//! length_ms = 400     # 50..=1000 ms of history
//! opacity = 0.75      # 0..=1
//! color = "ball"      # "ball" (the ball's tint) or "#RRGGBB"
//! fade = 1            # 0..=1
//! ```
//!
//! Global only (no per-table override). Presentation only: no setting here
//! changes the simulation or a replay. A fully default sub-section (and no
//! preserved unknown key) is not written. An out-of-range or wrongly typed
//! value resets that value to its default with one
//! [`ConfigWarning::InvalidValue`] naming `graphics.trails.<key>`; an
//! unknown key is preserved in [`TrailsConfig::extra`], written back and
//! warned as `graphics.trails.<key>`.

use super::*;
use pin_render::trails::{TrailColor, TrailParams};

/// Shortest trail length, ms ([`pin_render::trails::MIN_LENGTH_MS`]).
pub const TRAIL_LENGTH_MIN_MS: u32 = pin_render::trails::MIN_LENGTH_MS;
/// Longest trail length, ms ([`pin_render::trails::MAX_LENGTH_MS`]).
pub const TRAIL_LENGTH_MAX_MS: u32 = pin_render::trails::MAX_LENGTH_MS;
/// Default trail length, ms ([`pin_render::trails::DEFAULT_LENGTH_MS`]).
pub const TRAIL_LENGTH_DEFAULT_MS: u32 = pin_render::trails::DEFAULT_LENGTH_MS;

/// Known keys of `[graphics.trails]`.
pub(super) const KEYS: &[&str] = &["enabled", "length_ms", "opacity", "color", "fade"];

/// The trail colour setting: `"ball"` or `"#RRGGBB"` in `config.toml`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TrailsColor {
    /// The ball's own tint.
    Ball,
    /// A chosen sRGB colour (`#RRGGBB`), mapped to the renderer's 0..=1
    /// channels by `v / 255` ([`TrailsConfig::to_params`]).
    Custom([u8; 3]),
}

impl TrailsColor {
    /// The `config.toml` text: `"ball"` or `"#RRGGBB"` (upper-case hex).
    #[must_use]
    pub fn to_config_string(self) -> String {
        match self {
            TrailsColor::Ball => "ball".to_owned(),
            TrailsColor::Custom([r, g, b]) => format!("#{r:02X}{g:02X}{b:02X}"),
        }
    }

    /// Parses `"ball"` or `"#RRGGBB"` (hex digits in either case); anything
    /// else (`"#FFF"`, `"red"`, `"#GGGGGG"`) is `None`. Never panics.
    #[must_use]
    pub fn parse(text: &str) -> Option<TrailsColor> {
        if text == "ball" {
            return Some(TrailsColor::Ball);
        }
        let b = text.as_bytes();
        if b.len() != 7 || b[0] != b'#' || !b[1..].iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        // All ASCII from here: byte slicing is on char boundaries.
        let byte = |i: usize| u8::from_str_radix(&text[i..i + 2], 16).ok();
        Some(TrailsColor::Custom([byte(1)?, byte(3)?, byte(5)?]))
    }
}

impl Serialize for TrailsColor {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_config_string())
    }
}

impl<'de> Deserialize<'de> for TrailsColor {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        TrailsColor::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "{:?} is not \"ball\" or \"#RRGGBB\"",
                text.chars().take(32).collect::<String>()
            ))
        })
    }
}

/// The ball trail settings (`[graphics.trails]`).
///
/// Equality compares the settings and the preserved [`extra`](Self::extra)
/// keys, a NaN float among the latter equal to a NaN (a preserved
/// `zzz = nan` is the same config after a save and a load, so equality is
/// reflexive and the menu's change detection is not fooled by it).
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct TrailsConfig {
    /// Trails drawn at all (default `false`).
    pub enabled: bool,
    /// History shown, ms ([`TRAIL_LENGTH_MIN_MS`]..=[`TRAIL_LENGTH_MAX_MS`],
    /// default [`TRAIL_LENGTH_DEFAULT_MS`]).
    pub length_ms: u32,
    /// Alpha at the ball, 0..=1 (default 0.6).
    pub opacity: f32,
    /// Ball tint or a chosen colour (default [`TrailsColor::Ball`]).
    pub color: TrailsColor,
    /// Alpha (fully) and width (by half) drop to the oldest point, 0..=1
    /// (default 1).
    pub fade: f32,
    /// Keys of `[graphics.trails]` this build does not know, preserved and
    /// written back. Not a serde field: filled when the file is loaded.
    #[serde(skip)]
    pub extra: toml::Table,
}

impl PartialEq for TrailsConfig {
    fn eq(&self, other: &Self) -> bool {
        self.enabled == other.enabled
            && self.length_ms == other.length_ms
            && self.opacity == other.opacity
            && self.color == other.color
            && self.fade == other.fade
            && tables_eq(&self.extra, &other.extra)
    }
}

/// TOML table equality with NaN equal to NaN (the same keys, whatever
/// their order).
fn tables_eq(a: &toml::Table, b: &toml::Table) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, va)| b.get(k).is_some_and(|vb| values_eq(va, vb)))
}

/// TOML value equality with NaN equal to NaN.
fn values_eq(a: &toml::Value, b: &toml::Value) -> bool {
    use toml::Value as V;
    match (a, b) {
        (V::Float(x), V::Float(y)) => x == y || (x.is_nan() && y.is_nan()),
        (V::Array(x), V::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| values_eq(p, q))
        }
        (V::Table(x), V::Table(y)) => tables_eq(x, y),
        _ => a == b,
    }
}

impl Default for TrailsConfig {
    fn default() -> Self {
        let p = TrailParams::default();
        TrailsConfig {
            enabled: p.enabled,
            length_ms: p.length_ms,
            opacity: p.opacity,
            color: TrailsColor::Ball,
            fade: p.fade,
            extra: toml::Table::new(),
        }
    }
}

impl TrailsConfig {
    /// Whether every setting is at its default (the preserved
    /// [`extra`](Self::extra) keys are not looked at): such a sub-section
    /// writes no setting.
    #[must_use]
    pub fn values_are_default(&self) -> bool {
        let d = TrailsConfig::default();
        self.enabled == d.enabled
            && self.length_ms == d.length_ms
            && self.opacity.to_bits() == d.opacity.to_bits()
            && self.color == d.color
            && self.fade.to_bits() == d.fade.to_bits()
    }

    /// Whether nothing would be written: every setting at its default
    /// ([`values_are_default`](Self::values_are_default)) and no preserved
    /// unknown key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values_are_default() && self.extra.is_empty()
    }

    /// The renderer's parameters ([`TrailParams::sanitized`]): a custom
    /// colour's sRGB bytes become linear 0..=1 floats by `v / 255` (no
    /// gamma).
    #[must_use]
    pub fn to_params(&self) -> TrailParams {
        TrailParams {
            enabled: self.enabled,
            length_ms: self.length_ms,
            opacity: self.opacity,
            color: match self.color {
                TrailsColor::Ball => TrailColor::BallTint,
                TrailsColor::Custom(c) => TrailColor::Fixed(c.map(|v| f32::from(v) / 255.0)),
            },
            fade: self.fade,
        }
        .sanitized()
    }

    /// Resets out-of-range values to their defaults, one
    /// [`ConfigWarning::InvalidValue`] each (`graphics.trails.<key>`).
    pub(super) fn sanitize(&mut self, w: &mut Vec<ConfigWarning>) {
        let d = TrailsConfig::default();
        if !(TRAIL_LENGTH_MIN_MS..=TRAIL_LENGTH_MAX_MS).contains(&self.length_ms) {
            bad(
                w,
                "graphics.trails.length_ms",
                format!(
                    "{} ms is outside {TRAIL_LENGTH_MIN_MS}..={TRAIL_LENGTH_MAX_MS}",
                    self.length_ms
                ),
            );
            self.length_ms = d.length_ms;
        }
        for (key, v, default) in [
            ("graphics.trails.opacity", &mut self.opacity, d.opacity),
            ("graphics.trails.fade", &mut self.fade, d.fade),
        ] {
            if !(v.is_finite() && (0.0..=1.0).contains(&*v)) {
                bad(w, key, format!("{v} is outside 0..=1"));
                *v = default;
            }
        }
    }
}

/// Moves the unknown `[graphics.trails]` keys that the generic loader
/// stored under `trails` in [`GraphicsConfig::extra`] into
/// [`TrailsConfig::extra`].
pub(super) fn adopt_extra(g: &mut GraphicsConfig) {
    if let Some(toml::Value::Table(t)) = g.extra.remove("trails") {
        g.trails.extra = t;
    }
}

/// Written as the five settings followed by the preserved unknown keys
/// ([`TrailsConfig::extra`], those not clashing with a setting).
impl Serialize for TrailsConfig {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("enabled", &self.enabled)?;
        m.serialize_entry("length_ms", &self.length_ms)?;
        m.serialize_entry("opacity", &self.opacity)?;
        m.serialize_entry("color", &self.color)?;
        m.serialize_entry("fade", &self.fade)?;
        for (k, v) in &self.extra {
            if !KEYS.contains(&k.as_str()) {
                m.serialize_entry(k, v)?;
            }
        }
        m.end()
    }
}
