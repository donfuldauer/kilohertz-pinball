//! Cabinet and backbox art from the table theme (#112 KP-031, REQ-CAB-002,
//! SPEC Appendix F.3 item 2, D32).
//!
//! [`cabinet_art`] draws every cabinet and backbox art surface other than the
//! translite and the playfield: the cabinet sides (both), the cabinet front,
//! the backbox sides (both), the speaker panel, the coin door decoration, the
//! inside art blades (both) and the two apron cards (score, instructions).
//! Each surface has a stable asset id and a bundle path ([`CABINET_ART`]), so
//! real art replaces any of them file by file without code or schema changes.
//!
//! # Theme
//!
//! Stock score and instruction cards use edition-specific typesetting.
//! Both resolutions carry the same three theme strokes as other surfaces.
//! Every other image starts from the playfield's theme background (the gradient of
//! `meta`'s palette and the motif `theme.motif`, exactly as
//! [`super::playfield_from_layout`] paints it, at the surface's own px/mm) and
//! ends with a three-stroke trim frame in exactly `palette_color(meta, 0)`,
//! `(meta, 1)` and `(meta, 2)`. The palette always comes from
//! [`palette_color`] of `meta` (the call the playfield uses); the title and
//! the motif come from `theme`. The upper-cased title is drawn on the cabinet
//! sides and front, the backbox sides and both apron cards; the speaker panel,
//! coin door and blades carry no text.
//!
//! # Size and orientation
//!
//! Each surface has a size in mm ([`cabinet_art_size_px`] lists the rule)
//! drawn at 1 px/mm, or scaled down so the longer side is
//! [`PLAYFIELD_MAX_SIDE_PX`]. Images are the face as seen from where the
//! player sees it, top edge up (the box-projected UVs of `cabinet.glb`): on a
//! cabinet or backbox side's outer face the machine's front is at the image's
//! right for the left side and at its left for the right side; on an inside
//! blade (seen from the playfield) the front is at the left for the left
//! blade and at the right for the right blade. The cabinet side art paints
//! the part above the sloping wall top (cut away on the model) dark and
//! keeps its stripes parallel to the slope.
//!
//! # Determinism and bounds
//!
//! Integer drawing in a fixed order; the only floats are the size rule and
//! per-column slope rows (`libm::round`, no fused operations). Randomness
//! comes from the kit's [`Pcg32`] seeded like the playfield art
//! ([`crate::meta_seed`] mixed with the motif id) on one stream per surface.
//! Untrusted geometry and theme values never panic: dimensions that are not
//! finite or below 1 mm count as 1 mm, images are capped at
//! [`PLAYFIELD_MAX_SIDE_PX`] on the longer side and the title is cut to 48
//! characters.

use super::layout::{background, layout_seed, text_clipped};
use super::{
    BLACK, ColorType, Image, PLAYFIELD_MAX_SIDE_PX, WHITE, display_text, mix, palette_color,
    readable,
};
use crate::TableMeta;
use crate::fonts::{BitmapFont, FONT_5X7, FONT_8X16};
use crate::rng::Pcg32;
use pin_core::fmath::{max_f64, min_f64};
mod cards;
use pin_core::schema::{CabinetGeometry, Theme};

/// (stable id, bundle path) of every cabinet art surface, in manifest order.
pub const CABINET_ART: &[(&str, &str)] = &[
    ("img_cabinet_side_left", "art/cabinet/side_left.png"),
    ("img_cabinet_side_right", "art/cabinet/side_right.png"),
    ("img_cabinet_front", "art/cabinet/front.png"),
    ("img_backbox_side_left", "art/backbox/side_left.png"),
    ("img_backbox_side_right", "art/backbox/side_right.png"),
    ("img_backbox_speaker_panel", "art/backbox/speaker_panel.png"),
    ("img_cabinet_coin_door", "art/cabinet/coin_door.png"),
    ("img_cabinet_blade_left", "art/cabinet/blade_left.png"),
    ("img_cabinet_blade_right", "art/cabinet/blade_right.png"),
    ("img_apron_score", "art/apron/score.png"),
    ("img_apron_instructions", "art/apron/instructions.png"),
];

/// Height of the inside art blade images, mm (their length is the body's).
pub const BLADE_ART_HEIGHT_MM: f32 = 150.0;

/// Height of each apron card, mm (each is half the body's inner width wide).
pub const APRON_CARD_HEIGHT_MM: f32 = 100.0;

/// The heading of the score card (drawn above the title).
pub const APRON_SCORE_HEADING: &str = "SCORE";

/// The lines of the instruction card (drawn below the title).
pub const APRON_INSTRUCTION_LINES: &[&str] = &["PRESS START", "FLIPPERS FLIP", "HIT THE LIT SHOTS"];

/// Most characters of the title drawn on the art (as the playfield).
const TITLE_CHARS: usize = 48;

/// PCG stream of each surface, in [`CABINET_ART`] order (ASCII tags:
/// `cab_sl`, `cab_sr`, `cab_fr`, `box_sl`, `box_sr`, `box_sp`, `cab_cd`,
/// `cab_bl`, `cab_br`, `apr_sc`, `apr_in`).
const STREAMS: [u64; 11] = [
    0x6361_625f_736c,
    0x6361_625f_7372,
    0x6361_625f_6672,
    0x626f_785f_736c,
    0x626f_785f_7372,
    0x626f_785f_7370,
    0x6361_625f_6364,
    0x6361_625f_626c,
    0x6361_625f_6272,
    0x6170_725f_7363,
    0x6170_725f_696e,
];

/// Which side of the machine a left/right surface is on (player's view).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Left,
    Right,
}

/// A surface of [`CABINET_ART`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Surface {
    CabinetSide(Side),
    CabinetFront,
    BackboxSide(Side),
    SpeakerPanel,
    CoinDoor,
    Blade(Side),
    ApronScore,
    ApronInstructions,
}

