//! Glyph skeletons of the procedural alphabets: centre lines only, drawn
//! later with each hand's own nib and treatment.
//!
//! Units: the cap line is `y = 0`, the baseline `y = 10`, the x-height
//! line `y = 3.5` and the descender line `y = 13`; `x` runs right from the
//! glyph's left edge. Every alphabet is pure data parsed at draw time, so
//! nothing here depends on a font file.

use pin_core::fmath::max_f64;
/// One centre-line polyline, in glyph units.
pub(crate) type Path = Vec<[f64; 2]>;

/// The two skeleton families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Skeleton {
    /// Octagonal capitals on a ten by fourteen grid (the original stroke
    /// capitals, extended with punctuation). Capitals, figures and marks
    /// only: lower case maps to capitals.
    Square,
    /// Round, geometric construction with a true lower case.
    Round,
}

/// A glyph: its advance width (units, before tracking) and centre lines.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Glyph {
    /// Width of the drawn skeleton, units.
    pub width: f64,
    /// Centre lines; a single-point path is a dot.
    pub paths: Vec<Path>,
}

/// The original octagonal capitals: each pair encodes `x` and `y` in
/// hexadecimal on the 10 × 14 grid; a space starts a new stroke.
pub(crate) fn square_source(c: char) -> &'static str {
    match c {
        'A' => "0e042080a4ae 08a8",
        'B' => "000e8eaca9870787a5a28000",
        'C' => "a28020020c2e8eac",
        'D' => "0e0080a2ac8e0e",
        'E' => "a0000eae 0787",
        'F' => "a0000e 0787",
        'G' => "a28020020c2e8eaca777",
        'H' => "000e a0ae 07a7",
        'I' => "1090 505e 1e9e",
        'J' => "a0ac8e2e0c09",
        'K' => "000e a009 46ae",
        'L' => "000eae",
        'M' => "0e0057a0ae",
        'N' => "0e00aea0",
        'O' => "20020c2e8eaca28020",
        'P' => "0e0080a2a58707",
        'Q' => "20020c2e8eaca28020 69ae",
        'R' => "0e0080a2a58707 57ae",
        'S' => "a2802002052787a9ac8e2e0c",
        'T' => "00a0 505e",
        'U' => "000c2e8eaca0",
        'V' => "005ea0",
        'W' => "000e57aea0",
        'X' => "00ae 0ea0",
        'Y' => "0057a0 575e",
        'Z' => "00a00eae",
        '0' => "20020c2e8eaca28020 0ca2",
        '1' => "12505e 1e9e",
        '2' => "022080a2a587090eae",
        '3' => "022080a2a58737 87a9ac8e2e0c",
        '4' => "0008a8 808e",
        '5' => "a0000787a9ac8e2e0c",
        '6' => "a28020020c2e8eaca98707",
        '7' => "00a0353e",
        '8' => "872705022080a2a587a9ac8e2e0c0927",
        '9' => "0c2e8eaca28020020527a7",
        '-' => "27a7",
        '–' => "07a7",
        '.' => "4e4e",
        ',' => "4d2f",
        '?' => "022080a2a45559 5e5e",
        '!' => "5059 5e5e",
        '\'' => "5053",
        '/' => "a00e",
        ':' => "5555 5d5d",
        '×' => "367a 763a",
        '+' => "2898 555b",
        '¢' => "84633325293c6c8b 5153 5c5e",
        _ => "",
    }
}

