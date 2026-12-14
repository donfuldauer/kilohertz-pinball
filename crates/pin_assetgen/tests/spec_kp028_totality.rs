//! #109 (KP-028) Independent Tester spec tests (R11): the playfield art is
//! total over every parseable `layout.toml` and stays bounded
//! (REQ-VIS-003).

mod spec_kp028_support;

use pin_assetgen::art::{
    ColorType, PLAYFIELD_MAX_SIDE_PX, playfield_from_layout, playfield_px_per_mm, title_band_mm,
};
use pin_core::schema::LayoutManifest;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use spec_kp028_support::*;

fn f(v: f32) -> String {
    format!("{v:?}")
}

fn size() -> impl Strategy<Value = f32> {
    prop_oneof![Just(0.0f32), Just(-3.0f32), Just(1.0e9f32), 0.05f32..1000.0]
}

fn pts() -> impl Strategy<Value = String> {
    prop::collection::vec((-6000.0f32..6000.0, -6000.0f32..6000.0), 0..6).prop_map(|v| {
        let p: Vec<String> = v
            .iter()
            .map(|(x, y)| format!("[{}, {}]", f(*x), f(*y)))
            .collect();
        format!("[{}]", p.join(", "))
    })
}

fn layout_text() -> impl Strategy<Value = String> {
    let lane = (0usize..4, pts(), prop_oneof![size(), 0.0f32..1000.0]).prop_map(|(k, p, w)| {
        let kind = ["inlane", "outlane", "shooter", "orbit"][k];
        format!(
            "[[lanes]]\nkind = \"{kind}\"\npoints = {p}\nwidth = {}\n",
            f(w)
        )
    });
    let insert = (0usize..6, -6000.0f32..6000.0, -6000.0f32..6000.0, 0usize..4, size()).prop_map(
        |(lamp, x, y, sh, sz)| {
            let lamp = ["pink", "cyan", "gold", "lime", "undeclared", ""][lamp];
            let shape = ["circle", "arrow", "triangle", "rect"][sh];
            format!(
                "[[inserts]]\nlamp = \"{lamp}\"\nposition = [{}, {}]\nshape = \"{shape}\"\nsize = {}\n",
                f(x),
                f(y),
                f(sz)
            )
        },
    );
    let deck = (size(), pts()).prop_map(|(z, p)| {
        format!(
            "[[decks]]\nlayer = 1\nz = {}\noutline = {p}\nmaterial = \"acrylic\"\n",
            f(z)
        )
    });
    (
        1.0f32..=5000.0,
        1.0f32..=5000.0,
        prop::collection::vec(lane, 0..40),
        prop::collection::vec(insert, 0..40),
        prop::collection::vec(deck, 0..4),
    )
        .prop_map(|(w, l, lanes, inserts, decks)| {
            let mut s = format!(
                "schema_version = 1\n[playfield]\nwidth = {}\nlength = {}\nwall_height = 28.0\n",
                f(w),
                f(l)
            );
            for e in lanes.iter().chain(&inserts).chain(&decks) {
                s.push('\n');
                s.push_str(e);
            }
            s
        })
}

fn check(layout: &LayoutManifest) {
    let t = fixture_table();
    let img = playfield_from_layout(&meta_of(&t), layout, &t);
    let (w, l) = (layout.playfield.width, layout.playfield.length);
    assert_eq!(img.color, ColorType::Rgb);
    assert!(
        img.width <= PLAYFIELD_MAX_SIDE_PX && img.height <= PLAYFIELD_MAX_SIDE_PX,
        "{w} x {l}"
    );
    assert_eq!(img.data.len(), img.width as usize * img.height as usize * 3);
    let s = playfield_px_per_mm(layout);
    if w > 0.0 && l > 0.0 && w.is_finite() && l.is_finite() {
        assert!(s > 0.0 && s <= 1.0, "{w} x {l}: {s} px/mm");
        assert!(
            (f64::from(img.width) - f64::from(w * s)).abs() <= 1.0,
            "{w} x {l}: {}",
            img.width
        );
        assert!(
            (f64::from(img.height) - f64::from(l * s)).abs() <= 1.0,
            "{w} x {l}: {}",
            img.height
        );
        let b = title_band_mm(layout);
        assert!(
            b[0] < b[2] && b[1] < b[3] && b[0] >= 0.0 && b[1] >= 0.0 && b[2] <= w && b[3] <= l,
            "{w} x {l}: band {b:?}"
        );
    }
    // Deterministic on repeat (R3).
    assert!(playfield_from_layout(&meta_of(&t), layout, &t) == img);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        rng_seed: RngSeed::Fixed(0x0109_0028),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// R11 / REQ-VIS-003: random layouts (0..40 lanes and inserts,
    /// coordinates +/-6000 mm, zero/negative/huge sizes, widths to 1000 mm,
    /// playfields 1 to 5000 mm): `playfield_from_layout` and `title_band_mm`
    /// never panic, the image is at most 2048 px a side with width*height*3
    /// bytes, the band is a proper rect inside the playfield.
    #[test]
    fn r11_playfield_art_is_total_and_bounded(text in layout_text()) {
        if let Ok(layout) = LayoutManifest::from_toml_str(&text) {
            check(&layout);
        }
    }
}

/// R11: random byte mutations of a valid layout; whatever parses is drawn
/// without a panic and stays bounded.
#[test]
fn r11_mutated_layout_bytes_are_drawn_without_panic() {
    let base = layout_toml(514.0, 1070.0, &fixture_lanes(), &insert_variants()[0]).into_bytes();
    let mut x: u64 = 0x0109_0028_feed_f00d;
    let mut next = || {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };
    let digits = b"0123456789.-e";
    let mut parsed = 0;
    for _ in 0..400 {
        let mut b = base.clone();
        for _ in 0..(1 + next() % 4) {
            let k = (next() as usize) % b.len();
            b[k] = if next().is_multiple_of(2) {
                digits[(next() as usize) % digits.len()]
            } else {
                next() as u8
            };
        }
        let Ok(text) = std::str::from_utf8(&b) else {
            continue;
        };
        if let Ok(layout) = LayoutManifest::from_toml_str(text) {
            parsed += 1;
            check(&layout);
        }
    }
    eprintln!("mutated layouts: {parsed} of 400 parsed and were checked");
    assert!(parsed > 0);
}