/// The surface of `id` and its index in [`CABINET_ART`].
fn surface(id: &str) -> Option<(usize, Surface)> {
    let i = CABINET_ART.iter().position(|(k, _)| *k == id)?;
    let s = match i {
        0 => Surface::CabinetSide(Side::Left),
        1 => Surface::CabinetSide(Side::Right),
        2 => Surface::CabinetFront,
        3 => Surface::BackboxSide(Side::Left),
        4 => Surface::BackboxSide(Side::Right),
        5 => Surface::SpeakerPanel,
        6 => Surface::CoinDoor,
        7 => Surface::Blade(Side::Left),
        8 => Surface::Blade(Side::Right),
        9 => Surface::ApronScore,
        _ => Surface::ApronInstructions,
    };
    Some((i, s))
}

/// A dimension in mm: not finite or below 1 mm counts as 1 mm.
fn dim(v: f64) -> f64 {
    if v.is_finite() && v >= 1.0 { v } else { 1.0 }
}

/// `(width, height)` of `surface` in mm, each finite and at least 1.
fn surface_mm(cab: &CabinetGeometry, surface: Surface) -> (f64, f64) {
    let f = f64::from;
    let (b, bb, cd) = (&cab.body, &cab.backbox, &cab.controls.coin_door);
    match surface {
        Surface::CabinetSide(_) => {
            let (fh, rh) = (dim(f(b.front_height)), dim(f(b.rear_height)));
            (dim(f(b.length)), if fh > rh { fh } else { rh })
        }
        Surface::CabinetFront => (dim(f(b.width)), dim(f(b.front_height))),
        Surface::BackboxSide(_) => (dim(f(bb.depth)), dim(f(bb.height))),
        Surface::SpeakerPanel => (dim(f(bb.width)), dim(f(bb.speaker_panel_height))),
        Surface::CoinDoor => (dim(f(cd.width)), dim(f(cd.height))),
        Surface::Blade(_) => (dim(f(b.length)), f(BLADE_ART_HEIGHT_MM)),
        Surface::ApronScore | Surface::ApronInstructions => (
            dim((f(b.width) - 2.0 * f(b.wall_thickness)) / 2.0),
            f(APRON_CARD_HEIGHT_MM),
        ),
    }
}

/// The coin door's box `[x0, y0, x1, y1]` on the cabinet front image
/// (`w` x `h` pixels at `s` px/mm): centred on the body's centre line at
/// the door's `x` offset, its `z` measured up from the body bottom.
fn door_px(cab: &CabinetGeometry, w: u32, h: u32, s: f64) -> [i64; 4] {
    let cd = &cab.controls.coin_door;
    let f = f64::from;
    let (w, h) = (f64::from(w), f64::from(h));
    let px = |v: f64, hi: f64| -> i64 {
        if v.is_finite() {
            libm::round(v.clamp(0.0, hi)) as i64
        } else {
            0
        }
    };
    let (cx, cz) = (f(cd.centre[0]) * s + w / 2.0, f(cd.centre[2]) * s);
    let (hw, hh) = (f(cd.width) * s / 2.0, f(cd.height) * s / 2.0);
    [
        px(cx - hw, w),
        px(h - (cz + hh), h),
        px(cx + hw, w),
        px(h - (cz - hh), h),
    ]
}

/// Pixel size and px/mm scale of a `w_mm` × `h_mm` surface.
fn pixel_size(w_mm: f64, h_mm: f64) -> (u32, u32, f64) {
    let cap = f64::from(PLAYFIELD_MAX_SIDE_PX);
    let longest = if w_mm > h_mm { w_mm } else { h_mm };
    let s = if longest > cap { cap / longest } else { 1.0 };
    let px = |v: f64| -> u32 {
        let r = libm::round(v * s);
        if r.is_finite() {
            r.clamp(1.0, cap) as u32
        } else {
            1
        }
    };
    (px(w_mm), px(h_mm), s)
}

/// Pixel size of surface `id` for `cabinet`; `None` for an unknown id.
///
/// Surface sizes in mm (width × height):
///
/// | ids | size |
/// |---|---|
/// | `img_cabinet_side_left`, `img_cabinet_side_right` | `body.length` × max(`body.front_height`, `body.rear_height`) |
/// | `img_cabinet_front` | `body.width` × `body.front_height` |
/// | `img_backbox_side_left`, `img_backbox_side_right` | `backbox.depth` × `backbox.height` |
/// | `img_backbox_speaker_panel` | `backbox.width` × `backbox.speaker_panel_height` |
/// | `img_cabinet_coin_door` | `controls.coin_door.width` × `controls.coin_door.height` |
/// | `img_cabinet_blade_left`, `img_cabinet_blade_right` | `body.length` × [`BLADE_ART_HEIGHT_MM`] |
/// | `img_apron_score`, `img_apron_instructions` | (`body.width` − 2 `body.wall_thickness`) / 2 × [`APRON_CARD_HEIGHT_MM`] |
///
/// A dimension that is not finite or below 1 mm counts as 1 mm. The scale is
/// 1 px/mm, or `PLAYFIELD_MAX_SIDE_PX / longer side` when the longer side
/// exceeds [`PLAYFIELD_MAX_SIDE_PX`] mm; each side is `round(mm × scale)`,
/// at least 1 and at most [`PLAYFIELD_MAX_SIDE_PX`].
pub fn cabinet_art_size_px(cabinet: &CabinetGeometry, id: &str) -> Option<(u32, u32)> {
    let (_, s) = surface(id)?;
    let (w, h) = surface_mm(cabinet, s);
    let (pw, ph, _) = pixel_size(w, h);
    Some((pw, ph))
}

/// The colours every surface draws with.
#[derive(Clone, Copy)]
struct Pal {
    c0: [u8; 3],
    c1: [u8; 3],
    c2: [u8; 3],
    /// An accent in palette entry 1's hue that reads on the middle of the
    /// background gradient.
    hi: [u8; 3],
}

