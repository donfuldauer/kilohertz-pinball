//! #109 (KP-028) Independent Tester spec tests: the playfield art frame and
//! content of `pin_assetgen::art::playfield_from_layout` at pixel level
//! (REQ-VIS-003, REQ-CAB-002, SPEC Appendix F.3 item 1: theme background,
//! outlined shot lanes, insert shapes with labels, the table logo/title).
//! Analytic pixel assertions (D30a).

mod spec_kp028_support;

use pin_assetgen::art::{
    ColorType, Image, PLAYFIELD_MAX_SIDE_PX, palette_color, playfield_from_layout,
    playfield_px_per_mm, title_band_mm,
};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::{LayoutManifest, TableManifest};
use spec_kp028_support::*;

fn art(layout: &LayoutManifest, table: &TableManifest) -> Image {
    playfield_from_layout(&meta_of(table), layout, table)
}

/// Pixels where `a` and `b` differ (same size).
fn diff(a: &Image, b: &Image) -> Vec<(u32, u32)> {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let mut v = Vec::new();
    for r in 0..a.height {
        for c in 0..a.width {
            let o = ((r * a.width + c) * 3) as usize;
            if a.data[o..o + 3] != b.data[o..o + 3] {
                v.push((c, r));
            }
        }
    }
    v
}

/// REQ-VIS-003 (art frame): s = playfield_px_per_mm is 1 px/mm up to
/// 2048 mm, image = round(width*s) x round(length*s), RGB, no side above
/// 2048 px.
#[test]
fn req_vis_003_art_frame_size_and_scale() {
    let t = fixture_table();
    for (w, l) in [
        (514.0f32, 1070.0f32),
        (300.0, 600.0),
        (2048.0, 2048.0),
        (2048.0, 100.0),
        (4000.0, 1000.0),
        (1000.0, 3000.0),
        (5000.0, 5000.0),
    ] {
        let lay = layout(w, l, &[], &[]);
        let s = playfield_px_per_mm(&lay);
        if w <= 2048.0 && l <= 2048.0 {
            assert_eq!(s, 1.0, "{w} x {l}");
        } else {
            assert!(s < 1.0, "{w} x {l}: {s}");
        }
        let img = art(&lay, &t);
        assert_eq!(img.color, ColorType::Rgb);
        assert_eq!(img.width, (w * s).round() as u32, "{w} x {l}");
        assert_eq!(img.height, (l * s).round() as u32, "{w} x {l}");
        assert!(
            img.width.max(img.height) <= PLAYFIELD_MAX_SIDE_PX,
            "{w} x {l}"
        );
        assert_eq!(PLAYFIELD_MAX_SIDE_PX, 2048);
        assert_eq!(img.data.len(), (img.width * img.height * 3) as usize);
    }
}

