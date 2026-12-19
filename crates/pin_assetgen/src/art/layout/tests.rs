//! Unit tests of the layout-driven playfield art (#109 KP-028): analytic
//! pixel assertions (REQ-VIS-003, REQ-CAB-002, SPEC Appendix F.3) first,
//! then determinism and totality (R3, R11).

use super::*;
use crate::art::luma;
use pin_core::schema::layout::{Insert, Lane, LaneKind, Playfield};
use proptest::prelude::*;

const TABLE: &str = r##"
schema_version = 1
[meta]
id = "t"
name = "Layout Art"
author = "A"
version = "1"
script_entry = "rules.lua"
playfield_mesh = "playfield.glb"
players_max = 1
[balls]
profiles = ["standard_steel"]
[cabinet_switches]
left_flipper = 1
right_flipper = 2
left_upper = 3
right_upper = 4
action = 5
start = 6
launch = 7
tilt = 8
[[lamps]]
id = "probe_lamp"
number = 1
kind = "insert"
color = "#01fe03"
[[lamps]]
id = "plain"
number = 2
kind = "insert"
[[lamps]]
id = "dark"
number = 3
kind = "insert"
color = "#000000"
"##;

const PROBE: [u8; 3] = [0x01, 0xfe, 0x03];

fn table() -> TableManifest {
    TableManifest::from_toml_str(TABLE).unwrap()
}

fn table_with_motif(motif: &str) -> TableManifest {
    let text = format!("{TABLE}[theme]\nmotif = \"{motif}\"\n");
    TableManifest::from_toml_str(&text).unwrap()
}

fn meta() -> TableMeta {
    TableMeta {
        title: "Layout Art".into(),
        palette: vec![[0x10, 0x20, 0x40], [0xf2, 0xa9, 0x00], [0xe6, 0x39, 0x46]],
        seed: 0,
    }
}

fn layout(width: f32, length: f32) -> LayoutManifest {
    LayoutManifest {
        schema_version: 1,
        playfield: Playfield {
            width,
            length,
            wall_height: 28.0,
        },
        walls: vec![],
        posts: vec![],
        lanes: vec![],
        ramps: vec![],
        decks: vec![],
        inserts: vec![],
    }
}

fn px(img: &Image, c: i64, r: i64) -> [u8; 3] {
    let o = (r as usize * img.width as usize + c as usize) * 3;
    [img.data[o], img.data[o + 1], img.data[o + 2]]
}

/// Bounding box `[c0, r0, c1, r1]` (inclusive) of the pixels of exactly
/// `rgb` within `window` (inclusive, clipped).
fn bbox_of(img: &Image, rgb: [u8; 3], window: [i64; 4]) -> Option<[i64; 4]> {
    let mut b: Option<[i64; 4]> = None;
    for r in window[1].max(0)..=window[3].min(i64::from(img.height) - 1) {
        for c in window[0].max(0)..=window[2].min(i64::from(img.width) - 1) {
            if px(img, c, r) == rgb {
                b = Some(match b {
                    None => [c, r, c, r],
                    Some(b) => [b[0].min(c), b[1].min(r), b[2].max(c), b[3].max(r)],
                });
            }
        }
    }
    b
}

/// The mesh's bounding-box centre (mm) of an insert shape, from the
/// generator's documented shapes (`pin_tablegen` `insert_outline`: the
/// triangle's centroid is its position, so its box centre sits `h / 6`
/// higher; the other shapes are centred on their position).
fn mesh_bbox_centre(shape: InsertShape, p: [f32; 2], size: f32) -> [f64; 2] {
    let (x, y, s) = (f64::from(p[0]), f64::from(p[1]), f64::from(size));
    match shape {
        InsertShape::Triangle => [x, y + s * libm::sqrt(0.75) / 6.0],
        _ => [x, y],
    }
}