fn pal(meta: &TableMeta) -> Pal {
    let (c0, c1, c2) = (
        palette_color(meta, 0),
        palette_color(meta, 1),
        palette_color(meta, 2),
    );
    // The background gradient's ends (layout::background).
    let back = mix(c0, c2, 60);
    let front = mix(c0, BLACK, 60);
    let mid = mix(back, front, 128);
    Pal {
        c0,
        c1,
        c2,
        hi: readable(mix(c1, WHITE, 96), mid),
    }
}

/// `v` pixels, rounded and saturated (non-finite: 0).
fn to_px(v: f64) -> i64 {
    let r = libm::round(v);
    if r.is_finite() {
        r.clamp(-1.0e15, 1.0e15) as i64
    } else {
        0
    }
}

/// `frac` of `n` pixels (rounded), at least `min`.
fn part(n: i64, frac: f64, min: i64) -> i64 {
    to_px(n as f64 * frac).max(min)
}

/// The art for surface `id` of [`CABINET_ART`]; `None` for an unknown id.
/// Never panics. See the [module docs](self) for the theme, size and
/// orientation rules.
pub fn cabinet_art(
    meta: &TableMeta,
    theme: &Theme,
    cabinet: &CabinetGeometry,
    id: &str,
) -> Option<Image> {
    cabinet_print(meta, theme, cabinet, id, false)
}

pub(crate) fn cabinet_print(
    meta: &TableMeta,
    theme: &Theme,
    cabinet: &CabinetGeometry,
    id: &str,
    high: bool,
) -> Option<Image> {
    let (index, surf) = surface(id)?;
    let (w_mm, h_mm) = surface_mm(cabinet, surf);
    let (w, h, s) = pixel_size(w_mm, h_mm);
    let title = display_text_cut(&theme.title);
    let look = super::look::Look::of(theme);
    // The styled hands apply their own case rule to the theme's title.
    let mark_title = if look.title == super::look::Hand::Legacy {
        title.as_str()
    } else {
        theme.title.as_str()
    };
    let trim = |img: &mut Image, p: Pal| match look.house() {
        Some(house) => super::look::trim::frame(img, house, [p.c0, p.c1, p.c2]),
        None => frame(img, p),
    };
    let score = matches!(surf, Surface::ApronScore);
    if matches!(surf, Surface::ApronScore | Surface::ApronInstructions)
        && let Some(mut print) =
            cards::styled_proof(&title, &theme.motif, look.card, score, w, h, high)
    {
        trim(&mut print, pal(meta));
        return Some(print);
    }
    if matches!(surf, Surface::ApronScore | Surface::ApronInstructions)
        && let Some(mut print) = cards::proof(
            &title,
            &theme.motif,
            matches!(surf, Surface::ApronScore),
            w,
            h,
            high,
        )
    {
        // Apply the cabinet trim after typesetting and any reduction
        // so each stroke retains the exact authored ink at either density.
        frame(&mut print, pal(meta));
        return Some(print);
    }
    let mut rng = Pcg32::new(layout_seed(meta, &theme.motif), STREAMS[index]);
    let mut img = Image::new(w, h, ColorType::Rgb);
    background(&mut img, meta, &theme.motif, s, &mut rng);
    let p = pal(meta);

    let print = super::poster::Print::for_motif(&theme.motif);
    match surf {
        Surface::CabinetSide(side) => {
            let b = &cabinet.body;
            let (fh, rh) = (
                dim(f64::from(b.front_height)),
                dim(f64::from(b.rear_height)),
            );
            if let Some(print) = print {
                print.side(&mut img, meta, mark_title, side == Side::Left, look);
            } else {
                cabinet_side(&mut img, &mut rng, p, &title, side, fh * s, rh * s);
            }
        }
        Surface::CabinetFront => match (print, look.house()) {
            (Some(print), Some(_)) => {
                let door = door_px(cabinet, w, h, s);
                print.front(&mut img, meta, mark_title, look, door)
            }
            _ => cabinet_front(&mut img, &mut rng, p, &title),
        },
        Surface::BackboxSide(side) => match (print, look.house()) {
            (Some(print), Some(_)) => {
                print.backbox(&mut img, meta, mark_title, side == Side::Left, look)
            }
            _ => backbox_side(&mut img, &mut rng, p, &title, side),
        },
        Surface::SpeakerPanel if print.is_some() => {
            // The cones and grille rings are physical parts. Keep the ink
            // between them clear of trompe-l'oeil copies.
            img.fill_rect(0, 0, w.into(), h.into(), mix(p.c0, BLACK, 162), 218);
            // A flat palette can make the upper keyline disappear
            // into the grille. Use bright metal on this dark panel
            // when none of the three inks separates from the others.
            // The outer trim still reproduces all three inks exactly.
            let inks = [p.c0, p.c1, p.c2].map(super::luma);
            let spread = inks[0].max(inks[1]).max(inks[2]) - inks[0].min(inks[1]).min(inks[2]);
            let upper = if spread < 16 { WHITE } else { p.c2 };
            for (y, ink) in [(8, upper), (i64::from(h) - 10, p.hi)] {
                img.fill_rect(0, y, w.into(), y + 2, ink, 255);
            }
        }
        Surface::SpeakerPanel => speaker_panel(&mut img, &mut rng, p),
        Surface::CoinDoor => coin_door(&mut img, &mut rng, p),
        Surface::Blade(side) => blade(&mut img, &mut rng, p, side),
        Surface::ApronScore => apron_card(
            &mut img,
            &mut rng,
            p,
            &[APRON_SCORE_HEADING],
            &[title.as_str()],
        ),
        Surface::ApronInstructions => apron_card(
            &mut img,
            &mut rng,
            p,
            &[title.as_str()],
            APRON_INSTRUCTION_LINES,
        ),
    }
    trim(&mut img, p);
    Some(img)
}

