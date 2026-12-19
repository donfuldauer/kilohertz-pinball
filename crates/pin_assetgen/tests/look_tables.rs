//! Each themed table prints in its own look: lettering, insert labels,
//! apron cards and translite border differ from every other table's, stay
//! legible from the player's seat, and are drawn the same on every run.

use pin_assetgen::TableMeta;
use pin_assetgen::art::look::{Card, Hand, Look, specimen};
use pin_assetgen::art::{
    ColorType, Image, cabinet_art, layout::label_sizes, playfield_from_layout_hd,
};
use pin_core::schema::table::TableManifest;
use pin_core::schema::{CabinetGeometry, LayoutManifest, Theme};
use std::path::Path;

/// A themed table and the title and palette its `build.sh` passes.
struct Table {
    id: &'static str,
    dir: &'static str,
    title: &'static str,
    palette: &'static [u32],
}

const TABLES: [Table; 8] = [
    Table {
        id: "apex_circuit",
        dir: "apex_circuit",
        title: "Apex Circuit",
        palette: &[0x0b132b, 0x1c2541, 0xff6b35, 0x40c0ff, 0xffd040],
    },
    Table {
        id: "feature_lab",
        dir: "feature_lab",
        title: "Feature Lab",
        palette: &[0x0b1635, 0x30edd5, 0xffb703, 0xa885ff, 0xf3fbff],
    },
    Table {
        id: "sky_deck",
        dir: "sky_deck",
        title: "Sky Deck",
        palette: &[0x091532, 0x203973, 0x58e7ff, 0xae8cff, 0xffcc66],
    },
    Table {
        id: "penny_fair",
        dir: "generations/penny_fair",
        title: "Penny Fair",
        palette: &[0x532519, 0xf8da94, 0xaf3629],
    },
    Table {
        id: "bell_garden",
        dir: "generations/bell_garden",
        title: "Bell Garden",
        palette: &[0x164e44, 0xffefbb, 0xd44772],
    },
    Table {
        id: "solar_relay",
        dir: "generations/solar_relay",
        title: "Solar Relay",
        palette: &[0x301540, 0xffb418, 0xfe3425],
    },
    Table {
        id: "night_post",
        dir: "generations/night_post",
        title: "Night Post",
        palette: &[0x131634, 0xffc346, 0x31cde1],
    },
    Table {
        id: "deep_current",
        dir: "generations/deep_current",
        title: "Deep Current",
        palette: &[0x040e2a, 0x39ead8, 0xff613e],
    },
];

struct Loaded {
    id: &'static str,
    meta: TableMeta,
    layout: LayoutManifest,
    table: TableManifest,
}

impl Loaded {
    fn theme(&self) -> Theme {
        self.table.effective_theme()
    }
    /// The theme as it was before the per-table looks: no lettering,
    /// label, card or trim style asked for.
    fn before(&self) -> Theme {
        Theme {
            fonts: Default::default(),
            ..self.theme()
        }
    }
}

fn load(t: &Table) -> Loaded {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(t.dir);
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    // A generation's lamps and inserts live in geometry.toml, appended to
    // table.toml by its build script.
    let source = format!("{}\n{}", read("table.toml"), read("geometry.toml"));
    let table = TableManifest::from_toml_str(&source).unwrap_or_else(|e| panic!("{}: {e}", t.id));
    let layout = LayoutManifest::from_toml_str(&read("layout.toml")).unwrap();
    let meta = TableMeta {
        title: t.title.into(),
        palette: t
            .palette
            .iter()
            .map(|c| [(c >> 16) as u8, (c >> 8) as u8, *c as u8])
            .collect(),
        seed: 0,
    };
    Loaded {
        id: t.id,
        meta,
        layout,
        table,
    }
}

fn all() -> Vec<Loaded> {
    TABLES.iter().map(load).collect()
}