/// REQ-VIS-003 / F.3 frame: an insert's exact-colour stroke is centred on
/// the insert's mesh at column `x * s`, row `(length - y) * s` within
/// 0.75 px, for every shape, at 1 px/mm and scaled down.
#[test]
fn req_vis_003_insert_stroke_frame_all_shapes() {
    for (w, l) in [(514.0f32, 1070.0f32), (4096.0, 2600.0), (300.0, 260.0)] {
        for shape in [
            InsertShape::Circle,
            InsertShape::Arrow,
            InsertShape::Triangle,
            InsertShape::Rect,
        ] {
            for (pos, size) in [
                ([257.0f32, 240.0f32], 18.0f32),
                ([101.3, 97.7], 31.0),
                ([150.25, 200.6], 9.5),
            ] {
                let mut lay = layout(w, l);
                lay.inserts.push(Insert {
                    lamp: "probe_lamp".into(),
                    position: pos,
                    shape,
                    size,
                });
                let img = playfield_from_layout(&meta(), &lay, &table());
                let s = f64::from(playfield_px_per_mm(&lay));
                let c = mesh_bbox_centre(shape, pos, size);
                let (cx, cy) = (c[0] * s, (f64::from(l) - c[1]) * s);
                let reach = (f64::from(size) + 10.0) * s;
                let win = [
                    (cx - reach) as i64,
                    (cy - reach) as i64,
                    (cx + reach) as i64,
                    (cy + reach) as i64,
                ];
                let b = bbox_of(&img, PROBE, win)
                    .unwrap_or_else(|| panic!("{shape:?} {pos:?}: no stroke"));
                let bc = [
                    (b[0] + b[2] + 1) as f64 / 2.0,
                    (b[1] + b[3] + 1) as f64 / 2.0,
                ];
                assert!(
                    (bc[0] - cx).abs() <= 0.75 && (bc[1] - cy).abs() <= 0.75,
                    "{w}x{l} {shape:?} {pos:?}: stroke centre {bc:?}, mesh centre {:?}",
                    [cx, cy]
                );
                // The stroke runs outward: its box is the shape's box plus
                // the stroke on each side (to the pixel).
                let half_w = match shape {
                    InsertShape::Arrow => 0.3,
                    _ => 0.5,
                } * f64::from(size)
                    + INSERT_STROKE_MM;
                let span = (b[2] + 1 - b[0]) as f64;
                assert!(
                    (span - 2.0 * half_w * s).abs() <= 1.5,
                    "{shape:?}: stroke width span {span}"
                );
                // The interior is the lamp colour mixed half with black.
                if s >= 1.0 && shape != InsertShape::Arrow {
                    assert_eq!(
                        px(&img, cx as i64, cy as i64),
                        mix(PROBE, BLACK, 128),
                        "{shape:?}"
                    );
                }
            }
        }
    }
}

/// F.3: lane rails are stroked in exactly `palette_color(meta, 1)` at the
/// midpoint of each straight segment ± width / 2; the arrow's centroid
/// pixel is exactly `palette_color(meta, 2)` and its tip points along the
/// lane's travel direction.
#[test]
fn f3_lane_outlines_and_arrows() {
    let m = meta();
    let points = vec![
        [120.0f32, 150.0f32],
        [140.0, 330.0],
        [300.0, 480.0],
        [420.0, 500.0],
    ];
    let width = 32.0f32;
    let mut lay = layout(514.0, 1070.0);
    lay.lanes.push(Lane {
        kind: LaneKind::Inlane,
        points: points.clone(),
        width,
    });
    let img = playfield_from_layout(&m, &lay, &table());
    let l = 1070.0f64;
    let at = |img: &Image, p: [f64; 2]| px(img, p[0] as i64, (l - p[1]) as i64);
    for k in 0..points.len() - 1 {
        let (a, b) = (points[k], points[k + 1]);
        let (dx, dy) = (f64::from(b[0] - a[0]), f64::from(b[1] - a[1]));
        let len = libm::sqrt(dx * dx + dy * dy);
        let n = [-dy / len, dx / len];
        let mid = [f64::from(a[0] + b[0]) / 2.0, f64::from(a[1] + b[1]) / 2.0];
        for side in [1.0, -1.0] {
            let h = side * f64::from(width) / 2.0;
            let p = [mid[0] + n[0] * h, mid[1] + n[1] * h];
            assert_eq!(at(&img, p), palette_color(&m, 1), "segment {k} side {side}");
        }
        // The lane's centre line is not stroked.
        assert_ne!(at(&img, mid), palette_color(&m, 1), "segment {k} centre");
    }
    // The arrow: centroid 30 mm behind points[0], tip along the travel.
    let d = {
        let (dx, dy) = (
            f64::from(points[1][0] - points[0][0]),
            f64::from(points[1][1] - points[0][1]),
        );
        let len = libm::sqrt(dx * dx + dy * dy);
        [dx / len, dy / len]
    };
    let p0 = [f64::from(points[0][0]), f64::from(points[0][1])];
    let c = [p0[0] - 30.0 * d[0], p0[1] - 30.0 * d[1]];
    assert_eq!(at(&img, c), palette_color(&m, 2), "arrow centroid");
    let toward_tip = [c[0] + 8.0 * d[0], c[1] + 8.0 * d[1]];
    let behind_base = [c[0] - 10.0 * d[0], c[1] - 10.0 * d[1]];
    let beyond_tip = [c[0] + 18.0 * d[0], c[1] + 18.0 * d[1]];
    assert_eq!(
        at(&img, toward_tip),
        palette_color(&m, 2),
        "towards the tip"
    );
    assert_ne!(
        at(&img, behind_base),
        palette_color(&m, 2),
        "behind the base"
    );
    assert_ne!(at(&img, beyond_tip), palette_color(&m, 2), "beyond the tip");
    // A lane drawn the other way round moves its arrow to the other end.
    let mut rev = lay.clone();
    rev.lanes[0].points.reverse();
    let img2 = playfield_from_layout(&m, &rev, &table());
    assert_ne!(at(&img2, c), palette_color(&m, 2));
}