/// The title as drawn: upper-cased, at most [`TITLE_CHARS`] characters.
fn display_text_cut(title: &str) -> String {
    // display_text cuts at the same length; cut first so a huge title is
    // never copied whole.
    let end = title
        .char_indices()
        .nth(TITLE_CHARS)
        .map_or(title.len(), |(i, _)| i);
    display_text(&title[..end])
}

/// Width, height (pixels) of `lines` in `font` at scale 1 with `gap` rows
/// between lines.
fn block_size(font: &BitmapFont, lines: &[&str], gap: u64) -> (u64, u64) {
    let w = lines
        .iter()
        .map(|l| u64::from(font.text_width(l)))
        .max()
        .unwrap_or(0);
    let n = lines.len() as u64;
    (w, n * u64::from(font.height()) + n.saturating_sub(1) * gap)
}

/// Largest scale in `1..=max` at which `lines` fit `bw` × `bh` (1 if none).
fn block_scale(font: &BitmapFont, lines: &[&str], bw: i64, bh: i64, max: u32) -> u32 {
    let (lw, lh) = block_size(font, lines, 2);
    let (bw, bh) = (bw.max(0) as u64, bh.max(0) as u64);
    (1..=max.max(1))
        .rev()
        .find(|&s| lw * u64::from(s) <= bw && lh * u64::from(s) <= bh)
        .unwrap_or(1)
}

/// Draws `lines` (each centred) as a block centred in the box
/// `[x0, y0, x1, y1)` at the largest scale `<= max` that fits (1 when none
/// fits: the text is then clipped). Returns the scale.
#[allow(clippy::too_many_arguments)]
fn text_block(
    img: &mut Image,
    font: &BitmapFont,
    lines: &[&str],
    bx: [i64; 4],
    max: u32,
    fg: [u8; 3],
    outline: [u8; 3],
) -> u32 {
    let (bw, bh) = (bx[2] - bx[0], bx[3] - bx[1]);
    let scale = block_scale(font, lines, bw, bh, max);
    let s = i64::from(scale);
    let (_, lh) = block_size(font, lines, 2);
    let total = i64::try_from(lh).unwrap_or(i64::MAX / 4).saturating_mul(s);
    let mut y = bx[1] + (bh - total) / 2;
    for l in lines {
        if l.is_empty() {
            y += (i64::from(font.height()) + 2) * s;
            continue;
        }
        let tw = i64::from(font.text_width(l)).saturating_mul(s);
        let x = bx[0] + ((bw - tw) / 2).max(0);
        text_clipped(img, font, l, x, y, scale, fg, outline);
        y += (i64::from(font.height()) + 2) * s;
    }
    scale
}

