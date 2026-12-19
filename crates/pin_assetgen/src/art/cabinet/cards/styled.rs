//! Per-table apron cards: each table's own layout and lettering, set in
//! the procedural alphabets. The copy is the same edition data as the
//! stock cards.
use super::{Card as Edition, Image, Ink};
use crate::art::look::pen::{self, Mask, Nib, ink_path};
use crate::art::look::{Card, Hand};
use crate::art::mix;

/// Horizontal alignment of a set line.
#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
    Right,
}

/// Largest cap height (card pixels) set as small text: row names and copy.
const SMALL_CAP: i64 = 34;

/// Sets `text` with its cap line at `y`, cap height `cap`, inside
/// `[x, x + w)`; condensed or reduced to fit. Returns the inked width.
#[allow(clippy::too_many_arguments)]
fn set(
    img: &mut Image,
    text: &str,
    [x, y, w]: [i64; 3],
    cap: i64,
    ink: Ink,
    hand: Hand,
    align: Align,
) -> i64 {
    // Card copy and row names are small text; headings keep every effect.
    let opts = pen::Opts {
        small: cap <= SMALL_CAP,
        min_gap_px: 0.0,
    };
    let s = pen::fit_with(hand, text, cap as f64, w as f64, opts);
    let lean = s.cap * s.slant;
    let tw = s.width + lean;
    let ox = match align {
        Align::Left => x as f64,
        Align::Center => x as f64 + (w as f64 - tw) / 2.0,
        Align::Right => (x + w) as f64 - tw,
    };
    // Smaller type sits on the same baseline.
    let oy = y as f64 + (cap as f64 - s.cap);
    let pad = (s.cap * 0.5 + s.reach) as i64 + 6;
    let area = [
        ox as i64 - pad,
        oy as i64 - pad,
        (ox + tw) as i64 + pad,
        (oy + s.cap * 1.4) as i64 + pad,
    ];
    let inked = pen::ink(hand, &s, ox, oy, area);
    inked.body.paint(img, area[0], area[1], ink, 255);
    tw as i64
}

fn rule(img: &mut Image, x0: i64, y: i64, x1: i64, t: i64, ink: Ink) {
    img.fill_rect(x0, y, x1, y + t, ink, 255);
}

fn path(img: &mut Image, pts: &[[f64; 2]], r: f64, ink: Ink, alpha: u8) {
    let mut m = Mask::new(img.width, img.height);
    ink_path(&mut m, pts, Nib::round(r));
    m.paint(img, 0, 0, ink, alpha);
}

fn boxed(img: &mut Image, [x0, y0, x1, y1]: [i64; 4], t: i64, ink: Ink) {
    img.fill_rect(x0, y0, x1, y0 + t, ink, 255);
    img.fill_rect(x0, y1 - t, x1, y1, ink, 255);
    img.fill_rect(x0, y0, x0 + t, y1, ink, 255);
    img.fill_rect(x1 - t, y0, x1, y1, ink, 255);
}

/// Dot leaders between `x0` and `x1` on row `y`.
fn leaders(img: &mut Image, x0: i64, x1: i64, y: i64, ink: Ink) {
    let mut x = x0 + 8;
    while x < x1 - 8 {
        img.circle(x, y, 3, 0, ink, 220);
        x += 16;
    }
}

/// Draws a styled card (4 × master, `img` already sized). `score` picks
/// the score card, else the instruction card.
pub(super) fn draw(img: &mut Image, card: Card, title: &str, e: &Edition, score: bool) {
    let w = i64::from(img.width);
    let h = i64::from(img.height);
    match card {
        Card::Timing => timing(img, w, h, title, e, score),
        Card::Notebook => notebook(img, w, h, title, e, score),
        Card::Checklist => checklist(img, w, h, title, e, score),
        Card::Handbill => handbill(img, w, h, title, e, score),
        Card::Seed => seed(img, w, h, title, e, score),
        Card::Orbit => orbit(img, w, h, title, e, score),
        Card::Airmail => airmail(img, w, h, title, e, score),
        Card::Chart => chart(img, w, h, title, e, score),
        Card::Legacy => {}
    }
}