/// F.3 title: the band lies inside the playfield, is centred at 62 % of the
/// length, is not flat (luminance standard deviation > 8) and carries the
/// title text.
#[test]
fn f3_title_band() {
    for (w, l) in [(514.0f32, 1070.0f32), (514.0, 40.0), (3000.0, 6000.0)] {
        let lay = layout(w, l);
        let b = title_band_mm(&lay);
        assert!(b[0] < b[2] && b[1] < b[3], "{b:?}");
        assert!(
            b[0] >= 0.0 && b[2] <= w && b[1] >= 0.0 && b[3] <= l,
            "{b:?}"
        );
        let want_h = if l < 56.0 { l } else { 56.0 };
        assert!((b[3] - b[1] - want_h).abs() < 1e-3, "{b:?}");
        if l >= 200.0 {
            assert!(((b[1] + b[3]) / 2.0 - 0.62 * l).abs() < 1e-2, "{b:?}");
        }
    }
    let lay = layout(514.0, 1070.0);
    let m = meta();
    let img = playfield_from_layout(&m, &lay, &table());
    let b = title_band_mm(&lay);
    let (r0, r1) = ((1070.0 - b[3]) as i64 + 1, (1070.0 - b[1]) as i64 - 1);
    let mut lum = Vec::new();
    let mut text = 0;
    let fg = readable(palette_color(&m, 1), BLACK);
    for r in r0..r1 {
        for c in 0..514 {
            let p = px(&img, c, r);
            lum.push(f64::from(luma(p)));
            if p == fg {
                text += 1;
            }
        }
    }
    let mean = lum.iter().sum::<f64>() / lum.len() as f64;
    let var = lum.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / lum.len() as f64;
    assert!(libm::sqrt(var) > 8.0, "band std dev {}", libm::sqrt(var));
    assert!(text > 300, "title pixels {text}");
    // The band darkens the art.
    let outside = f64::from(luma(px(&img, 2, r1 + 4)));
    let band_bg = f64::from(luma(px(&img, 2, (r0 + r1) / 2)));
    assert!(band_bg < outside, "{band_bg} {outside}");
    // The title is the theme's: `[theme] title`, else `meta.name`.
    let themed =
        TableManifest::from_toml_str(&format!("{TABLE}[theme]\ntitle = \"Other\"\n")).unwrap();
    let other = playfield_from_layout(&m, &lay, &themed);
    assert_ne!(other, img);
    let differs = |r: i64| (0..514).any(|c| px(&other, c, r) != px(&img, c, r));
    assert!((r0..r1).any(differs));
    assert!(!(0..r0 - 1).any(differs) && !(r1 + 1..1070).any(differs));
}

