//! The loader's table-wide spline totals hold for every generated table.

mod support;

use pin_core::schema::LayoutManifest;
use pin_core::schema::layout::{Lane, LaneKind, Playfield};
use pin_core::schema::table::{SplineDef, SplineKind, TableManifest};
use pin_tablegen::layout::generate;
use support::*;

/// `n` straight lanes of 1 m, each with two rails.
fn lanes(n: usize) -> LayoutManifest {
    LayoutManifest {
        schema_version: 1,
        playfield: Playfield {
            width: 514.0,
            length: 1070.0,
            wall_height: 28.0,
        },
        walls: vec![],
        posts: vec![],
        lanes: (0..n)
            .map(|i| {
                let x = 40.0 + 3.5 * i as f32;
                Lane {
                    kind: LaneKind::Orbit,
                    points: vec![[x, 50.0], [x, 550.0], [x, 1050.0]],
                    width: 34.0,
                }
            })
            .collect(),
        ramps: vec![],
        decks: vec![],
        inserts: vec![],
    }
}

fn bare_base() -> TableManifest {
    let mut base = apex_base();
    base.splines.clear();
    base
}

/// A wireform of `points` through-points zigzagging `width` mm, `step` mm
/// apart along the table.
fn zigzag(id: &str, points: usize, width: f32, step: f32) -> SplineDef {
    SplineDef {
        id: id.into(),
        kind: SplineKind::Wireform,
        layer: 0,
        gauge: Some(19.0),
        points: (0..points)
            .map(|i| [if i % 2 == 0 { 0.0 } else { width }, step * i as f32, 40.0])
            .collect(),
        roll_deg: None,
    }
}

#[test]
fn lanes_over_the_total_spline_length_are_refused() {
    // Two 1 m rails per lane: 198 m loads, 240 m does not.
    let (_, table, _) = load(&generate(&lanes(99), &bare_base()).unwrap(), "totals");
    assert_eq!(table.splines.len(), 198);
    let e = generate(&lanes(120), &bare_base()).unwrap_err();
    assert!(e.element.starts_with("lanes["), "{e}");
    assert!(e.message.contains("200 m of splines"), "{e}");
}

/// Base splines count too, by the curve's length: these chords sum to less
/// than 200 m, the curve through them does not.
#[test]
fn base_splines_count_by_curve_length() {
    let mut base = bare_base();
    base.splines = (0..4)
        .map(|i| zigzag(&format!("z{i}"), 99, 500.0, 100.0))
        .collect();
    let chords: f32 = 4.0 * 98.0 * libm::hypotf(0.5, 0.1);
    assert!(chords < 200.0, "{chords}");
    let e = generate(&lanes(0), &base).unwrap_err();
    assert_eq!(e.element, "splines[3]", "{e}");
    assert!(e.message.contains("200 m of splines"), "{e}");
}

#[test]
fn total_through_points_are_limited() {
    let mut base = bare_base();
    base.splines = (0..5)
        .map(|i| zigzag(&format!("z{i}"), 4000, 1.0, 1.0))
        .collect();
    let e = generate(&lanes(0), &base).unwrap_err();
    assert_eq!(e.element, "splines[4]", "{e}");
    assert!(e.message.contains("16384 spline through-points"), "{e}");
}
