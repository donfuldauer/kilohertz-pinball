//! Per-table print personality: the lettering, insert labels, bezels,
//! translite border, cabinet trim, cabinet front, backbox sides and apron
//! card typography each themed table asks for.
//!
//! A table chooses its look through `[theme] fonts` in `table.toml`:
//!
//! | role | names ([`Hand::NAMES`], [`Card::NAMES`]) | draws |
//! |---|---|---|
//! | `title` | a hand | the wordmark on the translite, playfield and cabinet; it also picks the house style (label tags, bezels, borders, trim, cabinet front and backbox sides) |
//! | `label` | a hand | the insert labels and printed captions on the playfield |
//! | `card` | a card style | the two apron cards |
//!
//! Every alphabet is drawn procedurally (`glyphs`, [`pen`]); no font
//! file is read. A missing role, an unknown name or a table without a
//! `[theme]` keeps the original drawing for that role ([`Hand::Legacy`],
//! [`Card::Legacy`]), byte for byte. Names are compared exactly against a
//! fixed list, so any theme value is bounded work and never panics.

pub(crate) mod glyphs;
pub mod pen;
pub mod specimen;
pub(crate) mod tags;
pub(crate) mod trim;

use pin_core::schema::Theme;

/// A procedural alphabet with its treatment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Hand {
    /// The original bevelled racing capitals (the default).
    Legacy,
    /// Wide, forward-slanted speed capitals with horizontal speed cuts.
    Speed,
    /// Rounded monoline instrument-panel capitals.
    Instrument,
    /// Heavy stencil capitals with bridges.
    Stencil,
    /// Tuscan showcard capitals: fat stems, split serifs, inline highlight.
    Tuscan,
    /// Upright casual brush lettering, bouncing baseline, round terminals.
    Brush,
    /// Rounded inline lettering, three parallel lines per stroke.
    Inline,
    /// Slanted single-stroke neon tube with glow and tube gaps.
    Neon,
    /// Soft lettering whose baseline and stroke width ripple, bubble ends.
    Ripple,
    /// Monospaced notebook lettering (card text).
    Mono,
    /// Monospaced typewriter lettering (card text).
    Typewriter,
    /// Condensed tabular capitals (card text).
    Condensed,
    /// Plain round lettering (card text).
    Plain,
}

impl Hand {
    /// Theme font names and their hands.
    pub const NAMES: [(&'static str, Hand); 13] = [
        ("Kilohertz Display", Hand::Legacy),
        ("Kilohertz Speed", Hand::Speed),
        ("Kilohertz Instrument", Hand::Instrument),
        ("Kilohertz Stencil", Hand::Stencil),
        ("Kilohertz Tuscan", Hand::Tuscan),
        ("Kilohertz Brush", Hand::Brush),
        ("Kilohertz Inline", Hand::Inline),
        ("Kilohertz Neon", Hand::Neon),
        ("Kilohertz Ripple", Hand::Ripple),
        ("Kilohertz Mono", Hand::Mono),
        ("Kilohertz Typewriter", Hand::Typewriter),
        ("Kilohertz Condensed", Hand::Condensed),
        ("Kilohertz Plain", Hand::Plain),
    ];

    /// The hand named `name`; [`Hand::Legacy`] for anything else.
    pub fn from_name(name: &str) -> Hand {
        Self::NAMES
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(Hand::Legacy, |&(_, h)| h)
    }

    /// Whether this hand draws `c` (after its case rule) without a
    /// fallback.
    pub fn draws(self, c: char) -> bool {
        glyphs::has(pen::spec(self).skeleton, c)
    }

    /// `text` with the hand's case rule applied: titles (`title`) or body
    /// copy.
    pub fn cased(self, text: &str, title: bool) -> String {
        pen::cased(self, text, title)
    }
}

/// The apron card layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Card {
    /// The original stock tickets (the default).
    Legacy,
    /// A race timing sheet: condensed tabular capitals, lap board.
    Timing,
    /// A lab notebook on grid paper, monospaced.
    Notebook,
    /// A flight checklist with tick boxes, stencil heads.
    Checklist,
    /// A letterpress handbill: mixed sizes and rules.
    Handbill,
    /// A hand-lettered seed packet.
    Seed,
    /// Geometric, with big circles, lower case.
    Orbit,
    /// An airmail label in typewriter monospace.
    Airmail,
    /// A nautical chart legend with depth contours.
    Chart,
}

impl Card {
    /// Theme card names and their layouts.
    pub const NAMES: [(&'static str, Card); 8] = [
        ("Timing Sheet", Card::Timing),
        ("Lab Notebook", Card::Notebook),
        ("Flight Checklist", Card::Checklist),
        ("Handbill", Card::Handbill),
        ("Seed Packet", Card::Seed),
        ("Orbit Card", Card::Orbit),
        ("Airmail Label", Card::Airmail),
        ("Chart Legend", Card::Chart),
    ];

    /// The card named `name`; [`Card::Legacy`] for anything else.
    pub fn from_name(name: &str) -> Card {
        Self::NAMES
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(Card::Legacy, |&(_, c)| c)
    }
}

/// A table's look: one choice per role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// The wordmark hand, which also picks the house style.
    pub title: Hand,
    /// The insert label and caption hand.
    pub label: Hand,
    /// The apron card layout.
    pub card: Card,
}

impl Look {
    /// The original drawing for every role.
    pub const LEGACY: Look = Look {
        title: Hand::Legacy,
        label: Hand::Legacy,
        card: Card::Legacy,
    };

    /// The look `theme.fonts` asks for (`title`, `label` and `card`
    /// roles); unknown or missing entries keep the original drawing.
    pub fn of(theme: &Theme) -> Look {
        let role = |r: &str| theme.fonts.get(r).map(String::as_str).unwrap_or("");
        Look {
            title: Hand::from_name(role("title")),
            label: Hand::from_name(role("label")),
            card: Card::from_name(role("card")),
        }
    }

    /// The house style (tags, bezels, borders, trim): the title hand when
    /// it is one of the eight display hands, else none.
    pub fn house(self) -> Option<Hand> {
        match self.title {
            Hand::Speed
            | Hand::Instrument
            | Hand::Stencil
            | Hand::Tuscan
            | Hand::Brush
            | Hand::Inline
            | Hand::Neon
            | Hand::Ripple => Some(self.title),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn theme(fonts: &[(&str, &str)]) -> Theme {
        Theme {
            title: "T".into(),
            palette: vec![],
            motif: "geometric".into(),
            fonts: fonts
                .iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    #[test]
    fn names_round_trip_and_unknowns_fall_back() {
        for (n, h) in Hand::NAMES {
            assert_eq!(Hand::from_name(n), h);
        }
        for (n, c) in Card::NAMES {
            assert_eq!(Card::from_name(n), c);
        }
        assert_eq!(Look::of(&theme(&[])), Look::LEGACY);
        let odd = theme(&[
            ("title", "DejaVu Sans"),
            ("label", "kilohertz speed"),
            ("card", ""),
        ]);
        assert_eq!(Look::of(&odd), Look::LEGACY);
        let l = Look::of(&theme(&[
            ("title", "Kilohertz Neon"),
            ("label", "Kilohertz Typewriter"),
            ("card", "Airmail Label"),
        ]));
        assert_eq!(
            (l.title, l.label, l.card, l.house()),
            (
                Hand::Neon,
                Hand::Typewriter,
                Card::Airmail,
                Some(Hand::Neon)
            )
        );
        assert_eq!(
            Look::of(&theme(&[("title", "Kilohertz Mono")])).house(),
            None
        );
    }
}