/// F.3 labels: the lamp id upper-cased with `_` as a space, below the
/// insert, at least 2 mm clear of its stroke, in another colour.
#[test]
fn f3_insert_labels() {
    assert_eq!(label_text("lane_1_lamp"), "LANE 1 LAMP");
    assert_eq!(label_text(&"x".repeat(100)).len(), MAX_LABEL_CHARS);
    let m = meta();
    let fg = readable(palette_color(&m, 1), BLACK);
    for lamp in ["probe_lamp", "plain", "dark"] {
        let mut lay = layout(514.0, 1070.0);
        lay.inserts.push(Insert {
            lamp: lamp.into(),
            position: [257.0, 300.0],
            shape: InsertShape::Circle,
            size: 20.0,
        });
        let img = playfield_from_layout(&m, &lay, &table());
        let stroke = lamp_rgb(&table(), lamp);
        assert_ne!(fg, stroke);
        // Stroke bottom: y = 300 - 10 - 3 = 287 mm, image y 783: the last
        // row whose centre (r + 0.5) is at most 783 is 782.
        let sb = bbox_of(&img, stroke, [220, 740, 294, 800]).unwrap();
        assert_eq!(sb[3], 782, "{lamp}");
        let label_rows: Vec<i64> = (sb[3] + 1..sb[3] + 30)
            .filter(|&r| (200..314).any(|c| px(&img, c, r) == fg))
            .collect();
        assert!(!label_rows.is_empty(), "{lamp}: no label");
        // Two mm clear: rows between the stroke and the label's outline.
        let outline_row = label_rows[0] - 1;
        let gap_rows = outline_row - sb[3] - 1;
        assert!(gap_rows >= 2, "{lamp}: gap {gap_rows}");
        // The label is centred on the insert's x.
        let cols: Vec<i64> = (0..514)
            .filter(|&c| label_rows.iter().any(|&r| px(&img, c, r) == fg))
            .collect();
        let centre = (cols[0] + cols[cols.len() - 1] + 1) as f64 / 2.0;
        assert!(
            (centre - 257.0).abs() <= 3.0,
            "{lamp}: label centre {centre}"
        );
        // Nothing below the stroke uses the stroke colour.
        for r in sb[3] + 1..sb[3] + 30 {
            for c in 180..334 {
                assert_ne!(px(&img, c, r), stroke, "{lamp} at {c},{r}");
            }
        }
    }
    assert_eq!(lamp_rgb(&table(), "plain"), WHITE);
    assert_eq!(lamp_rgb(&table(), "missing"), WHITE);
    assert_eq!(lamp_rgb(&table(), "dark"), BLACK);
}

/// A label that would overlap an earlier one moves down a line; a label
/// whose colour would equal its stroke picks another.
#[test]
fn labels_stagger_and_avoid_the_stroke_colour() {
    let mut placed = Vec::new();
    let m = meta();
    let mut img = Image::new(514, 1070, ColorType::Rgb);
    let f = Frame {
        s: 1.0,
        length: 1070.0,
    };
    for x in [200.0, 240.0] {
        label(
            &mut img,
            f,
            &m,
            "probe_lamp",
            x,
            490.0,
            WHITE,
            &mut placed,
            None,
            crate::art::look::Look::LEGACY,
            None,
        );
    }
    assert_eq!(placed.len(), 2);
    assert!(placed[1][1] >= placed[0][3], "{placed:?}");
    let fg = readable(palette_color(&m, 1), BLACK);
    let mut img = Image::new(200, 100, ColorType::Rgb);
    let f = Frame {
        s: 1.0,
        length: 100.0,
    };
    label(
        &mut img,
        f,
        &m,
        "a_b",
        100.0,
        80.0,
        fg,
        &mut Vec::new(),
        None,
        crate::art::look::Look::LEGACY,
        None,
    );
    assert!(img.data.chunks_exact(3).all(|p| p != fg));
    assert!(img.data.chunks_exact(3).any(|p| p != [0, 0, 0]));
}