fn cabinet() -> CabinetGeometry {
    CabinetGeometry::preset(pin_assetgen::KIT_CABINET_PRESET).unwrap()
}

// ---------------------------------------------------------------------------
// Shape distance.
// ---------------------------------------------------------------------------

/// A binary picture.
#[derive(Clone)]
struct Bits {
    w: usize,
    h: usize,
    on: Vec<bool>,
}

impl Bits {
    fn from_fn(w: usize, h: usize, f: impl Fn(usize, usize) -> bool) -> Bits {
        let mut on = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                on.push(f(x, y));
            }
        }
        Bits { w, h, on }
    }

    /// The bounding box of the set pixels, scaled to `gw` x `gh` cells; a
    /// cell is set when at least half of its pixels are. Size-normalises
    /// the shape so only its form counts.
    fn normalised(&self, gw: usize, gh: usize) -> Bits {
        let (mut x0, mut y0, mut x1, mut y1) = (self.w, self.h, 0, 0);
        for y in 0..self.h {
            for x in 0..self.w {
                if self.on[y * self.w + x] {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x1 <= x0 || y1 <= y0 {
            return Bits::from_fn(gw, gh, |_, _| false);
        }
        let (bw, bh) = (x1 - x0, y1 - y0);
        Bits::from_fn(gw, gh, |gx, gy| {
            let (sx0, sx1) = (
                x0 + gx * bw / gw,
                x0 + ((gx + 1) * bw / gw).max(gx * bw / gw + 1),
            );
            let (sy0, sy1) = (
                y0 + gy * bh / gh,
                y0 + ((gy + 1) * bh / gh).max(gy * bh / gh + 1),
            );
            let (mut n, mut set) = (0, 0);
            for y in sy0..sy1.min(self.h) {
                for x in sx0..sx1.min(self.w) {
                    n += 1;
                    set += usize::from(self.on[y * self.w + x]);
                }
            }
            n > 0 && 2 * set >= n
        })
    }
}

/// 1 − intersection over union of two pictures of the same size.
fn distance(a: &Bits, b: &Bits) -> f64 {
    assert_eq!((a.w, a.h), (b.w, b.h));
    let (mut both, mut either) = (0usize, 0usize);
    for (x, y) in a.on.iter().zip(&b.on) {
        both += usize::from(*x && *y);
        either += usize::from(*x || *y);
    }
    if either == 0 {
        0.0
    } else {
        1.0 - both as f64 / either as f64
    }
}

fn rgb(img: &Image, x: usize, y: usize) -> [u8; 3] {
    let o = (y * img.width as usize + x) * 3;
    [img.data[o], img.data[o + 1], img.data[o + 2]]
}

fn luma(c: [u8; 3]) -> i32 {
    (299 * i32::from(c[0]) + 587 * i32::from(c[1]) + 114 * i32::from(c[2])) / 1000
}

/// The title specimens, set in every table's title lettering.
const SPECIMENS: [&str; 3] = ["ABCDEFGHIJKLM", "NOPQRSTUVWXYZ", "SPIN 0123456789"];

/// The wordmark rows of the translite mask, for each specimen.
fn title_bits(t: &Loaded, theme: &Theme) -> Vec<Bits> {
    let look = Look::of(theme);
    SPECIMENS
        .iter()
        .map(|text| {
            let img =
                specimen::title(&t.meta, theme, look, text, ColorType::Gray).expect("themed print");
            let w = img.width as usize;
            Bits::from_fn(w, 104, |x, y| img.data[y * w + x] >= 128).normalised(192, 24)
        })
        .collect()
}

/// A label for the same shot under the same lamp colour: its silhouette
/// (everything not black), its light parts (the text on a dark tag, or the
/// tag around dark text) and its lettering (the text ink alone).
fn label_bits(t: &Loaded, theme: &Theme) -> [Bits; 3] {
    let look = Look::of(theme);
    let stroke = [255, 200, 80];
    let img = specimen::label(&t.meta, look, "skill_loop", stroke);
    let (w, h) = (img.width as usize, img.height as usize);
    let fg = match look.house() {
        Some(house) => specimen::label_inks(house, stroke).0,
        None => [255, 255, 255],
    };
    let near = |c: [u8; 3]| (0..3).all(|i| (i32::from(c[i]) - i32::from(fg[i])).abs() <= 40);
    [
        Bits::from_fn(w, h, |x, y| rgb(&img, x, y) != [0, 0, 0]).normalised(96, 24),
        Bits::from_fn(w, h, |x, y| luma(rgb(&img, x, y)) >= 128).normalised(96, 24),
        Bits::from_fn(w, h, |x, y| near(rgb(&img, x, y))).normalised(96, 24),
    ]
}

/// The score card: what differs from its paper (the most common luma).
fn card_bits(t: &Loaded, theme: &Theme) -> Bits {
    let img = cabinet_art(&t.meta, theme, &cabinet(), "img_apron_score").expect("score card");
    let (w, h) = (img.width as usize, img.height as usize);
    let mut count = [0usize; 256];
    for y in 0..h {
        for x in 0..w {
            count[luma(rgb(&img, x, y)) as usize] += 1;
        }
    }
    let paper = (0..256).max_by_key(|&l| (count[l], l)).unwrap() as i32;
    Bits::from_fn(w, h, |x, y| (luma(rgb(&img, x, y)) - paper).abs() > 48).normalised(128, 48)
}

/// The translite border on a plain ground: its edges in the outer
/// 40-pixel ring, those across rows (a step of more than 24 in any colour
/// channel to the pixel below) and those across columns (to the pixel
/// right) apart. Edges trace the ornament (chequers, stripes, beads,
/// waves) rather than how much of the ring is inked.
fn border_bits(t: &Loaded, theme: &Theme) -> [Bits; 2] {
    let img = specimen::border(&t.meta, theme, Look::of(theme)).expect("themed print");
    let (w, h) = (img.width as usize, img.height as usize);
    let step =
        |a: [u8; 3], b: [u8; 3]| (0..3).any(|i| (i32::from(a[i]) - i32::from(b[i])).abs() > 24);
    let c = |x: usize, y: usize| rgb(&img, x.min(w - 1), y.min(h - 1));
    let ring = |x: usize, y: usize| x < 40 || y < 40 || x >= w - 40 || y >= h - 40;
    [
        Bits::from_fn(w, h, |x, y| ring(x, y) && step(c(x, y), c(x, y + 1))),
        Bits::from_fn(w, h, |x, y| ring(x, y) && step(c(x, y), c(x + 1, y))),
    ]
}

/// Pairwise distances of the eight tables under `f`, row-major.
fn pairs(tables: &[Loaded], f: impl Fn(&Loaded) -> Vec<Bits>) -> Vec<(usize, usize, f64)> {
    let bits: Vec<Vec<Bits>> = tables.iter().map(f).collect();
    let mut out = Vec::new();
    for i in 0..tables.len() {
        for j in i + 1..tables.len() {
            let d = bits[i]
                .iter()
                .zip(&bits[j])
                .map(|(a, b)| distance(a, b))
                .sum::<f64>()
                / bits[i].len() as f64;
            out.push((i, j, d));
        }
    }
    out
}

fn report(
    what: &str,
    tables: &[Loaded],
    before: &[(usize, usize, f64)],
    after: &[(usize, usize, f64)],
) -> f64 {
    let min = |v: &[(usize, usize, f64)]| {
        v.iter()
            .map(|p| p.2)
            .fold(f64::INFINITY, pin_core::fmath::min_f64)
    };
    let mean = |v: &[(usize, usize, f64)]| v.iter().map(|p| p.2).sum::<f64>() / v.len() as f64;
    println!(
        "{what}: before min {:.3} mean {:.3}; after min {:.3} mean {:.3}",
        min(before),
        mean(before),
        min(after),
        mean(after)
    );
    for (b, a) in before.iter().zip(after) {
        println!(
            "  {:>12} {:>12}  {:.3} -> {:.3}",
            tables[a.0].id, tables[a.1].id, b.2, a.2
        );
    }
    min(after)
}

/// Least distance between two tables' title, label, card and border.
/// Each sits at least twice above what the same design scores against
/// itself in another table's palette (see
/// `distances_measure_design_not_colour`) and below the least distance
/// measured between the tables' own designs.
const FLOORS: [f64; 4] = [0.30, 0.25, 0.35, 0.50];

type Sampler = dyn Fn(&Loaded, &Theme) -> Vec<Bits>;

fn samplers() -> [(&'static str, Box<Sampler>); 4] {
    [
        ("title", Box::new(title_bits)),
        ("label", Box::new(|t, th| label_bits(t, th).to_vec())),
        ("card", Box::new(|t, th| vec![card_bits(t, th)])),
        ("border", Box::new(|t, th| border_bits(t, th).to_vec())),
    ]
}

fn mean_distance(a: &[Bits], b: &[Bits]) -> f64 {
    a.iter().zip(b).map(|(a, b)| distance(a, b)).sum::<f64>() / a.len() as f64
}

/// The distances see design, not colour: each table's look drawn in the
/// next table's print palette stays close to itself, well under the
/// floors.
#[test]
fn distances_measure_design_not_colour() {
    let tables = all();
    for (k, (what, f)) in samplers().into_iter().enumerate() {
        let mut worst: f64 = 0.0;
        for (i, t) in tables.iter().enumerate() {
            let other = &tables[(i + 1) % tables.len()];
            let recoloured = Loaded {
                id: t.id,
                meta: TableMeta {
                    palette: other.meta.palette.clone(),
                    ..t.meta.clone()
                },
                layout: t.layout.clone(),
                table: t.table.clone(),
            };
            let theme = t.theme();
            let mut other_theme = theme.clone();
            other_theme.palette = other.theme().palette;
            let d = mean_distance(&f(t, &theme), &f(&recoloured, &other_theme));
            println!("{what} {}: {d:.3} in {}'s palette", t.id, other.id);
            worst = pin_core::fmath::max_f64(worst, d);
        }
        assert!(worst * 2.0 <= FLOORS[k], "{what}: {worst:.3}");
    }
}

/// Every pair of themed tables differs in title lettering, insert label,
/// score card and translite border by a clear margin, where before the
/// per-table looks they shared one design.
///
/// Distance is 1 − IoU of binarised, size-normalised shapes (0 = the
/// same shape, 1 = no overlap). Before (the same themes with no lettering,
/// label, card or trim style) the minimum pairwise distances were: title
/// 0.000 (the two capital wordmarks matched exactly), label 0.000 (one
/// tag design), card 0.000 (two layouts for eight tables) and border
/// 0.000 (one frame). The floors below sit well above those and below
/// the smallest measured after-distance, so a change that lets two tables
/// share a design again fails, while redrawing a detail does not.
#[test]
fn every_pair_of_themed_tables_looks_different() {
    let tables = all();
    let mut failures = Vec::new();
    for (k, (what, f)) in samplers().into_iter().enumerate() {
        let floor = FLOORS[k];
        let before = pairs(&tables, |t| f(t, &t.before()));
        let after = pairs(&tables, |t| f(t, &t.theme()));
        let min = report(what, &tables, &before, &after);
        for &(i, j, d) in &after {
            if d < floor {
                failures.push(format!(
                    "{what}: {} vs {} {d:.3} < {floor}",
                    tables[i].id, tables[j].id
                ));
            }
        }
        assert!(min.is_finite());
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

// ---------------------------------------------------------------------------
// Legibility.
// ---------------------------------------------------------------------------

/// Screen pixels per playfield millimetre in the player's view at 1080p.
///
/// Measured on the survey capture of the player's view (1920 x 1080,
/// `v1_machine`): the 514 mm wide playfield spans about 280 pixels across
/// its middle rows, and the 120 mm wide "LEFT ORBIT" label near the top
/// spans 60 pixels, both 0.5 pixels per millimetre (the upper playfield,
/// where most labels sit, is the farther and smaller end).
const SCREEN_PX_PER_MM: f64 = 0.5;

/// Every insert label of every themed table stays readable from the
/// player's seat at 1080p: letters at least 3 pixels tall (an x-height
/// below that reads as a smudge), full strokes at least half a pixel (the
/// stroke of the old 1 mm bitmap labels, which players read) and no line
/// thinner than a fifth of a pixel (it would vanish rather than blend).
#[test]
fn insert_labels_are_legible_at_1080p() {
    let mut seen = 0;
    for t in all() {
        for s in label_sizes(&t.layout, &t.table) {
            seen += 1;
            let px = |mm: f64| mm * SCREEN_PX_PER_MM;
            println!(
                "{:>12} {:<14} cap {:.2} px, x-height {:.2} px, stroke {:.2} px, hairline {:.2} px",
                t.id,
                s.text,
                px(s.cap_mm),
                px(s.x_height_mm),
                px(s.stroke_mm),
                px(s.hairline_mm)
            );
            assert!(px(s.x_height_mm) >= 3.0, "{} {:?}", t.id, s);
            assert!(px(s.stroke_mm) >= 0.5, "{} {:?}", t.id, s);
            assert!(px(s.hairline_mm) >= 0.2, "{} {:?}", t.id, s);
        }
    }
    assert!(seen >= 8, "every themed table prints labels");
}

/// Label text keeps at least the contrast the plain labels guarantee
/// (a luma difference of 96) with its backing, for every lamp colour a
/// table can give an insert.
#[test]
fn label_text_keeps_the_minimum_contrast() {
    for t in all() {
        let theme = t.theme();
        let Some(house) = Look::of(&theme).house() else {
            panic!("{} has a house style", t.id);
        };
        let mut lamps: Vec<[u8; 3]> = theme.palette.clone();
        lamps.extend([[255, 255, 255], [0, 0, 0]]);
        for stroke in lamps {
            let (fg, back) = specimen::label_inks(house, stroke);
            let d = (luma(fg) - luma(back)).abs();
            assert!(d >= 96, "{} {stroke:?}: {fg:?} on {back:?} ({d})", t.id);
        }
    }
}

/// Every alphabet draws every character its table prints with it: the
/// title, insert labels and card copy, after the hand's case rule.
#[test]
fn every_alphabet_covers_its_tables_text() {
    for t in all() {
        let theme = t.theme();
        let look = Look::of(&theme);
        let missing = specimen::missing(look.title, &theme.title, true);
        assert!(missing.is_empty(), "{} title: {missing:?}", t.id);
        for s in label_sizes(&t.layout, &t.table) {
            let missing = specimen::missing(look.label, &s.text, true);
            assert!(missing.is_empty(), "{} label {}: {missing:?}", t.id, s.text);
        }
    }
    // Every hand covers the ASCII letters, digits and the punctuation the
    // cards use, in both cases; lower case maps to capitals where a hand
    // has none.
    let set = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 -.,?!'/:+";
    for (_, hand) in Hand::NAMES {
        for title in [true, false] {
            let missing = specimen::missing(hand, set, title);
            assert!(missing.is_empty(), "{hand:?} title={title}: {missing:?}");
        }
    }
}

/// Every table's look is drawn the same on every run.
#[test]
fn every_tables_art_is_deterministic() {
    for t in all() {
        let theme = t.theme();
        let a = playfield_from_layout_hd(&t.meta, &t.layout, &t.table);
        let b = playfield_from_layout_hd(&t.meta, &t.layout, &t.table);
        assert!(a.data == b.data, "{} playfield", t.id);
        for &(id, _) in pin_assetgen::art::CABINET_ART {
            let a = cabinet_art(&t.meta, &theme, &cabinet(), id).map(|i| i.data);
            let b = cabinet_art(&t.meta, &theme, &cabinet(), id).map(|i| i.data);
            assert!(a == b, "{} {id}", t.id);
        }
        let look = Look::of(&theme);
        let a =
            specimen::title(&t.meta, &theme, look, &theme.title, ColorType::Rgb).map(|i| i.data);
        let b =
            specimen::title(&t.meta, &theme, look, &theme.title, ColorType::Rgb).map(|i| i.data);
        assert!(a == b, "{} title", t.id);
    }
}

/// The themed tables name the looks they get: a title hand with a house
/// style and a card layout of their own, no two alike.
#[test]
fn themed_tables_choose_their_looks_in_data() {
    let looks: Vec<Look> = all().iter().map(|t| Look::of(&t.theme())).collect();
    for (i, a) in looks.iter().enumerate() {
        assert!(a.house().is_some(), "{}", TABLES[i].id);
        assert_ne!(a.card, Card::Legacy, "{}", TABLES[i].id);
        for b in &looks[i + 1..] {
            assert_ne!(a.title, b.title);
            assert_ne!(a.card, b.card);
        }
    }
}

/// The styled wordmark keeps the translite's layer contract: the logo is
/// opaque white exactly where the mask is inked, the mask is 0 or 255, and
/// both stay inside the top 104 rows.
#[test]
fn styled_wordmarks_keep_the_logo_layer_contract() {
    for t in all() {
        let theme = t.theme();
        let look = Look::of(&theme);
        for text in [theme.title.as_str(), "Wq 0/9 -!", ""] {
            let mask = specimen::title(&t.meta, &theme, look, text, ColorType::Gray).unwrap();
            let logo = specimen::title(&t.meta, &theme, look, text, ColorType::Rgba).unwrap();
            let w = mask.width as usize;
            for (i, &m) in mask.data.iter().enumerate() {
                assert!(m == 0 || m == 255, "{} mask value {m}", t.id);
                assert!(m == 0 || i / w < 104, "{} mask ink at row {}", t.id, i / w);
                let px = &logo.data[i * 4..i * 4 + 4];
                let want: [u8; 4] = if m == 255 { [255; 4] } else { [0; 4] };
                assert_eq!(px, want, "{} logo pixel {i}", t.id);
            }
            if !text.is_empty() {
                assert!(mask.data.contains(&255), "{} {text:?} draws", t.id);
            }
        }
    }
}

/// Every cabinet panel of a themed table is trimmed in its own frame,
/// printed in the three inks of its build palette, exactly.
#[test]
fn styled_trim_prints_the_build_palette() {
    for t in all() {
        let theme = t.theme();
        for &(id, _) in pin_assetgen::art::CABINET_ART {
            let img = cabinet_art(&t.meta, &theme, &cabinet(), id).unwrap();
            let (w, h) = (img.width as usize, img.height as usize);
            for ink in &t.meta.palette[..3] {
                let found = (0..h).any(|y| (0..w).any(|x| rgb(&img, x, y) == *ink));
                assert!(found, "{} {id} lacks {ink:?}", t.id);
            }
        }
    }
}

mod bounded {
    use super::*;
    use proptest::prelude::*;

    fn arb_name() -> impl Strategy<Value = String> {
        prop_oneof![
            prop::sample::select(
                Hand::NAMES
                    .iter()
                    .map(|n| n.0.to_owned())
                    .chain(Card::NAMES.iter().map(|n| n.0.to_owned()))
                    .collect::<Vec<_>>()
            ),
            ".{0,80}",
            "[A-Za-z0-9 _.-]{0,64}",
        ]
    }

    fn arb_theme() -> impl Strategy<Value = Theme> {
        (
            prop::collection::btree_map(
                prop_oneof![
                    Just("title".to_owned()),
                    Just("label".to_owned()),
                    Just("card".to_owned()),
                    "[a-z]{0,12}"
                ],
                arb_name(),
                0..8,
            ),
            prop_oneof![
                prop::sample::select(vec![
                    "circuit",
                    "dots",
                    "atomic",
                    "penny_fair",
                    "bell_garden",
                    "solar_relay",
                    "night_post",
                    "deep_current",
                    "geometric",
                ])
                .prop_map(str::to_owned),
                "[a-z_]{0,32}",
            ],
            prop::collection::vec(any::<[u8; 3]>(), 0..7),
            ".{0,40}",
        )
            .prop_map(|(fonts, motif, palette, title)| Theme {
                title,
                palette,
                motif,
                fonts,
            })
    }

    /// The fonts entries the shipped tables use parse into their looks.
    #[test]
    fn known_font_entries_parse_into_looks() {
        let base = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/greybox/table.toml"),
        )
        .unwrap();
        let source = format!(
            "{base}\n[theme]\ntitle = \"T\"\nmotif = \"circuit\"\nfonts = {{ title = \"Kilohertz Neon\", label = \"Kilohertz Typewriter\", card = \"Airmail Label\" }}\n"
        );
        let table = TableManifest::from_toml_str(&source).unwrap();
        let look = Look::of(&table.effective_theme());
        assert_eq!(look.title, Hand::Neon);
        assert_eq!(look.label, Hand::Typewriter);
        assert_eq!(look.card, Card::Airmail);
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

        /// Any fonts, motif, palette and title draw without panicking;
        /// names the generator does not know keep the original drawing.
        #[test]
        fn any_theme_draws(theme in arb_theme()) {
            let look = Look::of(&theme);
            for (role, hand) in [("title", look.title), ("label", look.label)] {
                let known = theme
                    .fonts
                    .get(role)
                    .is_some_and(|n| Hand::NAMES.iter().any(|k| k.0 == n));
                prop_assert!(known || hand == Hand::Legacy);
            }
            let card_known = theme
                .fonts
                .get("card")
                .is_some_and(|n| Card::NAMES.iter().any(|k| k.0 == n));
            prop_assert!(card_known || look.card == Card::Legacy);
            let meta = TableMeta {
                title: theme.title.clone(),
                palette: theme.palette.clone(),
                seed: 0,
            };
            if let Some(mask) = specimen::title(&meta, &theme, look, &theme.title, ColorType::Gray) {
                let w = mask.width as usize;
                prop_assert!(mask.data.iter().enumerate().all(|(i, &m)| m == 0 || i / w < 104));
            }
            let _ = specimen::border(&meta, &theme, look);
            let _ = specimen::label(&meta, look, &theme.title, [200, 120, 40]);
            for id in ["img_apron_score", "img_cabinet_front", "img_backbox_side_left"] {
                prop_assert!(cabinet_art(&meta, &theme, &cabinet(), id).is_some());
            }
        }

        /// Random bytes in a table's `[theme]` fonts either fail to parse
        /// or give a look; never a panic.
        #[test]
        fn random_font_entries_parse_or_fail(bytes in prop::collection::vec(any::<u8>(), 0..96)) {
            let value: String = String::from_utf8_lossy(&bytes)
                .chars()
                .flat_map(char::escape_default)
                .collect();
            let base = std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/greybox/table.toml"),
            )
            .unwrap();
            for role in ["title", "label", "card"] {
                let source = format!(
                    "{base}\n[theme]\ntitle = \"T\"\nmotif = \"circuit\"\nfonts = {{ {role} = \"{value}\" }}\n"
                );
                if let Ok(table) = TableManifest::from_toml_str(&source) {
                    let _ = Look::of(&table.effective_theme());
                }
            }
        }
    }
}