/// A race timing sheet: black header, chequer strip, ruled tabular rows.
fn timing(img: &mut Image, w: i64, h: i64, title: &str, e: &Edition, score: bool) {
    let paper: Ink = [238, 239, 241];
    let ink: Ink = [16, 18, 24];
    let red = e.spot;
    img.fill_rect(0, 0, w, h, paper, 255);
    img.fill_rect(28, 28, w - 28, 104, ink, 255);
    set(
        img,
        title,
        [52, 46, w / 2],
        40,
        paper,
        Hand::Speed,
        Align::Left,
    );
    let head = if score {
        "TIMING SHEET"
    } else {
        "RACE CONTROL"
    };
    set(
        img,
        head,
        [w / 2, 52, w / 2 - 54],
        30,
        [255, 208, 64],
        Hand::Condensed,
        Align::Right,
    );
    for x in (28..w - 28).step_by(14) {
        for (j, y) in [104, 118].into_iter().enumerate() {
            if (x / 14 + j as i64) % 2 == 0 {
                img.fill_rect(x, y, (x + 14).min(w - 28), y + 14, ink, 255);
            }
        }
    }
    let col = [52, 150, w * 62 / 100];
    let heads = if score {
        ["POS", "EVENT", "POINTS"]
    } else {
        ["LAP", "CALL", "INSTRUCTION"]
    };
    for (i, t) in heads.iter().enumerate() {
        set(
            img,
            t,
            [col[i], 146, 200],
            22,
            red,
            Hand::Condensed,
            Align::Left,
        );
    }
    rule(img, 40, 178, w - 40, 4, ink);
    for i in 0..3usize {
        let y = 196 + 56 * i as i64;
        set(
            img,
            &format!("{}", i + 1),
            [col[0], y, 70],
            34,
            red,
            Hand::Speed,
            Align::Left,
        );
        if score {
            let (shot, value) = e.scores[i];
            set(
                img,
                &shot.to_uppercase(),
                [col[1], y, col[2] - col[1] - 20],
                30,
                ink,
                Hand::Condensed,
                Align::Left,
            );
            set(
                img,
                &value.to_uppercase(),
                [col[2], y, w - 52 - col[2]],
                30,
                ink,
                Hand::Condensed,
                Align::Right,
            );
        } else {
            let (label, copy) = e.rules[i];
            set(
                img,
                &label.to_uppercase(),
                [col[1], y, 200],
                30,
                ink,
                Hand::Condensed,
                Align::Left,
            );
            set(
                img,
                &copy.to_uppercase(),
                [col[1] + 230, y + 4, w - 52 - col[1] - 230],
                24,
                ink,
                Hand::Condensed,
                Align::Left,
            );
        }
        rule(img, 40, y + 46, w - 40, 2, mix(ink, paper, 150));
    }
    for x in [140, col[2] - 12] {
        if score || x == 140 {
            img.fill_rect(x, 140, x + 2, 360, mix(ink, paper, 120), 255);
        }
    }
    let foot = if score {
        "FREE PLAY  /  3 BALLS  /  PRESS START"
    } else {
        "ALL GAMES FREE PLAY"
    };
    set(
        img,
        foot,
        [52, 362, w - 104],
        18,
        red,
        Hand::Condensed,
        Align::Left,
    );
    set(
        img,
        e.code,
        [w - 300, 362, 248],
        18,
        ink,
        Hand::Condensed,
        Align::Right,
    );
}