#[test]
fn px_per_mm_and_size() {
    assert_eq!(playfield_px_per_mm(&layout(514.0, 1070.0)), 1.0);
    assert_eq!(playfield_px_per_mm(&layout(2048.0, 2048.0)), 1.0);
    assert_eq!(playfield_px_per_mm(&layout(4096.0, 1000.0)), 0.5);
    assert_eq!(playfield_size_px(&layout(4096.0, 1000.0)), (2048, 500));
    assert_eq!(playfield_size_px(&layout(514.0, 1070.0)), (514, 1070));
    assert_eq!(playfield_px_per_mm(&layout(f32::NAN, f32::INFINITY)), 1.0);
    assert_eq!(playfield_size_px(&layout(f32::NAN, -5.0)), (1, 1));
    assert_eq!(playfield_size_px(&layout(f32::MAX, 0.5)), (2048, 1));
    let img = playfield_from_layout(&meta(), &layout(514.0, 1070.0), &table());
    assert_eq!(
        (img.width, img.height, img.color),
        (514, 1070, ColorType::Rgb)
    );
}

#[test]
fn motifs_differ_and_unknown_ids_hash() {
    assert_eq!(motif_index("geometric"), 0);
    assert_eq!(motif_index("dots"), 3);
    assert!(motif_index("anything-else") < MOTIFS.len());
    let lay = layout(300.0, 400.0);
    let imgs: Vec<Image> = MOTIFS
        .iter()
        .chain(["zz-unknown"].iter())
        .map(|m| playfield_from_layout(&meta(), &lay, &table_with_motif(m)))
        .collect();
    for i in 0..imgs.len() {
        for j in i + 1..imgs.len() {
            assert_ne!(imgs[i], imgs[j], "motifs {i} {j}");
        }
    }
    // No [theme]: the default motif "geometric".
    assert_eq!(
        playfield_from_layout(&meta(), &lay, &table()),
        playfield_from_layout(&meta(), &lay, &table_with_motif("geometric"))
    );
}

/// R3: the same inputs give the same image; each input changes it.
#[test]
fn deterministic_and_input_sensitive() {
    let mut lay = layout(514.0, 1070.0);
    lay.inserts.push(Insert {
        lamp: "probe_lamp".into(),
        position: [100.0, 200.0],
        shape: InsertShape::Rect,
        size: 20.0,
    });
    lay.lanes.push(Lane {
        kind: LaneKind::Outlane,
        points: vec![[40.0, 320.0], [60.0, 180.0]],
        width: 32.0,
    });
    let (m, t) = (meta(), table());
    let base = playfield_from_layout(&m, &lay, &t);
    assert_eq!(base, playfield_from_layout(&m, &lay, &t));
    let mut m2 = m.clone();
    m2.title.push('X');
    assert_ne!(base, playfield_from_layout(&m2, &lay, &t), "title");
    let mut m3 = m.clone();
    m3.palette[0][0] ^= 0x40;
    assert_ne!(base, playfield_from_layout(&m3, &lay, &t), "palette");
    assert_ne!(
        base,
        playfield_from_layout(&m, &lay, &table_with_motif("circuit")),
        "motif"
    );
    let mut l2 = lay.clone();
    l2.inserts[0].position[0] += 3.0;
    assert_ne!(base, playfield_from_layout(&m, &l2, &t), "insert position");
    let mut l3 = lay.clone();
    l3.lanes[0].points[1][1] += 5.0;
    assert_ne!(base, playfield_from_layout(&m, &l3, &t), "lane point");
}

/// R11 / §g: non-finite and degenerate values never panic.
#[test]
fn non_finite_values_do_not_panic() {
    let bad = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -3.0,
        f32::MAX,
        f32::MIN,
    ];
    for &v in &bad {
        let mut lay = layout(514.0, 1070.0);
        lay.inserts.push(Insert {
            lamp: "probe_lamp".into(),
            position: [v, 100.0],
            shape: InsertShape::Arrow,
            size: 18.0,
        });
        lay.inserts.push(Insert {
            lamp: "plain".into(),
            position: [100.0, 100.0],
            shape: InsertShape::Triangle,
            size: v,
        });
        lay.lanes.push(Lane {
            kind: LaneKind::Orbit,
            points: vec![[10.0, 10.0], [v, 50.0], [80.0, 90.0]],
            width: 20.0,
        });
        lay.lanes.push(Lane {
            kind: LaneKind::Orbit,
            points: vec![[10.0, 10.0], [50.0, 50.0]],
            width: v,
        });
        lay.lanes.push(Lane {
            kind: LaneKind::Shooter,
            points: vec![[10.0, 10.0], [10.0, 10.0], [10.0, 10.0]],
            width: 5.0,
        });
        let img = playfield_from_layout(&meta(), &lay, &table());
        assert_eq!(img.data.len(), 514 * 1070 * 3);
        let lay = layout(v, v);
        let img = playfield_from_layout(&meta(), &lay, &table());
        assert!(img.width <= PLAYFIELD_MAX_SIDE_PX && img.height <= PLAYFIELD_MAX_SIDE_PX);
    }
    // A full reversal and a hairpin keep the rails finite.
    let mut lay = layout(514.0, 1070.0);
    lay.lanes.push(Lane {
        kind: LaneKind::Orbit,
        points: vec![
            [100.0, 100.0],
            [200.0, 100.0],
            [100.0, 100.0],
            [100.0, 101.0],
        ],
        width: 40.0,
    });
    let _ = playfield_from_layout(&meta(), &lay, &table());
}