/// `words` filled greedily into lines of at most `limit` characters (a
/// longer word gets a line of its own).
fn fill(words: &[&str], limit: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut len = 0;
    for w in words {
        let wl = w.chars().count();
        if !line.is_empty() && len + 1 + wl > limit {
            lines.push(core::mem::take(&mut line));
            len = 0;
        }
        if !line.is_empty() {
            line.push(' ');
            len += 1;
        }
        line.push_str(w);
        len += wl;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// `text` wrapped at spaces into at most `n` lines with the longest line as
/// short as possible.
fn wrap(text: &str, n: usize) -> Vec<String> {
    let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
    let longest = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
    let total = text.chars().count();
    (longest..=total.max(longest))
        .map(|limit| fill(&words, limit))
        .find(|lines| lines.len() <= n.max(1))
        .unwrap_or_else(|| fill(&words, usize::MAX))
}

/// Whether `lines` fit `bw` × `bh` at `scale`.
fn block_fits(font: &BitmapFont, lines: &[&str], bw: i64, bh: i64, scale: u32) -> bool {
    let (lw, lh) = block_size(font, lines, 2);
    let s = u64::from(scale);
    lw * s <= bw.max(0) as u64 && lh * s <= bh.max(0) as u64
}

/// The title in the box: wrapped at spaces into one to four lines, the
/// wrapping that fits at the largest scale (fewer lines on a tie; when none
/// fits, one line, clipped).
fn title_text(img: &mut Image, title: &str, bx: [i64; 4], max: u32, fg: [u8; 3]) {
    if title.trim().is_empty() || bx[2] <= bx[0] || bx[3] <= bx[1] {
        return;
    }
    let (bw, bh) = (bx[2] - bx[0], bx[3] - bx[1]);
    let mut best: Option<(u32, Vec<String>)> = None;
    for n in 1..=4 {
        let lines = wrap(title, n);
        if lines.len() != n {
            break;
        }
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let scale = block_scale(FONT_8X16, &refs, bw, bh, max);
        if block_fits(FONT_8X16, &refs, bw, bh, scale)
            && best.as_ref().is_none_or(|(b, _)| scale > *b)
        {
            best = Some((scale, lines));
        }
    }
    let lines = best.map_or_else(|| vec![title.trim().to_owned()], |(_, l)| l);
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    text_block(img, FONT_8X16, &refs, bx, max, fg, BLACK);
}

/// A black band at [`super::layout::TITLE_BAND_ALPHA`] across the image over
/// rows `[y0, y1)` and the title in it.
fn title_band(img: &mut Image, p: Pal, title: &str, y0: i64, y1: i64, margin: i64) {
    let w = i64::from(img.width);
    img.fill_rect(0, y0, w, y1, BLACK, super::layout::TITLE_BAND_ALPHA);
    let pad = ((y1 - y0) / 10).max(1);
    title_text(
        img,
        title,
        [margin, y0 + pad, w - margin, y1 - pad],
        16,
        readable(p.c1, BLACK),
    );
}

/// 6 to 11 random rings (as on the translite), alternately in palette
/// entries 1 and 2 and the accent.
fn sparkles(img: &mut Image, rng: &mut Pcg32, p: Pal, alpha: u8) {
    let (w, h) = (img.width, img.height);
    let rmax = (w.min(h) / 10).max(2);
    let n = 6 + rng.below(6);
    for i in 0..n {
        let x = i64::from(rng.below(w));
        let y = i64::from(rng.below(h));
        let r = 2 + i64::from(rng.below(rmax));
        let col = [p.c1, p.c2, p.hi][i as usize % 3];
        img.circle(x, y, r, (r / 5).max(1), col, alpha);
    }
}

/// The trim frame: three nested strokes in exactly palette entries 0, 1 and
/// 2, each `min(w, h) / 96` (at least 1) pixels wide.
fn frame(img: &mut Image, p: Pal) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    let t = (w.min(h) / 96).max(1);
    for (k, col) in [p.c0, p.c1, p.c2].into_iter().enumerate() {
        let i = k as i64 * t;
        let (x0, y0, x1, y1) = (i, i, w - i, h - i);
        if x0 >= x1 || y0 >= y1 {
            break;
        }
        img.fill_rect(x0, y0, x1, y0 + t, col, 255);
        img.fill_rect(x0, y1 - t, x1, y1, col, 255);
        img.fill_rect(x0, y0, x0 + t, y1, col, 255);
        img.fill_rect(x1 - t, y0, x1, y1, col, 255);
    }
}

/// Cabinet side: the wall runs from `front_px` high at the front to
/// `rear_px` at the rear (pixels); the image is as tall as the higher end.
fn cabinet_side(
    img: &mut Image,
    rng: &mut Pcg32,
    p: Pal,
    title: &str,
    side: Side,
    front_px: f64,
    rear_px: f64,
) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    let hf = h as f64;
    // Seen from outside, the right side has the front at the image's left.
    let front_left = side == Side::Right;
    let span = (w - 1).max(1) as f64;
    // Row of the wall top in column x.
    let top = |x: i64| -> i64 {
        let r = x as f64 / span;
        let rear = if front_left { r } else { 1.0 - r };
        let wall = front_px + (rear_px - front_px) * rear;
        to_px(hf - wall).clamp(0, h)
    };
    sparkles(img, rng, p, 110);
    let cut = mix(p.c0, BLACK, 170);
    let hm = max_f64(min_f64(min_f64(front_px, rear_px), hf), 1.0);
    let hm_i = to_px(hm).max(1);
    let bands = [(0.06, 0.035, p.c1), (0.12, 0.06, p.hi), (0.21, 0.035, p.c2)];
    for x in 0..w {
        let t = top(x);
        img.fill_rect(x, 0, x + 1, t, cut, 255);
        for (off, thick, col) in bands {
            let y0 = t + part(hm_i, off, 1);
            img.fill_rect(x, y0, x + 1, y0 + part(hm_i, thick, 1), col, 255);
        }
    }
    let y0 = h - part(hm_i, 0.70, 1);
    let y1 = h - part(hm_i, 0.25, 0);
    title_band(img, p, title, y0, y1, part(w, 0.06, 2));
}

/// Cabinet front: accent bands top and bottom, edge stripes and the title.
fn cabinet_front(img: &mut Image, rng: &mut Pcg32, p: Pal, title: &str) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    sparkles(img, rng, p, 110);
    for (y, col) in [(0.07, p.c1), (0.88, p.c2)] {
        let y0 = part(h, y, 0);
        img.fill_rect(0, y0, w, y0 + part(h, 0.03, 1), col, 255);
    }
    let y0 = part(h, 0.11, 0);
    img.fill_rect(0, y0, w, y0 + part(h, 0.05, 1), p.hi, 255);
    let y0 = part(h, 0.82, 0);
    img.fill_rect(0, y0, w, y0 + part(h, 0.05, 1), p.hi, 255);
    let sw = part(w, 0.04, 1);
    img.fill_rect(part(w, 0.03, 0), 0, part(w, 0.03, 0) + sw, h, p.c1, 200);
    img.fill_rect(
        w - part(w, 0.03, 0) - sw,
        0,
        w - part(w, 0.03, 0),
        h,
        p.c1,
        200,
    );
    title_band(
        img,
        p,
        title,
        part(h, 0.20, 0),
        part(h, 0.48, 1),
        part(w, 0.09, 2),
    );
}

/// Backbox side: vertical bands along the front edge and the title near the
/// top.
fn backbox_side(img: &mut Image, rng: &mut Pcg32, p: Pal, title: &str, side: Side) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    sparkles(img, rng, p, 110);
    // Seen from outside, the left side has the front at the image's right.
    let front_right = side == Side::Left;
    for (off, thick, col) in [(0.06, 0.04, p.c1), (0.13, 0.08, p.hi), (0.24, 0.04, p.c2)] {
        let (a, b) = (part(w, off, 1), part(w, off + thick, 2));
        let (x0, x1) = if front_right { (w - b, w - a) } else { (a, b) };
        img.fill_rect(x0, 0, x1, h, col, 255);
    }
    // A diagonal accent from the rear top toward the front bottom.
    let t = part(w, 0.03, 1);
    let (xa, xb) = if front_right { (0, w) } else { (w, 0) };
    img.line(xa, part(h, 0.55, 0), xb, part(h, 0.85, 0), t, p.c1, 200);
    let m = part(w, 0.06, 2);
    let (x0, x1) = if front_right {
        (m, w - part(w, 0.30, 2))
    } else {
        (part(w, 0.30, 2), w - m)
    };
    let (y0, y1) = (part(h, 0.10, 0), part(h, 0.34, 1));
    img.fill_rect(
        x0 - 2,
        y0,
        x1 + 2,
        y1,
        BLACK,
        super::layout::TITLE_BAND_ALPHA,
    );
    title_text(
        img,
        title,
        [x0, y0 + 2, x1, y1 - 2],
        16,
        readable(p.c1, BLACK),
    );
}