/// A lab notebook: grid paper, red margin, monospaced entries.
fn notebook(img: &mut Image, w: i64, h: i64, title: &str, e: &Edition, score: bool) {
    let paper: Ink = [244, 248, 241];
    let grid: Ink = [176, 204, 228];
    let ink: Ink = [22, 38, 92];
    img.fill_rect(0, 0, w, h, paper, 255);
    for x in (24..w - 24).step_by(24) {
        img.fill_rect(x, 24, x + 1, h - 24, grid, 255);
    }
    for y in (24..h - 24).step_by(24) {
        img.fill_rect(24, y, w - 24, y + 1, grid, 255);
    }
    img.fill_rect(118, 24, 121, h - 24, [214, 92, 92], 255);
    for y in [96, 200, 304] {
        img.circle(70, y, 16, 0, [214, 222, 230], 255);
        img.circle(70, y, 16, 2, [150, 166, 182], 255);
    }
    let head = if score { "results" } else { "procedure" };
    let title = Hand::Mono.cased(title, false);
    let w0 = set(
        img,
        &title,
        [146, 44, w / 2],
        30,
        ink,
        Hand::Mono,
        Align::Left,
    );
    set(
        img,
        &format!("{} / {}", e.code, head),
        [146 + w0 + 30, 50, w - 200 - w0 - 146],
        22,
        e.spot,
        Hand::Mono,
        Align::Left,
    );
    rule(img, 140, 90, w - 48, 3, e.spot);
    for i in 0..3usize {
        let y = 116 + 84 * i as i64;
        if score {
            let (shot, value) = e.scores[i];
            let a = set(
                img,
                shot,
                [146, y + 8, w / 2],
                28,
                ink,
                Hand::Mono,
                Align::Left,
            );
            let b = set(
                img,
                value,
                [w / 2, y + 8, w / 2 - 60],
                28,
                e.spot,
                Hand::Mono,
                Align::Right,
            );
            leaders(
                img,
                146 + a + 6,
                w - 60 - b - 6,
                y + 34,
                mix(ink, paper, 120),
            );
        } else {
            let (label, copy) = e.rules[i];
            set(
                img,
                &format!("{}. {}", i + 1, label),
                [146, y, w - 220],
                24,
                e.spot,
                Hand::Mono,
                Align::Left,
            );
            set(
                img,
                copy,
                [176, y + 36, w - 236],
                24,
                ink,
                Hand::Mono,
                Align::Left,
            );
        }
    }
    if score {
        set(
            img,
            "free play, 3 balls",
            [146, 362, w / 2],
            20,
            ink,
            Hand::Mono,
            Align::Left,
        );
    }
}

/// A flight checklist: navy header, tick boxes and challenge/response rows.
fn checklist(img: &mut Image, w: i64, h: i64, title: &str, e: &Edition, score: bool) {
    let paper: Ink = [236, 238, 228];
    let navy: Ink = [20, 36, 84];
    let ink: Ink = [18, 22, 34];
    img.fill_rect(0, 0, w, h, paper, 255);
    img.fill_rect(28, 28, w - 28, 108, navy, 255);
    let head = if score {
        "SCORE CHECK"
    } else {
        "PRE-FLIGHT CHECKLIST"
    };
    set(
        img,
        head,
        [54, 50, w * 62 / 100],
        38,
        [255, 204, 102],
        Hand::Stencil,
        Align::Left,
    );
    set(
        img,
        title,
        [w * 62 / 100, 58, w * 38 / 100 - 54],
        26,
        paper,
        Hand::Plain,
        Align::Right,
    );
    for i in 0..3usize {
        let y = 136 + 70 * i as i64;
        boxed(img, [54, y, 96, y + 42], 4, navy);
        if i == 0 {
            path(
                img,
                &[
                    [62.0, (y + 22) as f64],
                    [74.0, (y + 34) as f64],
                    [92.0, (y + 6) as f64],
                ],
                3.5,
                e.spot,
                255,
            );
        }
        let (a, b) = if score { e.scores[i] } else { e.rules[i] };
        if score {
            let l = set(
                img,
                &a.to_uppercase(),
                [120, y + 6, w * 55 / 100],
                28,
                ink,
                Hand::Plain,
                Align::Left,
            );
            let r = set(
                img,
                &b.to_uppercase(),
                [w / 2, y + 6, w / 2 - 54],
                30,
                navy,
                Hand::Stencil,
                Align::Right,
            );
            leaders(
                img,
                120 + l + 6,
                w - 54 - r - 6,
                y + 32,
                mix(ink, paper, 110),
            );
        } else {
            set(
                img,
                a,
                [120, y + 4, 215],
                30,
                navy,
                Hand::Stencil,
                Align::Left,
            );
            set(
                img,
                &b.to_uppercase(),
                [360, y + 10, w - 410],
                22,
                ink,
                Hand::Plain,
                Align::Left,
            );
        }
        rule(img, 54, y + 56, w - 54, 2, mix(ink, paper, 170));
    }
    let foot = if score {
        "FREE PLAY  -  3 BALLS"
    } else {
        e.code
    };
    set(
        img,
        foot,
        [54, 352, w - 108],
        22,
        e.spot,
        Hand::Stencil,
        Align::Right,
    );
}