#[test]
fn geometry_helpers() {
    let sq = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
    assert!(inside(&sq, 5.0, 5.0));
    assert!(!inside(&sq, 15.0, 5.0));
    assert_eq!(centre_range(f64::NAN, 1.0, 10), (0, 0));
    assert_eq!(centre_range(2.0, 1.0, 10), (0, 0));
    assert_eq!(centre_range(-1e300, 1e300, 10), (0, 10));
    assert_eq!(centre_open_range(0.5, 2.5, 10), (0, 2));
    assert_eq!(centre_open_range(2.5, 0.5, 10), (0, 0));
    assert_eq!(seg_dist([0.0, 5.0], [0.0, 0.0], [0.0, 0.0]).0, 5.0);
    assert!(unit([0.0, 0.0]).is_none());
    // A zero-length capsule still visits its disc's box.
    let mut n = 0;
    for_capsule(10, 10, [5.0, 5.0], [5.0, 5.0], 1.0, |_, _, _| n += 1);
    assert!(n >= 4);
    let mut n = 0;
    for_capsule(10, 10, [5.0, 5.0], [f64::NAN, 5.0], 1.0, |_, _, _| n += 1);
    assert_eq!(n, 0);
    let mut img = Image::new(4, 4, ColorType::Rgb);
    // Text entirely off the image is skipped.
    text_clipped(&mut img, FONT_5X7, "A", -100, -100, 1, WHITE, BLACK);
    text_clipped(&mut img, FONT_5X7, "A", i64::MAX, 0, 1, WHITE, BLACK);
    assert!(img.data.iter().all(|&b| b == 0));
    text_clipped(&mut img, FONT_5X7, "A", -2, -2, 1, WHITE, BLACK);
    assert!(img.data.iter().any(|&b| b != 0));
}

fn arb_point() -> impl Strategy<Value = [f32; 2]> {
    [-6000.0f32..6000.0, -6000.0f32..6000.0]
}

fn arb_shape() -> impl Strategy<Value = InsertShape> {
    prop_oneof![
        Just(InsertShape::Circle),
        Just(InsertShape::Arrow),
        Just(InsertShape::Triangle),
        Just(InsertShape::Rect),
    ]
}