/// Speaker panel: two grilles of concentric rings and a level-meter strip
/// between them.
fn speaker_panel(img: &mut Image, rng: &mut Pcg32, p: Pal) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    sparkles(img, rng, p, 110);
    let r = (to_px(h as f64 * 0.42)).min(to_px(w as f64 * 0.2)).max(1);
    let cone = mix(p.c0, BLACK, 170);
    for cx in [w / 4, w - w / 4] {
        let cy = h / 2;
        img.circle(cx, cy, r, 0, cone, 255);
        let gap = (r / 7).max(2);
        let mut k = 0;
        let mut rr = r - gap;
        while rr > gap {
            let col = if k % 2 == 0 { p.hi } else { p.c2 };
            img.circle(cx, cy, rr, (gap / 3).max(1), col, 255);
            rr -= gap;
            k += 1;
        }
        img.circle(cx, cy, r, (r / 10).max(1), p.c1, 255);
        img.circle(cx, cy, (r / 6).max(1), 0, p.c1, 255);
    }
    // Level meter: random bar heights between the grilles.
    let (mx0, mx1) = (
        w / 4 + r + part(w, 0.03, 1),
        w - w / 4 - r - part(w, 0.03, 1),
    );
    let bars = 9i64;
    let bw = ((mx1 - mx0) / (2 * bars)).max(1);
    for i in 0..bars {
        let x = mx0 + i * 2 * bw;
        if x + bw > mx1 {
            break;
        }
        let bh = part(h, 0.1, 1) + i64::from(rng.below((h as u32 / 2).max(1)));
        let col = if i % 3 == 2 { p.c2 } else { p.hi };
        img.fill_rect(x, h / 2 - bh / 2, x + bw, h / 2 + bh / 2, col, 230);
    }
}

/// Coin door: the door plate, two coin slots with lit price windows and a
/// lit-button outline.
fn coin_door(img: &mut Image, rng: &mut Pcg32, p: Pal) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    let (mx, my) = (part(w, 0.08, 1), part(h, 0.06, 1));
    let plate = mix(p.c0, BLACK, 150);
    img.fill_rect(mx, my, w - mx, h - my, plate, 255);
    let t = part(w.min(h), 0.02, 1);
    for (x0, y0, x1, y1) in [
        (mx, my, w - mx, my + t),
        (mx, h - my - t, w - mx, h - my),
        (mx, my, mx + t, h - my),
        (w - mx - t, my, w - mx, h - my),
    ] {
        img.fill_rect(x0, y0, x1, y1, p.c1, 255);
    }
    // Two coin slots.
    let sw = part(w, 0.2, 2);
    for cx in [part(w, 0.32, 1), w - part(w, 0.32, 1)] {
        let (x0, x1) = (cx - sw / 2, cx + sw / 2);
        let (y0, y1) = (part(h, 0.16, 1), part(h, 0.48, 2));
        img.fill_rect(x0, y0, x1, y1, mix(p.c2, BLACK, 80), 255);
        img.fill_rect(x0, y0, x1, y0 + t, p.c2, 255);
        img.fill_rect(x0, y1 - t, x1, y1, p.c2, 255);
        // Lit price window.
        let wy = y0 + (y1 - y0) / 8;
        img.fill_rect(x0 + sw / 6, wy, x1 - sw / 6, wy + (y1 - y0) / 5, p.hi, 255);
        // The slot itself.
        let (sx, sy0, sy1) = (part(w, 0.015, 1), y0 + (y1 - y0) / 2, y1 - (y1 - y0) / 8);
        img.fill_rect(cx - sx, sy0, cx + sx, sy1, BLACK, 255);
        img.fill_rect(cx - sx - t, sy0 - t, cx + sx + t, sy0, p.hi, 255);
    }
    // Lit-button outline.
    let r = part(w.min(h), 0.11, 2);
    let (cx, cy) = (w / 2, part(h, 0.70, 1));
    img.circle(cx, cy, r, 0, mix(p.c1, WHITE, 80), 200);
    img.circle(cx, cy, r, (r / 4).max(1), p.hi, 255);
    img.circle(cx, cy, r + 2 * t, t, p.c2, 255);
    // Highlights on the plate.
    sparkles(img, rng, p, 60);
}

/// Inside art blade: pinstripes and arrows pointing to the rear (the
/// direction of play).
fn blade(img: &mut Image, rng: &mut Pcg32, p: Pal, side: Side) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    sparkles(img, rng, p, 110);
    for (y, col) in [(0.08, p.c1), (0.88, p.c2)] {
        let y0 = part(h, y, 0);
        img.fill_rect(0, y0, w, y0 + part(h, 0.05, 1), col, 255);
    }
    // Seen from the playfield, the left blade has the front at the image's
    // left: its arrows point right; the right blade's point left.
    let dir: i64 = if side == Side::Left { 1 } else { -1 };
    let half = part(h, 0.26, 1);
    let thick = part(h, 0.10, 1);
    let step = part(h, 0.6, 2);
    let mut x = i64::from(rng.below(step.clamp(1, i64::from(u32::MAX)) as u32));
    let cy = h / 2;
    let mut k = 0;
    while x < w + half {
        let tip = if dir > 0 { x } else { w - 1 - x };
        let col = if k % 2 == 0 { p.hi } else { p.c1 };
        for dy in -half..=half {
            let back = tip - dir * dy.abs();
            let (a, b) = if dir > 0 {
                (back - thick, back)
            } else {
                (back + 1, back + 1 + thick)
            };
            img.fill_rect(a, cy + dy, b, cy + dy + 1, col, 255);
        }
        x += step;
        k += 1;
    }
}