/// The round alphabet. Tokens: `x,y` points; `a cx,cy,rx,ry,a0,a1` an
/// elliptical arc from `a0` to `a1` degrees (0 is +x, 90 is down); `|`
/// starts a new stroke. The leading number is the width.
fn round_source(c: char) -> &'static str {
    match c {
        'A' => "8 | 0,10 4,0 8,10 | 1.4,6.6 6.6,6.6",
        'B' => {
            "7 | 0,5 0,0 4,0 a 4,2.5,2.5,2.5,-90,90 0,5 | 0,5 4.5,5 a 4.5,7.5,2.5,2.5,-90,90 0,10 0,5"
        }
        'C' => "8.4 | a 5,5,5,5,-40,-320",
        'D' => "8 | 0,0 0,10 3,10 a 3,5,5,5,90,-90 0,0",
        'E' => "6.4 | 6.4,0 0,0 0,10 6.4,10 | 0,5 5,5",
        'F' => "6.2 | 6.2,0 0,0 0,10 | 0,5 5,5",
        'G' => "9.6 | a 5,5,5,5,-40,-360 6,5",
        'H' => "7.6 | 0,0 0,10 | 7.6,0 7.6,10 | 0,5 7.6,5",
        'I' => "0 | 0,0 0,10",
        'J' => "6 | 6,0 6,7 a 3,7,3,3,0,180",
        'K' => "7 | 0,0 0,10 | 7,0 0,6.2 | 2.3,4.3 7,10",
        'L' => "6 | 0,0 0,10 6,10",
        'M' => "9.4 | 0,10 0,0 4.7,7 9.4,0 9.4,10",
        'N' => "7.6 | 0,10 0,0 7.6,10 7.6,0",
        'O' => "10 | a 5,5,5,5,-90,270",
        'P' => "7 | 0,10 0,0 4.25,0 a 4.25,2.75,2.75,2.75,-90,90 0,5.5",
        'Q' => "10 | a 5,5,5,5,-90,270 | 6.2,7.2 9.8,10.6",
        'R' => "7.2 | 0,10 0,0 4.25,0 a 4.25,2.75,2.75,2.75,-90,90 0,5.5 | 3.6,5.5 7.2,10",
        'S' => "7 | a 3.5,2.5,3.5,2.5,-25,-270 a 3.5,7.5,3.5,2.5,-90,155",
        'T' => "8 | 0,0 8,0 | 4,0 4,10",
        'U' => "7.6 | 0,0 0,6.2 a 3.8,6.2,3.8,3.8,180,0 7.6,0",
        'V' => "8 | 0,0 4,10 8,0",
        'W' => "11 | 0,0 2.75,10 5.5,2 8.25,10 11,0",
        'X' => "7.6 | 0,0 7.6,10 | 7.6,0 0,10",
        'Y' => "8 | 0,0 4,5 8,0 | 4,5 4,10",
        'Z' => "7 | 0,0 7,0 0,10 7,10",
        '0' => "7 | a 3.5,5,3.5,5,-90,270",
        '1' => "3.6 | 0,2 3.6,0 3.6,10",
        '2' => "7 | a 3.5,3,3.5,3,-165,10 0,10 7,10",
        '3' => "7 | a 3.4,2.6,3.2,2.6,-160,90 a 3.5,7.4,3.5,2.6,-90,160",
        '4' => "7.6 | 5.6,10 5.6,0 0,7 7.6,7",
        '5' => "7 | 6.5,0 1.1,0 0.8,4.4 a 3.5,6.6,3.5,3.4,-140,155",
        '6' => "7 | a 3.5,6.6,3.5,3.4,-180,180 | 0,6.6 a 5,6.6,5,6.6,180,250",
        '7' => "7 | 0,0 7,0 2.6,10",
        '8' => "7 | a 3.5,2.5,3.1,2.5,90,450 | a 3.5,7.5,3.5,2.5,-90,270",
        '9' => "7 | a 3.5,3.4,3.5,3.4,0,360 | 7,3.4 a 2,3.4,5,6.6,0,70",
        '-' => "4 | 0,6 4,6",
        '–' => "6 | 0,6 6,6",
        '.' => "0 | 0,10",
        ',' => "1 | 1,9.6 0,12",
        '?' => "6 | a 3,2.8,3,2.8,-170,90 3,7.2 | 3,10",
        '!' => "0 | 0,0 0,7 | 0,10",
        '\'' => "0 | 0,0 0,2.6",
        '/' => "4.4 | 4.4,0 0,10",
        ':' => "0 | 0,3.8 | 0,10",
        '×' => "5 | 0,3.4 5,8.4 | 5,3.4 0,8.4",
        '+' => "6 | 0,5.8 6,5.8 | 3,2.8 3,8.8",
        '¢' => "6 | a 3,6.2,3,3.2,-40,-320 | 3.2,1.4 3.2,11",
        'a' => "6 | a 3,6.75,3,3.25,0,360 | 6,3.5 6,10",
        'b' => "6 | 0,0 0,10 | a 3,6.75,3,3.25,180,540",
        'c' => "6 | a 3,6.75,3,3.25,-40,-320",
        'd' => "6 | 6,0 6,10 | a 3,6.75,3,3.25,0,360",
        'e' => "6 | 0,6.75 6,6.75 a 3,6.75,3,3.25,0,-315",
        'f' => "4 | 4,0.6 a 3.5,2.5,2,2,-80,-180 1.5,10 | 0,3.5 4,3.5",
        'g' => "6 | a 3,6.75,3,3.25,0,360 | 6,3.5 6,11 a 3,11,3,2,0,150",
        'h' => "6 | 0,0 0,10 | 0,6 a 3,6,3,2.5,180,360 6,10",
        'i' => "0 | 0,3.5 0,10 | 0,1.2",
        'j' => "2 | 2,3.5 2,11.5 a 0.5,11.5,1.5,1.5,0,150 | 2,1.2",
        'k' => "5.6 | 0,0 0,10 | 5.2,3.5 0,7.6 | 1.9,6.1 5.6,10",
        'l' => "0 | 0,0 0,10",
        'm' => {
            "9.6 | 0,10 0,3.5 | 0,5.8 a 2.4,5.8,2.4,2.3,180,360 4.8,10 | 4.8,5.8 a 7.2,5.8,2.4,2.3,180,360 9.6,10"
        }
        'n' => "6 | 0,10 0,3.5 | 0,6.2 a 3,6.2,3,2.7,180,360 6,10",
        'o' => "6.6 | a 3.3,6.75,3.3,3.25,-90,270",
        'p' => "6 | 0,3.5 0,13 | a 3,6.75,3,3.25,180,540",
        'q' => "6 | 6,3.5 6,13 | a 3,6.75,3,3.25,0,360",
        'r' => "4.2 | 0,10 0,3.5 | 0,6.5 a 3.5,6.5,3.5,3,180,280",
        's' => "5.4 | a 2.65,5.15,2.55,1.65,-15,-270 a 2.65,8.35,2.75,1.65,-90,160",
        't' => "4 | 1.5,0.8 1.5,8.5 a 3,8.5,1.5,1.5,180,90 4,9.8 | 0,3.5 4,3.5",
        'u' => "6 | 0,3.5 0,7 a 3,7,3,3,180,0 | 6,3.5 6,10",
        'v' => "6 | 0,3.5 3,10 6,3.5",
        'w' => "8.8 | 0,3.5 2.2,10 4.4,4.6 6.6,10 8.8,3.5",
        'x' => "5.6 | 0,3.5 5.6,10 | 5.6,3.5 0,10",
        'y' => "6 | 0,3.5 3,10 | 6,3.5 2.2,13 0.6,13",
        'z' => "5.6 | 0,3.5 5.6,3.5 0,10 5.6,10",
        _ => "",
    }
}