fn arb_layout() -> impl Strategy<Value = LayoutManifest> {
    (
        -100.0f32..3000.0,
        -100.0f32..3000.0,
        prop::collection::vec(
            (prop::collection::vec(arb_point(), 0..6), -10.0f32..1000.0),
            0..40,
        ),
        prop::collection::vec((arb_point(), arb_shape(), -5.0f32..400.0, 0..4usize), 0..40),
    )
        .prop_map(|(w, l, lanes, inserts)| {
            let mut lay = layout(w, l);
            lay.lanes = lanes
                .into_iter()
                .map(|(points, width)| Lane {
                    kind: LaneKind::Inlane,
                    points,
                    width,
                })
                .collect();
            lay.inserts = inserts
                .into_iter()
                .map(|(position, shape, size, k)| Insert {
                    lamp: ["probe_lamp", "plain", "dark", "missing_lamp"][k].into(),
                    position,
                    shape,
                    size,
                })
                .collect();
            lay
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// R11 / §g: random layouts never panic and stay within the size cap.
    #[test]
    fn random_layouts_are_total(lay in arb_layout(), title in "[ -~]{0,60}") {
        let m = TableMeta { title, ..meta() };
        let img = playfield_from_layout(&m, &lay, &table());
        prop_assert!(img.width >= 1 && img.width <= PLAYFIELD_MAX_SIDE_PX);
        prop_assert!(img.height >= 1 && img.height <= PLAYFIELD_MAX_SIDE_PX);
        prop_assert_eq!(img.data.len(), img.width as usize * img.height as usize * 3);
        prop_assert_eq!((img.width, img.height), playfield_size_px(&lay));
    }

    /// R11: bounded random bytes: the art of whatever parses never panics.
    #[test]
    fn random_bytes_are_total(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        if let Ok(text) = core::str::from_utf8(&bytes)
            && let Ok(lay) = LayoutManifest::from_toml_str(text)
        {
            let _ = playfield_from_layout(&meta(), &lay, &table());
        }
    }

    /// Numeric helper: `title_band_mm` is always a valid box inside the
    /// playfield.
    #[test]
    fn title_band_is_inside(w in -10.0f32..6000.0, l in -10.0f32..6000.0) {
        let lay = layout(w, l);
        let b = title_band_mm(&lay);
        let (pw, pl) = playfield_mm(&lay);
        prop_assert!(b[0] < b[2] && b[1] < b[3]);
        prop_assert!(b[0] >= 0.0 && b[1] >= 0.0 && b[2] <= pw && b[3] <= pl);
    }

    /// Numeric helper: the scale keeps both sides within the cap and is 1
    /// up to it.
    #[test]
    fn scale_caps_the_sides(w in 1.0f32..20000.0, l in 1.0f32..20000.0) {
        let lay = layout(w, l);
        let s = playfield_px_per_mm(&lay);
        let (iw, ih) = playfield_size_px(&lay);
        prop_assert!(iw <= PLAYFIELD_MAX_SIDE_PX && ih <= PLAYFIELD_MAX_SIDE_PX);
        if w <= 2048.0 && l <= 2048.0 {
            prop_assert_eq!(s, 1.0);
        } else {
            prop_assert!(iw == PLAYFIELD_MAX_SIDE_PX || ih == PLAYFIELD_MAX_SIDE_PX);
        }
    }
}

#[test]
fn req_vis_003_supersampled_print_keeps_mm_registration_and_bounds() {
    let style = table_with_motif("dots");
    for (w, width) in [(514., 984), (584., 1118)] {
        let mut lay = layout(w, 1070.);
        for pos in [[130., 440.], [w - 1., 1069.]] {
            lay.inserts.push(Insert {
                lamp: "probe_lamp".into(),
                position: pos,
                shape: InsertShape::Circle,
                size: 20.,
            });
        }
        let print = playfield_from_layout_hd(&meta(), &lay, &style);
        assert_eq!((print.width, print.height), (width, 2048));
        // Probe the exact saturated ink inside an antialiased 3 mm outline.
        let s = 2048. / 1070.;
        let [x, y] = [130. * s, 630. * s];
        let [l, t, r, b] = bbox_of(
            &print,
            PROBE,
            [x as i64 - 28, y as i64 - 28, x as i64 + 28, y as i64 + 28],
        )
        .unwrap();
        for (lo, hi, mid) in [(l, r, x), (t, b, y)] {
            assert!(((lo + hi + 1) as f64 / 2. - mid).abs() < 1.);
            assert!(((hi - lo + 1) as f64 - 26. * s).abs() < 2.);
        }
        // The cropped corner still retains the visible part of its ring.
        assert!(
            bbox_of(
                &print,
                PROBE,
                [i64::from(width) - 30, 0, i64::from(width), 30]
            )
            .is_some()
        );
        assert!(print.data.len() < 7 * 1024 * 1024);
        if width == 984 {
            assert_eq!(
                print.to_png(),
                playfield_from_layout_hd(&meta(), &lay, &style).to_png()
            );
            let original = playfield_from_layout(&meta(), &lay, &style);
            assert_eq!((original.width, original.height), (514, 1070));
            assert_eq!(
                playfield_from_layout_hd(&meta(), &lay, &table()),
                playfield_from_layout(&meta(), &lay, &table())
            );
        }
    }
}
