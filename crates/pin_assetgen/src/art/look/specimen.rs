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

/// The stroke proportions of `hand` in its small-text form, the form
/// insert labels and card copy print in.
pub fn strokes(hand: Hand) -> Strokes {
    // Half weight in tenths of the cap height: a full stroke is twice it.
    let r = pen::weight_of(hand, true) / 10.0;
    let thin = match hand {
        Hand::Tuscan => 2.0 * 0.32 * r,
        Hand::Brush => 2.0 * 0.38 * r,
        Hand::Condensed => 2.0 * 0.8 * r,
        // The ripple swells and thins the nib by 20 % in small text.
        Hand::Ripple => 2.0 * 0.8 * r,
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

/// How the glyphs of one line of lettering sit, in target pixels: the
/// clear gap between the ink of each pair of neighbouring glyphs (inside a
/// word, and across a word space) and the ink width of each glyph.
#[derive(Clone, Debug, PartialEq)]
pub struct Spacing {
    /// Cap height.
    pub cap: f64,
    /// Clear gaps between neighbours inside a word; negative when their
    /// ink overlaps. Pairs with no row in common are left out.
    pub letter: Vec<f64>,
    /// Clear gaps across word spaces.
    pub word: Vec<f64>,
    /// Ink width of every glyph.
    pub widths: Vec<f64>,
}

/// Coverage that counts as ink when measuring spacing: a quarter, so
/// anti-aliased edges that already touch count as touching.
const INK: u8 = 64;

/// Per row: the leftmost and rightmost inked column of `m`.
fn row_spans(m: &pen::Mask) -> Vec<Option<(i64, i64)>> {
    (0..i64::from(m.h))
        .map(|y| {
            let mut span = None;
            for x in 0..i64::from(m.w) {
                if m.at(x, y) >= INK {
                    span = Some(span.map_or((x, x), |(a, _): (i64, i64)| (a, x)));
                }
            }
            span
        })
        .collect()
}

/// The spacing of `l` as drawn.
pub fn spacing(l: &pen::Lettering) -> Spacing {
    let (masks, _) = pen::glyph_inks(l);
    let spans: Vec<_> = masks.iter().map(row_spans).collect();
    let mut out = Spacing {
        cap: l.shape.cap,
        letter: Vec::new(),
        word: Vec::new(),
        widths: Vec::new(),
    };
    for s in &spans {
        let lo = s.iter().flatten().map(|p| p.0).min();
        let hi = s.iter().flatten().map(|p| p.1).max();
        if let (Some(lo), Some(hi)) = (lo, hi) {
            out.widths.push((hi - lo + 1) as f64);
        }
    }
    for i in 1..spans.len() {
        let gap = spans[i - 1]
            .iter()
            .zip(&spans[i])
            .filter_map(|(a, b)| Some(b.as_ref()?.0 - a.as_ref()?.1 - 1))
            .min();
        if let Some(g) = gap {
            if l.shape.space_before.get(i) == Some(&true) {
                out.word.push(g as f64);
            } else {
                out.letter.push(g as f64);
            }
        }
    }
    out
}