/// A letterpress handbill: mixed sizes, double rules, a big price coin.
fn handbill(img: &mut Image, w: i64, h: i64, title: &str, e: &Edition, score: bool) {
    let paper: Ink = [246, 233, 198];
    let ink: Ink = [40, 22, 14];
    let red = e.spot;
    img.fill_rect(0, 0, w, h, paper, 255);
    for (y, t) in [(34, 6), (46, 2), (h - 52, 2), (h - 40, 6)] {
        rule(img, 34, y, w - 34, t, ink);
    }
    if score {
        let cx = 150;
        img.circle(cx, 200, 96, 8, red, 255);
        img.circle(cx, 200, 82, 2, red, 255);
        set(
            img,
            e.price.unwrap_or("FREE"),
            [cx - 70, 168, 140],
            62,
            red,
            Hand::Tuscan,
            Align::Center,
        );
        set(
            img,
            "ADMIT ONE",
            [cx - 90, 312, 180],
            22,
            ink,
            Hand::Condensed,
            Align::Center,
        );
        set(
            img,
            title,
            [270, 70, w - 320],
            52,
            red,
            Hand::Tuscan,
            Align::Center,
        );
        set(
            img,
            "~ GRAND SCORING ~",
            [270, 140, w - 320],
            22,
            ink,
            Hand::Condensed,
            Align::Center,
        );
        let cw = (w - 320) / 3;
        for (i, (name, pts)) in e.scores.iter().enumerate() {
            let x = 270 + cw * i as i64;
            set(
                img,
                pts,
                [x, 190, cw - 10],
                70,
                ink,
                Hand::Tuscan,
                Align::Center,
            );
            set(
                img,
                &name.to_uppercase(),
                [x + 6, 284, cw - 22],
                20,
                red,
                Hand::Condensed,
                Align::Center,
            );
            if i > 0 {
                img.fill_rect(x - 6, 190, x - 3, 310, ink, 255);
            }
        }
    } else {
        set(
            img,
            title,
            [60, 66, w - 120],
            58,
            red,
            Hand::Tuscan,
            Align::Center,
        );
        set(
            img,
            "PLAIN DIRECTIONS FOR THE PLAYER",
            [60, 146, w - 120],
            22,
            ink,
            Hand::Condensed,
            Align::Center,
        );
        for i in 0..3usize {
            let y = 190 + 54 * i as i64;
            let (label, copy) = e.rules[i];
            set(
                img,
                &label.to_uppercase(),
                [60, y, 170],
                32,
                red,
                Hand::Tuscan,
                Align::Right,
            );
            set(
                img,
                &copy.to_uppercase(),
                [256, y + 6, w - 300],
                24,
                ink,
                Hand::Condensed,
                Align::Left,
            );
        }
    }
}