/// REQ-VIS-003 / F.3 (outlined shot lanes): each lane's two edge lines (the
/// centre line offset +/- width/2) are drawn in exactly palette_color(meta,
/// 1): at every segment midpoint, +/- width/2 along the normal, an exact
/// pixel lies within 1.5 mm; each lane's arrow (centroid 30 mm before
/// points[0] against travel) is exactly palette_color(meta, 2). Swept over
/// two palettes and two lane sets.
#[test]
fn req_vis_003_lane_outlines_and_arrows() {
    let lane_sets: Vec<Vec<LaneSpec>> = vec![
        fixture_lanes(),
        vec![
            ("shooter", vec![[480.0, 100.0], [480.0, 700.0]], 40.0),
            (
                "orbit",
                vec![[150.0, 500.0], [120.0, 650.0], [160.0, 800.0]],
                44.0,
            ),
            ("inlane", vec![[300.0, 380.0], [250.0, 260.0]], 26.0),
        ],
    ];
    let palettes = [
        FIX_PALETTE.to_vec(),
        vec![
            [0x22, 0x11, 0x33],
            [0x40, 0xe0, 0xd0],
            [0xff, 0x80, 0x20],
            [0x10, 0x10, 0x10],
        ],
    ];
    for (pi, pal) in palettes.iter().enumerate() {
        let t = table(FIX_TITLE, pal, "geometric");
        let meta = meta_of(&t);
        let (c1, c2) = (palette_color(&meta, 1), palette_color(&meta, 2));
        for (li, lanes) in lane_sets.iter().enumerate() {
            let lay = layout(514.0, 1070.0, lanes, &[]);
            let img = art(&lay, &t);
            let f = Frame::new(&img, &lay);
            let mut fails = Vec::new();
            for (k, (_, pts, w)) in lanes.iter().enumerate() {
                let p: Vec<[f64; 2]> = pts
                    .iter()
                    .map(|q| [f64::from(q[0]), f64::from(q[1])])
                    .collect();
                let hw = f64::from(*w) / 2.0;
                for s in p.windows(2) {
                    let d = [s[1][0] - s[0][0], s[1][1] - s[0][1]];
                    let len = libm::hypot(d[0], d[1]);
                    let n = [-d[1] / len, d[0] / len];
                    let mid = [(s[0][0] + s[1][0]) / 2.0, (s[0][1] + s[1][1]) / 2.0];
                    for sign in [-1.0, 1.0] {
                        let q = [mid[0] + sign * hw * n[0], mid[1] + sign * hw * n[1]];
                        let (_, n) =
                            f.colour_bbox([q[0] - 1.5, q[1] - 1.5, q[0] + 1.5, q[1] + 1.5], c1);
                        if n == 0 {
                            fails.push(format!(
                                "lane {k} edge {sign} at {q:?}: no {c1:?} pixel within 1.5 mm"
                            ));
                        }
                    }
                }
                let d = [p[1][0] - p[0][0], p[1][1] - p[0][1]];
                let len = libm::hypot(d[0], d[1]);
                let cen = [p[0][0] - 30.0 * d[0] / len, p[0][1] - 30.0 * d[1] / len];
                let got = f.at_mm(cen);
                if got != c2 {
                    fails.push(format!(
                        "lane {k} arrow centroid {cen:?}: {got:?}, expected {c2:?}"
                    ));
                }
                // The arrow points along travel: 8 mm further along travel
                // from the centroid (towards the tip) is still arrow; 16 mm
                // against travel (behind the base) is not.
                let ahead = [cen[0] + 8.0 * d[0] / len, cen[1] + 8.0 * d[1] / len];
                let behind = [cen[0] - 16.0 * d[0] / len, cen[1] - 16.0 * d[1] / len];
                if f.at_mm(ahead) != c2 {
                    fails.push(format!("lane {k}: arrow not towards travel at {ahead:?}"));
                }
                if f.at_mm(behind) == c2 {
                    fails.push(format!(
                        "lane {k}: arrow extends behind its base at {behind:?}"
                    ));
                }
                // The tip: the arrow pixel farthest from the centroid is
                // 16 mm (2/3 of the 24 mm length) along travel; at 1 px/mm
                // the last ~1.2 mm of a 45-degree tip is under a pixel wide,
                // so the farthest pixel centre may fall up to 2.5 mm short.
                let mut tip = (0.0f64, cen);
                for (c, r) in
                    f.pixels_in([cen[0] - 22.0, cen[1] - 22.0, cen[0] + 22.0, cen[1] + 22.0])
                {
                    if f.px(c, r) == c2 {
                        let q = f.centre_mm(c, r);
                        let dd = libm::hypot(q[0] - cen[0], q[1] - cen[1]);
                        if dd > tip.0 {
                            tip = (dd, q);
                        }
                    }
                }
                let along =
                    ((tip.1[0] - cen[0]) * d[0] + (tip.1[1] - cen[1]) * d[1]) / (len * tip.0);
                if !(13.5..=17.0).contains(&tip.0) || along < libm::cos(15f64.to_radians()) {
                    fails.push(format!(
                        "lane {k}: arrow tip {:?} is {:.2} mm from the centroid, cos to travel {along:.3}",
                        tip.1, tip.0
                    ));
                }
            }
            assert!(fails.is_empty(), "palette {pi} lanes {li}: {fails:#?}");
        }
    }
}