/// Appends the points of an elliptical arc (degrees, either direction) in
/// steps of at most 10 degrees.
fn arc(out: &mut Path, v: &[f64]) {
    let [cx, cy, rx, ry, a0, a1] = [v[0], v[1], v[2], v[3], v[4], v[5]];
    let n = max_f64(libm::ceil((a1 - a0).abs() / 10.0), 1.0) as usize;
    for i in 0..=n {
        let a = (a0 + (a1 - a0) * i as f64 / n as f64).to_radians();
        out.push([cx + rx * libm::cos(a), cy + ry * libm::sin(a)]);
    }
}

fn parse_round(src: &str) -> Option<Glyph> {
    let mut parts = src.split('|');
    let width = parts.next()?.trim().parse::<f64>().ok()?;
    let mut paths = Vec::new();
    for stroke in parts {
        let mut path = Path::new();
        let mut tokens = stroke.split_whitespace();
        while let Some(t) = tokens.next() {
            let nums = |s: &str| -> Option<Vec<f64>> {
                s.split(',').map(|n| n.parse::<f64>().ok()).collect()
            };
            if t == "a" {
                let v = nums(tokens.next()?)?;
                if v.len() != 6 {
                    return None;
                }
                arc(&mut path, &v);
            } else {
                let v = nums(t)?;
                if v.len() != 2 {
                    return None;
                }
                path.push([v[0], v[1]]);
            }
        }
        if !path.is_empty() {
            paths.push(path);
        }
    }
    Some(Glyph { width, paths })
}