/// A seed packet: a coloured panel, hand-lettered name and leafy bullets.
fn seed(img: &mut Image, w: i64, h: i64, title: &str, e: &Edition, score: bool) {
    let paper: Ink = [250, 241, 214];
    let green: Ink = [36, 100, 70];
    let ink: Ink = [52, 40, 28];
    img.fill_rect(0, 0, w, h, paper, 255);
    let title = Hand::Brush.cased(title, true);
    let panel = w * 34 / 100;
    img.fill_rect(30, 30, panel, h - 30, green, 255);
    // A sprig with a bell flower.
    path(
        img,
        &[
            [panel as f64 / 2.0 + 15.0, 330.0],
            [panel as f64 / 2.0, 220.0],
            [panel as f64 / 2.0 + 30.0, 130.0],
        ],
        4.0,
        [180, 220, 140],
        255,
    );
    for (dx, dy, a) in [
        (-34.0, 260.0, -30.0),
        (40.0, 210.0, 30.0),
        (-30.0, 170.0, -40.0),
    ] {
        let mut m = Mask::new(img.width, img.height);
        ink_path(
            &mut m,
            &[[panel as f64 / 2.0 + dx, dy]],
            Nib::pen(26.0, 10.0, a),
        );
        m.paint(img, 0, 0, [120, 190, 110], 255);
    }
    img.circle(panel / 2 + 30, 112, 30, 0, e.spot, 255);
    img.circle(panel / 2 + 30, 138, 10, 0, [255, 214, 120], 255);
    set(
        img,
        &title,
        [44, 46, panel - 58],
        40,
        paper,
        Hand::Brush,
        Align::Center,
    );
    let (head, rows): (&str, [(&str, &str); 3]) = if score {
        ("How it scores", e.scores)
    } else {
        ("Sowing directions", e.rules)
    };
    let x = panel + 40;
    set(
        img,
        head,
        [x, 44, w - x - 40],
        42,
        e.spot,
        Hand::Brush,
        Align::Left,
    );
    for (i, (a, b)) in rows.iter().enumerate() {
        let y = 124 + 76 * i as i64;
        let mut m = Mask::new(img.width, img.height);
        ink_path(
            &mut m,
            &[[(x + 10) as f64, (y + 16) as f64]],
            Nib::pen(13.0, 6.0, -35.0),
        );
        m.paint(img, 0, 0, green, 255);
        if score {
            let l = set(
                img,
                a,
                [x + 36, y, w - x - 260],
                32,
                ink,
                Hand::Plain,
                Align::Left,
            );
            let r = set(
                img,
                b,
                [w - 260, y - 2, 220],
                36,
                green,
                Hand::Brush,
                Align::Right,
            );
            leaders(
                img,
                x + 36 + l + 6,
                w - 40 - r - 8,
                y + 28,
                mix(ink, paper, 140),
            );
        } else {
            set(
                img,
                a,
                [x + 36, y - 4, 200],
                32,
                green,
                Hand::Brush,
                Align::Left,
            );
            set(
                img,
                b,
                [x + 36, y + 36, w - x - 80],
                24,
                ink,
                Hand::Plain,
                Align::Left,
            );
        }
    }
    if score {
        set(
            img,
            "Free play - 3 balls",
            [x, 352, w - x - 40],
            24,
            ink,
            Hand::Plain,
            Align::Right,
        );
    }
}