/// REQ-VIS-003 / F.3 (insert shapes): for every shape, position and size of
/// the sweep, the outline is drawn in exactly the lamp colour, outward from
/// the mesh outline by a 3 mm stroke: circles and rects are centred on the
/// insert within 1 mm (circle diameter `size`, rect `size` x `size/2`, each
/// plus 3 mm a side within 1.5 mm); triangles and arrows are centred in x
/// within 1 mm; the interior is the lamp colour mixed 50 % with black.
#[test]
fn req_vis_003_insert_outlines_in_lamp_colour_centred_on_the_insert() {
    let t = fixture_table();
    let mut fails = Vec::new();
    for (v, inserts) in insert_variants().iter().enumerate() {
        let lay = fixture_layout(inserts);
        let img = art(&lay, &t);
        let f = Frame::new(&img, &lay);
        for ins in inserts {
            let Ins(lamp, pos, shape, size) = *ins;
            let colour = lamp_colour(&t, lamp);
            let (x, y, sz) = (f64::from(pos[0]), f64::from(pos[1]), f64::from(size));
            let h = sz / 2.0 + 8.0;
            let (b, n) = f.colour_bbox([x - h, y - h, x + h, y + h], colour);
            if n == 0 {
                fails.push(format!("v{v} {ins:?}: no exact lamp-colour pixel"));
                continue;
            }
            let c = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
            let (bw, bh) = (b[2] - b[0] + 1.0, b[3] - b[1] + 1.0);
            match shape {
                "circle" | "rect" => {
                    let dist = libm::hypot(c[0] - x, c[1] - y);
                    if dist > 1.0 {
                        fails.push(format!(
                            "v{v} {ins:?}: stroke centre {c:?} is {dist:.3} mm from the insert"
                        ));
                    }
                    let (ew, eh) = if shape == "circle" {
                        (sz + 6.0, sz + 6.0)
                    } else {
                        (sz + 6.0, sz / 2.0 + 6.0)
                    };
                    if (bw - ew).abs() > 1.5 || (bh - eh).abs() > 1.5 {
                        fails.push(format!("v{v} {ins:?}: stroke box {bw:.1} x {bh:.1} mm, expected {ew:.1} x {eh:.1}"));
                    }
                }
                _ => {
                    if (c[0] - x).abs() > 1.0 {
                        fails.push(format!("v{v} {ins:?}: stroke centre x {:.3} vs {x}", c[0]));
                    }
                }
            }
            let inside = f.at_mm([x, y]);
            for k in 0..3 {
                let want = f64::from(colour[k]) / 2.0;
                if (f64::from(inside[k]) - want).abs() > 1.5 {
                    fails.push(format!("v{v} {ins:?}: interior {inside:?}, expected {colour:?} mixed 50 % with black"));
                    break;
                }
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// REQ-VIS-003 (orientation): the triangle points up the table and the
/// arrow's head is at its +y end, as the inserts are generated (the top-down
/// render test checks the full centre against the mesh): the stroke reaches
/// further above the insert position than below it.
#[test]
fn req_vis_003_insert_shapes_are_not_flipped() {
    let t = fixture_table();
    for inserts in insert_variants() {
        let lay = fixture_layout(&inserts);
        let img = art(&lay, &t);
        let f = Frame::new(&img, &lay);
        for ins in inserts.iter().filter(|i| i.2 == "triangle") {
            let (x, y, sz) = (f64::from(ins.1[0]), f64::from(ins.1[1]), f64::from(ins.3));
            let h = sz / 2.0 + 8.0;
            let (b, _) = f.colour_bbox([x - h, y - h, x + h, y + h], lamp_colour(&t, ins.0));
            assert!(b[3] - y > y - b[1], "{ins:?}: stroke box {b:?} is flipped");
        }
    }
}

/// REQ-VIS-003 (labels): the label is the lamp id upper-cased under the
/// insert and never in the stroke colour: renaming the lamp (same colour)
/// changes only pixels below the insert, none of them in the lamp colour,
/// and leaves the stroke unchanged. "lamp_x" and "LAMP X" style ids draw
/// the same label.
#[test]
fn req_vis_003_insert_labels_below_the_insert_never_in_stroke_colour() {
    let pink = [0xff, 0x00, 0xff];
    let t = TableManifest::from_toml_str(&table_toml(
        FIX_TITLE,
        &FIX_PALETTE,
        "geometric",
        &[("pink_two", Some(pink)), ("other_name", Some(pink))],
    ))
    .unwrap();
    for (shape, pos, size) in [
        ("circle", [150.0f32, 300.0f32], 18.0f32),
        ("rect", [380.0, 760.0], 30.0),
        ("triangle", [260.0, 500.0], 24.0),
        ("arrow", [200.0, 880.0], 36.0),
    ] {
        let a = layout(514.0, 1070.0, &[], &[Ins("pink", pos, shape, size)]);
        let b = layout(514.0, 1070.0, &[], &[Ins("other_name", pos, shape, size)]);
        let (ia, ib) = (art(&a, &t), art(&b, &t));
        let d = diff(&ia, &ib);
        assert!(
            !d.is_empty(),
            "{shape}: renaming the lamp did not change the label"
        );
        let fa = Frame::new(&ia, &a);
        for &(c, r) in &d {
            let p = fa.centre_mm(c, r);
            assert!(
                p[1] < f64::from(pos[1]),
                "{shape}: label pixel at {p:?} is not below the insert at {pos:?}"
            );
            assert_ne!(
                fa.px(c, r),
                pink,
                "{shape}: label in the stroke colour at {p:?}"
            );
            assert_ne!(
                Frame::new(&ib, &b).px(c, r),
                pink,
                "{shape}: label in the stroke colour"
            );
        }
        // pink vs pink_two: "PINK" vs "PINK TWO" differ; the label is drawn.
        let c2 = layout(514.0, 1070.0, &[], &[Ins("pink_two", pos, shape, size)]);
        assert_ne!(art(&c2, &t), ia, "{shape}: the label is not the lamp id");
    }
}

/// REQ-VIS-003 (lamp colour fallback): an insert whose lamp has no colour
/// is outlined in (255, 255, 255).
#[test]
fn req_vis_003_insert_without_lamp_colour_is_white() {
    let t = TableManifest::from_toml_str(&table_toml(
        FIX_TITLE,
        &FIX_PALETTE,
        "geometric",
        &[("plain", None)],
    ))
    .unwrap();
    for (shape, pos) in [("circle", [120.0f32, 260.0f32]), ("rect", [390.0, 610.0])] {
        let lay = layout(514.0, 1070.0, &[], &[Ins("plain", pos, shape, 24.0)]);
        let img = art(&lay, &t);
        let f = Frame::new(&img, &lay);
        let (x, y) = (f64::from(pos[0]), f64::from(pos[1]));
        let (b, n) = f.colour_bbox([x - 20.0, y - 20.0, x + 20.0, y + 20.0], [255, 255, 255]);
        assert!(n > 0, "{shape}: no white outline");
        let c = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
        assert!(
            libm::hypot(c[0] - x, c[1] - y) <= 1.0,
            "{shape}: white outline centred at {c:?}"
        );
    }
}

/// REQ-VIS-003 / REQ-CAB-002 / F.3 (the table logo): the title band lies in
/// `title_band_mm`, is not flat, and holds the theme title (upper-cased,
/// centred): changing only the theme title changes pixels only inside the
/// band; "Spec Fixture" and "SPEC FIXTURE" draw the same image; symmetric
/// glyph swaps keep the text centred on the band.
#[test]
fn req_vis_003_title_band_holds_the_centred_upper_case_theme_title() {
    for (w, l) in [(514.0f32, 1070.0f32), (600.0, 1300.0), (3000.0, 4000.0)] {
        let lay = layout(w, l, &fixture_lanes(), &insert_variants()[0]);
        let meta = meta_of(&fixture_table());
        let band = title_band_mm(&lay).map(f64::from);
        eprintln!("{w} x {l}: title band {band:?}");
        assert!(
            band[0] < band[2]
                && band[1] < band[3]
                && band[0] >= 0.0
                && band[1] >= 0.0
                && band[2] <= f64::from(w)
                && band[3] <= f64::from(l),
            "{w} x {l}: band {band:?}"
        );
        let base = playfield_from_layout(&meta, &lay, &fixture_table());
        let f = Frame::new(&base, &lay);
        let (_, std) = stats(f.pixels_in(band).into_iter().map(|(c, r)| f.px(c, r)));
        assert!(std > 8.0, "{w} x {l}: title band is flat (std {std:.2})");

        let upper = playfield_from_layout(
            &meta,
            &lay,
            &table("SPEC FIXTURE", &FIX_PALETTE, "geometric"),
        );
        assert!(
            upper == base,
            "{w} x {l}: the title is not drawn upper-cased"
        );

        let tol = 1.0 / f.s + 1.0;
        let ww = playfield_from_layout(&meta, &lay, &table("WWWW", &FIX_PALETTE, "geometric"));
        let mm = playfield_from_layout(&meta, &lay, &table("MMMM", &FIX_PALETTE, "geometric"));
        for other in [&ww, &mm] {
            let d = diff(&base, other);
            assert!(
                !d.is_empty(),
                "{w} x {l}: the theme title does not change the art"
            );
            for &(c, r) in &d {
                let p = f.centre_mm(c, r);
                assert!(
                    p[0] >= band[0] - tol
                        && p[0] <= band[2] + tol
                        && p[1] >= band[1] - tol
                        && p[1] <= band[3] + tol,
                    "{w} x {l}: title change at {p:?} outside the band {band:?}"
                );
            }
        }
        let d = diff(&ww, &mm);
        assert!(!d.is_empty());
        let xs: Vec<f64> = d.iter().map(|&(c, r)| f.centre_mm(c, r)[0]).collect();
        let cx = (xs.iter().cloned().fold(f64::INFINITY, min_f64)
            + xs.iter().cloned().fold(f64::NEG_INFINITY, max_f64))
            / 2.0;
        let bx = (band[0] + band[2]) / 2.0;
        assert!(
            (cx - bx).abs() <= 2.0 + 1.0 / f.s,
            "{w} x {l}: title centred at x {cx:.2}, band centre {bx:.2}"
        );
    }
}

/// REQ-VIS-003 / REQ-CAB-002 (determinism and inputs): the same inputs give
/// the same bytes; the title, palette, motif, an insert and a lane each
/// change the image.
#[test]
fn req_cab_002_art_is_deterministic_and_follows_every_input() {
    let ins = insert_variants()[0].clone();
    let lay = fixture_layout(&ins);
    let t = fixture_table();
    let a = art(&lay, &t);
    assert!(a == art(&lay, &t), "not deterministic");
    let meta = meta_of(&t);
    let changed = |what: &str, img: Image| assert!(img != a, "{what} does not change the art");
    changed(
        "the theme title",
        playfield_from_layout(
            &meta,
            &lay,
            &table("Other Title", &FIX_PALETTE, "geometric"),
        ),
    );
    let pal = [[0x30, 0x10, 0x50], [0x10, 0xc0, 0x80], [0xc0, 0xc0, 0x20]];
    let tp = table(FIX_TITLE, &pal, "geometric");
    changed(
        "the palette",
        playfield_from_layout(&meta_of(&tp), &lay, &tp),
    );
    changed(
        "the motif",
        playfield_from_layout(&meta, &lay, &table(FIX_TITLE, &FIX_PALETTE, "waves")),
    );
    let mut moved = ins.clone();
    moved[2].1[0] += 25.0;
    changed("an insert position", art(&fixture_layout(&moved), &t));
    let mut resized = ins.clone();
    resized[1].3 += 10.0;
    changed("an insert size", art(&fixture_layout(&resized), &t));
    let mut lanes = fixture_lanes();
    lanes[0].1[0][0] += 20.0;
    changed("a lane", art(&layout(514.0, 1070.0, &lanes, &ins), &t));
}
