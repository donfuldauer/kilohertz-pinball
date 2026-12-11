//! #109 (KP-028) Independent Tester spec tests, deliverable 4 (R11):
//! untrusted layouts never make the playfield art or `generate_with_art`
//! panic, and the art stays bounded (REQ-VIS-003).

mod spec_kp028_support;

use pin_assetgen::TableMeta;
use pin_assetgen::art::{
    ColorType, PLAYFIELD_MAX_SIDE_PX, playfield_from_layout, playfield_px_per_mm, title_band_mm,
};
use pin_core::schema::{LayoutManifest, TableManifest};
use pin_tablegen::layout::{generate_with_art, parse_layout, parse_layout_bytes};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use spec_kp028_support::*;

/// Every totality property of one parsed layout.
fn check_total(layout: &LayoutManifest, table: &TableManifest, meta: &TableMeta) {
    let (w, l) = (layout.playfield.width, layout.playfield.length);
    let s = playfield_px_per_mm(layout);
    let image = playfield_from_layout(meta, layout, table);
    assert_eq!(image.color, ColorType::Rgb);
    assert!(
        image.width <= PLAYFIELD_MAX_SIDE_PX && image.height <= PLAYFIELD_MAX_SIDE_PX,
        "{}x{} for a {w} x {l} mm playfield",
        image.width,
        image.height
    );
    assert_eq!(
        image.data.len(),
        image.width as usize * image.height as usize * 3,
        "{w} x {l} mm"
    );
    if w.is_finite() && l.is_finite() && w > 0.0 && l > 0.0 {
        assert!(s.is_finite() && s > 0.0, "px/mm {s} for {w} x {l} mm");
        let b = title_band_mm(layout);
        assert!(
            b[0] < b[2] && b[1] < b[3] && b[0] >= 0.0 && b[1] >= 0.0 && b[2] <= w && b[3] <= l,
            "title band {b:?} not inside [0,{w}]x[0,{l}] with x0<x1, y0<y1"
        );
    } else {
        let _ = title_band_mm(layout);
    }
    let _ = generate_with_art(layout, table);
}

fn f(v: f32) -> String {
    format!("{v:?}")
}

fn coord() -> impl Strategy<Value = f32> {
    -6000.0f32..6000.0
}

fn size() -> impl Strategy<Value = f32> {
    prop_oneof![Just(0.0f32), Just(-5.0f32), Just(1.0e9f32), 0.05f32..1000.0,]
}

fn pts(max: usize) -> impl Strategy<Value = String> {
    prop::collection::vec((coord(), coord()), 0..max).prop_map(|v| {
        let p: Vec<String> = v
            .iter()
            .map(|(x, y)| format!("[{}, {}]", f(*x), f(*y)))
            .collect();
        format!("[{}]", p.join(", "))
    })
}

fn element(kind: u8) -> BoxedStrategy<String> {
    match kind {
        0 => (pts(6), any::<bool>())
            .prop_map(|(p, c)| format!("[[walls]]\npoints = {p}\nclosed = {c}\nmaterial = \"wood\"\n"))
            .boxed(),
        1 => (coord(), coord(), size(), any::<bool>())
            .prop_map(|(x, y, r, rb)| {
                format!("[[posts]]\nposition = [{}, {}]\nradius = {}\nrubber = {rb}\n", f(x), f(y), f(r))
            })
            .boxed(),
        2 => (0usize..4, pts(6), prop_oneof![size(), 0.0f32..1000.0])
            .prop_map(|(k, p, w)| {
                let kind = ["inlane", "outlane", "shooter", "orbit"][k];
                format!("[[lanes]]\nkind = \"{kind}\"\npoints = {p}\nwidth = {}\n", f(w))
            })
            .boxed(),
        3 => (0u8..4, size(), pts(7))
            .prop_map(|(layer, z, p)| {
                format!("[[decks]]\nlayer = {layer}\nz = {}\noutline = {p}\nmaterial = \"acrylic\"\n", f(z))
            })
            .boxed(),
        _ => (0usize..5, coord(), coord(), 0usize..4, size())
            .prop_map(|(lamp, x, y, sh, sz)| {
                let lamp = ["pink", "cyan", "gold", "lime", "undeclared_lamp"][lamp];
                let shape = ["circle", "arrow", "triangle", "rect"][sh];
                format!(
                    "[[inserts]]\nlamp = \"{lamp}\"\nposition = [{}, {}]\nshape = \"{shape}\"\nsize = {}\n",
                    f(x),
                    f(y),
                    f(sz)
                )
            })
            .boxed(),
    }
}