/// A geometric card: big concentric circles and lower-case type.
fn orbit(img: &mut Image, w: i64, h: i64, title: &str, e: &Edition, score: bool) {
    let ground: Ink = [44, 20, 62];
    let cream: Ink = [255, 240, 214];
    let gold: Ink = [255, 182, 36];
    let red: Ink = [250, 64, 48];
    img.fill_rect(0, 0, w, h, ground, 255);
    for (r, c) in [(170, red), (130, gold), (92, ground), (60, gold), (30, red)] {
        img.circle(150, h / 2, r, 0, c, 255);
    }
    img.circle(w - 60, 60, 120, 6, mix(gold, ground, 120), 255);
    img.circle(w - 60, 60, 80, 4, mix(red, ground, 120), 255);
    let low = |s: &str| s.to_lowercase();
    set(
        img,
        &low(title),
        [340, 40, w - 420],
        44,
        cream,
        Hand::Inline,
        Align::Left,
    );
    let rows = if score { e.scores } else { e.rules };
    for (i, (a, b)) in rows.iter().enumerate() {
        let y = 126 + 74 * i as i64;
        img.circle(352, y + 18, 12, 0, [gold, red, cream][i], 255);
        if score {
            set(
                img,
                &low(a),
                [380, y, w - 700],
                30,
                cream,
                Hand::Plain,
                Align::Left,
            );
            set(
                img,
                &low(b),
                [w - 320, y - 2, 270],
                34,
                gold,
                Hand::Plain,
                Align::Right,
            );
        } else {
            set(
                img,
                &low(a),
                [380, y - 4, 220],
                28,
                gold,
                Hand::Plain,
                Align::Left,
            );
            set(
                img,
                &low(b),
                [380, y + 32, w - 440],
                22,
                cream,
                Hand::Plain,
                Align::Left,
            );
        }
    }
    let foot = if score {
        "free play  ·  3 balls"
    } else {
        e.code
    };
    let foot = foot.replace('·', "-");
    set(
        img,
        &low(&foot),
        [380, 352, w - 440],
        20,
        mix(cream, ground, 70),
        Hand::Plain,
        Align::Left,
    );
}

/// An airmail label: striped border, typewriter copy and a postmark.
fn airmail(img: &mut Image, w: i64, _h: i64, title: &str, e: &Edition, score: bool) {
    super::engraving::stock(img, "night_post", e.spot);
    let ink: Ink = [34, 34, 46];
    let blue = e.spot;
    // The postmark: rings, the route and wavy cancellation lines.
    let (px, py) = (w - 150, 150);
    img.circle(px, py, 84, 4, blue, 200);
    img.circle(px, py, 60, 2, blue, 200);
    for j in 0..5 {
        let y = py - 40 + 20 * j;
        // Short of the score column, so the lines never cross a figure.
        let pts: Vec<[f64; 2]> = (0..=42)
            .map(|i| {
                let x = (px - 210 + 5 * i) as f64;
                [x, y as f64 + 6.0 * libm::sin(x / 14.0)]
            })
            .collect();
        path(img, &pts, 1.8, blue, 170);
    }
    set(
        img,
        "NIGHT",
        [px - 42, py - 26, 84],
        18,
        blue,
        Hand::Typewriter,
        Align::Center,
    );
    set(
        img,
        "MAIL",
        [px - 42, py + 10, 84],
        18,
        blue,
        Hand::Typewriter,
        Align::Center,
    );
    img.fill_rect(52, 52, 300, 98, blue, 255);
    set(
        img,
        "BY AIR MAIL",
        [60, 62, 232],
        26,
        [252, 244, 220],
        Hand::Typewriter,
        Align::Center,
    );
    set(
        img,
        &title.to_uppercase(),
        [330, 60, w - 560],
        30,
        ink,
        Hand::Typewriter,
        Align::Left,
    );
    let rows = if score { e.scores } else { e.rules };
    for (i, (a, b)) in rows.iter().enumerate() {
        let y = 134 + 66 * i as i64;
        if score {
            let l = set(
                img,
                a,
                [60, y, w - 700],
                26,
                ink,
                Hand::Typewriter,
                Align::Left,
            );
            let r = set(
                img,
                b,
                [w - 600, y, 230],
                26,
                blue,
                Hand::Typewriter,
                Align::Right,
            );
            leaders(
                img,
                60 + l + 8,
                w - 370 - r - 8,
                y + 22,
                mix(ink, [252, 244, 220], 130),
            );
        } else {
            set(
                img,
                &format!("{}:", a),
                [60, y - 6, 220],
                24,
                blue,
                Hand::Typewriter,
                Align::Left,
            );
            // The first line stops short of the postmark's cancel lines.
            let room = if i == 0 { w - 560 } else { w - 340 };
            set(
                img,
                b,
                [90, y + 24, room],
                22,
                ink,
                Hand::Typewriter,
                Align::Left,
            );
        }
    }
    let foot = if score { "FREE PLAY. 3 BALLS." } else { e.code };
    set(
        img,
        foot,
        [60, 336, w - 140],
        20,
        ink,
        Hand::Typewriter,
        Align::Left,
    );
}