/// An apron card: a dark card panel with `heading` (large) above `lines`
/// (small), separated by a stroke in palette entry 2.
fn apron_card(img: &mut Image, rng: &mut Pcg32, p: Pal, heading: &[&str], lines: &[&str]) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    sparkles(img, rng, p, 110);
    let m = (w.min(h) / 12).max(1);
    let panel = mix(p.c0, BLACK, 150);
    img.fill_rect(m, m, w - m, h - m, panel, 235);
    let t = (w.min(h) / 50).max(1);
    let (x0, y0, x1, y1) = (m, m, w - m, h - m);
    img.fill_rect(x0, y0, x1, y0 + t, p.hi, 255);
    img.fill_rect(x0, y1 - t, x1, y1, p.hi, 255);
    img.fill_rect(x0, y0, x0 + t, y1, p.hi, 255);
    img.fill_rect(x1 - t, y0, x1, y1, p.hi, 255);
    let pad = 2 * t + (w.min(h) / 25).max(1);
    let (ix0, iy0, ix1, iy1) = (x0 + pad, y0 + pad, x1 - pad, y1 - pad);
    if ix1 <= ix0 || iy1 <= iy0 {
        return;
    }
    let ih = iy1 - iy0;
    let split = iy0 + ih * 2 / 5;
    let heading: Vec<&str> = heading.iter().copied().filter(|l| !l.is_empty()).collect();
    text_block(
        img,
        FONT_8X16,
        &heading,
        [ix0, iy0, ix1, split - t],
        6,
        readable(p.c1, panel),
        BLACK,
    );
    img.fill_rect(ix0, split - t / 2 - 1, ix1, split + t / 2 + 1, p.c2, 255);
    text_block(
        img,
        FONT_5X7,
        lines,
        [ix0, split + t + 1, ix1, iy1],
        6,
        readable(mix(p.c2, WHITE, 140), panel),
        BLACK,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::schema::cabinet::preset_ids;
    use std::collections::BTreeMap;

    fn theme(title: &str, motif: &str) -> Theme {
        Theme {
            title: title.into(),
            palette: Vec::new(),
            motif: motif.into(),
            fonts: BTreeMap::new(),
        }
    }

    fn apex() -> TableMeta {
        TableMeta {
            title: "Apex Circuit".into(),
            palette: vec![[0x0b, 0x13, 0x2b], [0x1c, 0x25, 0x41], [0xff, 0x6b, 0x35]],
            seed: 0,
        }
    }

    #[test]
    fn reference_aprons_have_distinct_deterministic_prints() {
        let cab = CabinetGeometry::preset("classic_standard").unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for (title, motif) in [
            ("Sky Deck", "dots"),
            ("Grey Box", "geometric"),
            ("Feature Lab", "atomic"),
            ("Apex Circuit", "circuit"),
        ] {
            for id in ["img_apron_score", "img_apron_instructions"] {
                let print = || {
                    cabinet_art(&apex(), &theme(title, motif), &cab, id)
                        .unwrap()
                        .data
                };
                let stock = print();
                assert_eq!(stock, print());
                assert!(
                    stock
                        .chunks_exact(3)
                        .filter(|rgb| *rgb == [252, 244, 220])
                        .count()
                        > 8000
                );
                assert!(seen.insert(stock));
            }
        }
    }

    #[test]
    fn stock_cards_retain_theme_trim_at_both_densities() {
        let cab = CabinetGeometry::preset("classic_standard").unwrap();
        let meta = TableMeta {
            palette: vec![[7, 13, 19], [43, 81, 52], [93, 11, 111]],
            ..apex()
        };
        for (title, motif) in [
            ("Apex Circuit", "circuit"),
            ("Night Post", "night_post"),
            ("Deep Current", "deep_current"),
        ] {
            for id in ["img_apron_score", "img_apron_instructions"] {
                for high in [false, true] {
                    let print = cabinet_print(&meta, &theme(title, motif), &cab, id, high).unwrap();
                    let stroke = if high { 4 } else { 1 };
                    let w = print.width as usize;
                    let h = print.height as usize;
                    assert_eq!((w, h), (261 * stroke, 100 * stroke));
                    for d in 0..3 * stroke {
                        let ink = meta.palette[d / stroke];
                        for (x, y) in [
                            (w / 2, d),
                            (w / 2, h - 1 - d),
                            (d, h / 2),
                            (w - 1 - d, h / 2),
                        ] {
                            let i = 3 * (x + w * y);
                            assert_eq!(print.data[i..i + 3], ink, "{title} {id} at {x},{y}");
                        }
                    }
                }
            }
        }
    }

    fn std_luma(img: &Image) -> f64 {
        let n = (img.data.len() / 3) as f64;
        let l: Vec<f64> = img
            .data
            .chunks_exact(3)
            .map(|c| f64::from(super::super::luma([c[0], c[1], c[2]])))
            .collect();
        let mean = l.iter().sum::<f64>() / n;
        libm::sqrt(l.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n)
    }

    fn has(img: &Image, c: [u8; 3]) -> bool {
        img.data.chunks_exact(3).any(|p| p == c)
    }

    /// REQ-CAB-002: ids are unique, valid bundle paths and resolve to a
    /// surface; unknown ids are None.
    #[test]
    fn req_cab_002_ids_and_paths() {
        let cab = CabinetGeometry::preset("classic_standard").unwrap();
        let mut ids: Vec<&str> = CABINET_ART.iter().map(|(i, _)| *i).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 11);
        for (i, (id, path)) in CABINET_ART.iter().enumerate() {
            assert_eq!(surface(id).unwrap().0, i);
            assert!(path.starts_with("art/") && path.ends_with(".png"));
            assert!(cabinet_art_size_px(&cab, id).is_some());
        }
        assert!(surface("img_playfield").is_none());
        assert!(cabinet_art_size_px(&cab, "nope").is_none());
        assert!(cabinet_art(&apex(), &theme("x", "geometric"), &cab, "nope").is_none());
        let mut streams = STREAMS.to_vec();
        streams.sort_unstable();
        streams.dedup();
        assert_eq!(streams.len(), STREAMS.len());
    }

    /// REQ-CAB-002 (D-2): the size rule on `classic_standard`.
    #[test]
    fn req_cab_002_sizes_classic_standard() {
        let cab = CabinetGeometry::preset("classic_standard").unwrap();
        let want = [
            (1315, 605),
            (1315, 605),
            (560, 400),
            (250, 730),
            (250, 730),
            (730, 200),
            (300, 330),
            (1315, 150),
            (1315, 150),
            (261, 100),
            (261, 100),
        ];
        for ((id, _), want) in CABINET_ART.iter().zip(want) {
            assert_eq!(cabinet_art_size_px(&cab, id), Some(want), "{id}");
        }
    }

    /// REQ-CAB-002 (D-2): the 2048 cap and degenerate dimensions.
    #[test]
    fn req_cab_002_size_cap_and_degenerate() {
        assert_eq!(pixel_size(4096.0, 1000.0).0, 2048);
        assert_eq!(pixel_size(4096.0, 1000.0).1, 500);
        assert_eq!(pixel_size(1000.0, 3000.0).0, 683);
        assert_eq!(pixel_size(2048.0, 2048.0), (2048, 2048, 1.0));
        assert_eq!(pixel_size(1.0, 1.0e30).0, 1);
        assert_eq!(dim(f64::NAN), 1.0);
        assert_eq!(dim(f64::INFINITY), 1.0);
        assert_eq!(dim(-5.0), 1.0);
        assert_eq!(dim(0.5), 1.0);
        assert_eq!(dim(2.5), 2.5);
        let mut cab = CabinetGeometry::preset("classic_standard").unwrap();
        cab.body.length = f32::NAN;
        cab.body.front_height = f32::INFINITY;
        cab.body.rear_height = -3.0;
        cab.body.width = f32::MAX;
        assert_eq!(
            cabinet_art_size_px(&cab, "img_cabinet_side_left"),
            Some((1, 1))
        );
        assert_eq!(
            cabinet_art_size_px(&cab, "img_cabinet_front"),
            Some((2048, 1))
        );
        assert_eq!(
            cabinet_art_size_px(&cab, "img_cabinet_blade_left"),
            Some((1, 150))
        );
    }

    /// REQ-CAB-002 / F.3 item 2: every surface is non-uniform and contains
    /// palette entries 0, 1 and 2 exactly, also for flat palettes.
    #[test]
    fn req_cab_002_contrast_and_palette_for_extreme_palettes() {
        let cab = CabinetGeometry::preset("classic_standard").unwrap();
        let palettes: [Vec<[u8; 3]>; 6] = [
            vec![],
            vec![[0, 0, 0]],
            vec![[255, 255, 255]],
            vec![[128, 128, 128]; 3],
            vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]],
            apex().palette,
        ];
        for pal in palettes {
            let meta = TableMeta {
                palette: pal.clone(),
                ..apex()
            };
            for (id, _) in CABINET_ART {
                let img = cabinet_art(&meta, &theme("Apex Circuit", "dots"), &cab, id).unwrap();
                let sd = std_luma(&img);
                assert!(sd >= 15.0, "{id} {pal:?}: std {sd}");
                for i in 0..3 {
                    assert!(has(&img, palette_color(&meta, i)), "{id} {pal:?} {i}");
                }
            }
        }
    }

    /// REQ-CAB-002: the title box helpers split long titles and never fail
    /// on empty or huge text.
    #[test]
    fn req_cab_002_title_helpers() {
        assert_eq!(display_text_cut("abc"), "ABC");
        assert_eq!(display_text_cut(&"é".repeat(100)).chars().count(), 48);
        let mut img = Image::new(64, 64, ColorType::Rgb);
        title_text(&mut img, "", [0, 0, 64, 64], 4, WHITE);
        assert!(img.data.iter().all(|&v| v == 0));
        title_text(&mut img, "AB CD", [0, 0, 64, 64], 4, WHITE);
        assert!(img.data.contains(&255));
        assert_eq!(wrap("LUNAR LAGOON DELUXE", 1), ["LUNAR LAGOON DELUXE"]);
        assert_eq!(wrap("LUNAR LAGOON DELUXE", 2), ["LUNAR LAGOON", "DELUXE"]);
        assert_eq!(wrap("A  B", 2), ["A", "B"]);
        assert_eq!(wrap("ONEWORD", 2), ["ONEWORD"]);
        assert!(block_fits(FONT_5X7, &["AB", "CD"], 11, 16, 1));
        assert!(!block_fits(FONT_5X7, &["AB", "CD"], 10, 16, 1));
        let mut img = Image::new(8, 8, ColorType::Rgb);
        title_text(&mut img, &"W".repeat(48), [0, 0, 8, 8], 4, WHITE);
        title_text(&mut img, "X", [5, 5, 2, 2], 4, WHITE);
        assert_eq!(block_scale(FONT_5X7, &["AB"], 1000, 1000, 6), 6);
        assert_eq!(block_scale(FONT_5X7, &["AB"], 1, 1, 6), 1);
    }

    /// REQ-CAB-002: every preset draws every surface at its size.
    #[test]
    fn req_cab_002_presets_draw() {
        for preset in preset_ids() {
            let cab = CabinetGeometry::preset(preset).unwrap();
            for (id, _) in CABINET_ART {
                let img =
                    cabinet_art(&apex(), &theme("Apex Circuit", "circuit"), &cab, id).unwrap();
                assert_eq!(
                    Some((img.width, img.height)),
                    cabinet_art_size_px(&cab, id),
                    "{preset} {id}"
                );
                assert_eq!(img.color, ColorType::Rgb);
            }
        }
    }
}
