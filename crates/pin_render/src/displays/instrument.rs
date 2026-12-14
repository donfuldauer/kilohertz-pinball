//! Technology-specific score cells. A score command starts the mechanism;
//! changing scenes or skipping a render never rewinds the wheels.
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
}

impl Instrument {
    pub(super) fn tint(self) -> [u8; 3] {
        match self {
            Self::Tally | Self::Reels => [255, 239, 200],
            Self::SevenSegment => [255, 39, 14],
            Self::Alphanumeric => [255, 154, 39],
        }
    }
}

/// One independently driven decade, LED or alphanumeric character.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstrumentCell {
    /// Physical technology to simulate.
    pub kind: Instrument,
    /// Number glyph for mechanical devices, segment mask otherwise.
    pub value: u16,
    /// Previous mechanical digit.
    pub previous: u8,
    /// Fraction of a mechanical advance, 1 while stationary.
    pub phase: f32,
}

impl InstrumentCell {
    pub(super) fn params(self, height: f32) -> [f32; 4] {
        match self.kind {
            Instrument::Reels => [
                4.0,
                self.previous as f32 + glyph_slot('0') as f32,
                self.value as f32 + glyph_slot('0') as f32,
                self.phase,
            ],
            Instrument::Tally => [5.0, self.previous as f32, self.value as f32, self.phase],
            Instrument::SevenSegment | Instrument::Alphanumeric => [
                if self.kind == Instrument::SevenSegment {
                    6.0
                } else {
                    7.0
                },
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

fn cells(
    kind: Instrument,
    digits: u8,
    text: Option<&str>,
    read: Readout<'_>,
) -> Vec<InstrumentCell> {
    let n = usize::from(digits);
    let mechanical = matches!(kind, Instrument::Reels | Instrument::Tally);
    let key = text.and_then(numeric_key);
    let score = key.map_or_else(
        || read.scores.current_score(),
        |k| read.persist.get(k).unwrap_or(0),
    );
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
            });
        }
        return output;
    }
    let mut sign = score < 0;
    for i in 0..n {
        let a = (previous % 10) as u8;
        let b = (current % 10) as u8;
        let mut cell = InstrumentCell {
            kind,
            value: 0,
            previous: 0,
            phase: 1.0,
        };
        if mechanical {
            let delay = 22 * i as u64;
            let t = age.saturating_sub(delay).min(145) as f32 / 145.0;
            if a != b {
                cell.phase = t * t * (3.0 - 2.0 * t);
            }
            cell.previous = if cell.phase == 1.0 { b } else { a };
            cell.value = u16::from(b);
        } else if current != 0 || i == 0 {
            cell.value = DIGITS[b as usize];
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

pub(super) fn draw_cells(
    items: &mut Vec<LcdItem>,
    kind: Instrument,
    digits: u8,
    text: Option<&str>,
    read: Readout<'_>,
    rect: [f32; 4],
    color: [u8; 4],
) {
    let [x, y, right, bottom] = rect;
    let pitch = (right - x) / f32::from(digits);
    if pitch <= 0.0 || bottom <= y {
        return;
    }
    for (i, cell) in cells(kind, digits, text, read).into_iter().enumerate() {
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