fn parse_square(src: &str) -> Option<Glyph> {
    if src.is_empty() {
        return None;
    }
    let mut paths = Vec::new();
    let mut width = 0.0f64;
    for stroke in src.split_whitespace() {
        let digits: Option<Vec<f64>> = stroke
            .chars()
            .map(|c| c.to_digit(16).map(f64::from))
            .collect();
        let digits = digits?;
        let path: Path = digits
            .chunks_exact(2)
            .map(|p| [p[0] * 0.62, p[1] * 10.0 / 14.0])
            .collect();
        for p in &path {
            width = max_f64(width, p[0]);
        }
        paths.push(path);
    }
    // Keep the grid's left edge: an `I` or `1` sits inside its cell.
    Some(Glyph { width, paths })
}

/// The glyph of `c` in `skeleton`; `None` when the alphabet has none (a
/// space is handled by the caller). The square skeleton draws lower case
/// as capitals.
pub(crate) fn glyph(skeleton: Skeleton, c: char) -> Option<Glyph> {
    match skeleton {
        Skeleton::Square => parse_square(square_source(c.to_ascii_uppercase())),
        Skeleton::Round => parse_round(round_source(c)),
    }
}

/// Whether `skeleton` draws `c` (a space always counts).
pub(crate) fn has(skeleton: Skeleton, c: char) -> bool {
    c == ' ' || glyph(skeleton, c).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every listed character parses, has at least one stroke and stays
    /// inside the cap, baseline and descender lines.
    #[test]
    fn every_skeleton_parses_within_the_em() {
        let chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-–.,?!'/:×+¢";
        for skeleton in [Skeleton::Square, Skeleton::Round] {
            for c in chars.chars() {
                let g = glyph(skeleton, c).unwrap_or_else(|| panic!("{skeleton:?} {c}"));
                assert!(!g.paths.is_empty(), "{skeleton:?} {c}");
                for p in g.paths.iter().flatten() {
                    assert!(p[0].is_finite() && p[1].is_finite());
                    assert!(
                        (-1.5..=g.width + 1.5).contains(&p[0]),
                        "{skeleton:?} {c} x {}",
                        p[0]
                    );
                    assert!((-0.5..=13.5).contains(&p[1]), "{skeleton:?} {c} y {}", p[1]);
                }
            }
        }
        assert!(glyph(Skeleton::Round, '§').is_none());
        assert!(glyph(Skeleton::Square, 'é').is_none());
        assert!(has(Skeleton::Round, ' '));
    }

    /// Lower case in the round alphabet sits on the x-height: no lower-case
    /// letter without an ascender rises above it.
    #[test]
    fn round_lower_case_respects_the_x_height() {
        for c in "acemnorsuvwxz".chars() {
            let g = glyph(Skeleton::Round, c).unwrap();
            let top = g
                .paths
                .iter()
                .flatten()
                .map(|p| p[1])
                .fold(99.0, pin_core::fmath::min_f64);
            assert!((3.0..=3.9).contains(&top), "{c}: {top}");
        }
        for c in "bdfhkl".chars() {
            let g = glyph(Skeleton::Round, c).unwrap();
            let top = g
                .paths
                .iter()
                .flatten()
                .map(|p| p[1])
                .fold(99.0, pin_core::fmath::min_f64);
            assert!(top < 1.0, "{c}: {top}");
        }
    }
}
