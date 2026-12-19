//! Samples of each table's print look, drawn by the same code as the kit:
//! for comparing tables with one another and for checking that labels stay
//! legible.

use super::glyphs::{Skeleton, glyph};
use super::{Hand, Look, pen};
use crate::TableMeta;
use crate::art::poster::{Print, border_specimen, translite};
use crate::art::{ColorType, Image};
use pin_core::schema::Theme;

/// One layer of the translite of `theme`'s print with its wordmark
/// spelling `text` in `look`, 512 x 384: the base picture (`Rgb`), the logo
/// (`Rgba`) or the logo mask (`Gray`, ink 255). The wordmark sits in the
/// top 104 rows. `None` when the theme's motif has no print.
pub fn title(
    meta: &TableMeta,
    theme: &Theme,
    look: Look,
    text: &str,
    layer: ColorType,
) -> Option<Image> {
    let print = Print::for_motif(&theme.motif)?;
    Some(translite(print, meta, text, layer, look))
}

/// The translite border of `theme`'s print in `look`, alone on a plain
/// ground of the palette's lightest ink (RGB, 512 x 384).
pub fn border(meta: &TableMeta, theme: &Theme, look: Look) -> Option<Image> {
    let print = Print::for_motif(&theme.motif)?;
    Some(border_specimen(print, meta, look))
}

/// One insert label as an illustrated playfield prints it at 4 pixels per
/// millimetre: `text` under a round insert lit in `stroke`, on black.
pub fn label(meta: &TableMeta, look: Look, text: &str, stroke: [u8; 3]) -> Image {
    crate::art::layout::label_specimen(meta, look, text, stroke)
}

/// The stroke proportions of a hand, as fractions of its cap height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strokes {
    /// Width of a full stroke (the nib's broad side).
    pub stroke: f64,
    /// Width of the thinnest line the hand draws: the thin side of a
    /// broad nib, or one line of an inline or tube letter.
    pub hairline: f64,
    /// Height of the lower-case `x` (1 when the hand only has capitals).
    pub x_height: f64,
}

/// The stroke proportions of `hand`.
pub fn strokes(hand: Hand) -> Strokes {
    // Half weight in tenths of the cap height: a full stroke is twice it.
    let r = pen::weight(hand) / 10.0;
    let thin = match hand {
        Hand::Tuscan => 2.0 * 0.32 * r,
        Hand::Brush => 2.0 * 0.38 * r,
        Hand::Condensed => 2.0 * 0.8 * r,
        // The ripple swells and thins the nib by 38 %.
        Hand::Ripple => 2.0 * 0.62 * r,
        // The outer of three lines, between the stroke and the cut.
        Hand::Inline => (1.0 - 0.64) * r,
        // The tube wall around the bore.
        Hand::Neon => (1.0 - 0.42) * r,
        _ => 2.0 * r,
    };
    // The square alphabet draws lower case as capitals.
    let x_height = match pen::spec(hand).skeleton {
        Skeleton::Square => 1.0,
        Skeleton::Round => glyph(Skeleton::Round, 'x').map_or(1.0, |g| {
            let top = g
                .paths
                .iter()
                .flatten()
                .map(|p| p[1])
                .fold(10.0, pin_core::fmath::min_f64);
            (10.0 - top) / 10.0
        }),
    };
    Strokes {
        stroke: 2.0 * r,
        hairline: thin,
        x_height,
    }
}

/// Characters of `text` that `hand` cannot draw once its case rule is
/// applied (`title` picks the title rule), in order; spaces always draw.
pub fn missing(hand: Hand, text: &str, title: bool) -> Vec<char> {
    hand.cased(text, title)
        .chars()
        .filter(|&c| !hand.draws(c))
        .collect()
}

/// Text ink and the backing it is printed on, for a label of `house` under
/// an insert lit in `stroke`.
pub fn label_inks(house: Hand, stroke: [u8; 3]) -> ([u8; 3], [u8; 3]) {
    super::tags::text_colours(house, super::trim::off_lamp(stroke))
}