fn layout_toml() -> impl Strategy<Value = String> {
    (
        1.0f32..=5000.0,
        1.0f32..=5000.0,
        size(),
        prop::collection::vec((0u8..5).prop_flat_map(element), 0..40),
    )
        .prop_map(|(w, l, h, elems)| {
            let mut s = format!(
                "schema_version = 1\n[playfield]\nwidth = {}\nlength = {}\nwall_height = {}\n",
                f(w),
                f(l),
                f(h)
            );
            for e in elems {
                s.push('\n');
                s.push_str(&e);
            }
            s
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        rng_seed: RngSeed::Fixed(0x109_028),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// R11 / REQ-VIS-003 (brief 4): random layouts (0..40 elements per kind
    /// mix, coordinates +/-6000 mm, zero/negative/huge sizes, playfields 1 to
    /// 5000 mm): the art, the title band and `generate_with_art` never panic;
    /// the image is at most 2048 px a side with width*height*3 bytes; the
    /// band is a proper rect inside the playfield.
    #[test]
    fn r11_random_layouts_never_panic_and_stay_bounded(text in layout_toml()) {
        let table = fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric");
        let meta = meta_of(&table);
        if let Ok(layout) = parse_layout(&text) {
            check_total(&layout, &table, &meta);
        }
    }
}

/// xorshift64*, deterministic (R3).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

/// R11 (brief 4): bounded random bytes, and random byte mutations of a
/// valid fixture layout, through `parse_layout_bytes`; whatever parses goes
/// through the art, the title band and `generate_with_art` without a panic.
#[test]
fn r11_random_bytes_through_parse_layout_bytes() {
    let table = fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric");
    let meta = meta_of(&table);
    let base = fixture_layout_toml(&insert_variants()[0]).into_bytes();
    let mut rng = Rng(0x0109_0028_dead_beef);
    let mut parsed = 0;
    for _ in 0..300 {
        let n = (rng.next() % 512) as usize;
        let bytes: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        if let Ok(layout) = parse_layout_bytes(&bytes) {
            parsed += 1;
            check_total(&layout, &table, &meta);
        }
    }
    let digits = b"0123456789.-e";
    for _ in 0..300 {
        let mut bytes = base.clone();
        for _ in 0..(1 + rng.next() % 4) {
            let k = (rng.next() as usize) % bytes.len();
            bytes[k] = if rng.next().is_multiple_of(2) {
                digits[(rng.next() as usize) % digits.len()]
            } else {
                rng.next() as u8
            };
        }
        if let Ok(layout) = parse_layout_bytes(&bytes) {
            parsed += 1;
            check_total(&layout, &table, &meta);
        }
    }
    eprintln!("random bytes: {parsed} of 600 inputs parsed and were checked");
    assert!(
        parsed > 0,
        "no mutated input parsed: the run tested nothing"
    );
}

/// R11 / REQ-VIS-003 (brief 4): a 5000 x 5000 mm playfield is scaled below
/// 1 px/mm and stays within 2048 px a side; 1 px/mm up to 2048 mm.
#[test]
fn r11_huge_playfield_is_scaled_down() {
    let table = fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric");
    let meta = meta_of(&table);
    for (w, l) in [
        (5000.0f32, 5000.0f32),
        (514.0, 5000.0),
        (5000.0, 300.0),
        (2048.0, 2048.0),
        (514.0, 1070.0),
    ] {
        let text = format!(
            "schema_version = 1\n[playfield]\nwidth = {}\nlength = {}\nwall_height = 28.0\n",
            f(w),
            f(l)
        );
        let layout = parse_layout(&text).unwrap();
        let s = playfield_px_per_mm(&layout);
        let image = playfield_from_layout(&meta, &layout, &table);
        if w <= 2048.0 && l <= 2048.0 {
            assert_eq!(s, 1.0, "{w} x {l}");
        } else {
            assert!(s < 1.0, "{w} x {l}: {s} px/mm");
        }
        assert!(
            image.width <= 2048 && image.height <= 2048,
            "{w} x {l}: {}x{}",
            image.width,
            image.height
        );
        assert_eq!(image.width, (w * s).round() as u32, "{w} x {l}");
        assert_eq!(image.height, (l * s).round() as u32, "{w} x {l}");
        check_total(&layout, &table, &meta);
    }
}