/// A nautical chart legend: depth contours, soundings and a legend box.
fn chart(img: &mut Image, w: i64, h: i64, title: &str, e: &Edition, score: bool) {
    let sea: Ink = [224, 238, 240];
    let deep: Ink = [186, 214, 226];
    let ink: Ink = [16, 42, 72];
    img.fill_rect(0, 0, w, h, sea, 255);
    for i in 0..7 {
        let pts: Vec<[f64; 2]> = (0..=120)
            .map(|j| {
                let x = w as f64 * f64::from(j) / 120.0;
                let y =
                    60.0 + 52.0 * f64::from(i) + 18.0 * libm::sin(x / 90.0 + f64::from(i) * 0.7);
                [x, y]
            })
            .collect();
        path(img, &pts, if i % 3 == 0 { 2.2 } else { 1.2 }, deep, 255);
    }
    for (x, y, n) in [(90, 70, "12"), (w - 90, 330, "40"), (w / 2, 368, "27")] {
        set(
            img,
            n,
            [x - 30, y, 60],
            18,
            mix(ink, sea, 110),
            Hand::Plain,
            Align::Center,
        );
    }
    let (x0, y0, x1, y1) = (44, 44, w - 44, h - 44);
    img.fill_rect(x0, y0, x1, y1, [244, 249, 247], 230);
    boxed(img, [x0, y0, x1, y1], 4, ink);
    boxed(img, [x0 + 8, y0 + 8, x1 - 8, y1 - 8], 1, ink);
    set(
        img,
        title,
        [x0 + 30, y0 + 24, (x1 - x0) / 2],
        40,
        ink,
        Hand::Ripple,
        Align::Left,
    );
    let head = if score {
        "LEGEND - SCORING"
    } else {
        "SAILING DIRECTIONS"
    };
    set(
        img,
        head,
        [x0 + (x1 - x0) / 2, y0 + 34, (x1 - x0) / 2 - 30],
        22,
        e.spot,
        Hand::Plain,
        Align::Right,
    );
    rule(img, x0 + 24, y0 + 84, x1 - 24, 3, ink);
    let rows = if score { e.scores } else { e.rules };
    for (i, (a, b)) in rows.iter().enumerate() {
        let y = y0 + 104 + 62 * i as i64;
        // Legend symbols: a buoy, a bell and a star.
        let sx = x0 + 52;
        match i {
            0 => {
                img.circle(sx, y + 16, 14, 4, e.spot, 255);
                img.fill_rect(sx - 2, y - 8, sx + 2, y + 2, e.spot, 255);
            }
            1 => {
                img.circle(sx, y + 12, 14, 0, ink, 255);
                img.fill_rect(sx - 18, y + 18, sx + 18, y + 26, ink, 255);
            }
            _ => {
                path(
                    img,
                    &[
                        [sx as f64 - 14.0, (y + 26) as f64],
                        [sx as f64, (y - 2) as f64],
                        [sx as f64 + 14.0, (y + 26) as f64],
                        [sx as f64 - 14.0, (y + 26) as f64],
                    ],
                    3.0,
                    e.spot,
                    255,
                );
            }
        }
        if score {
            set(
                img,
                &a.to_uppercase(),
                [sx + 40, y + 2, x1 - sx - 340],
                26,
                ink,
                Hand::Plain,
                Align::Left,
            );
            set(
                img,
                &b.to_uppercase(),
                [x1 - 300, y, 270],
                30,
                e.spot,
                Hand::Plain,
                Align::Right,
            );
        } else {
            set(
                img,
                &a.to_uppercase(),
                [sx + 40, y - 4, 180],
                26,
                e.spot,
                Hand::Plain,
                Align::Left,
            );
            set(
                img,
                &b.to_uppercase(),
                [sx + 230, y + 2, x1 - sx - 260],
                22,
                ink,
                Hand::Plain,
                Align::Left,
            );
        }
    }
}
