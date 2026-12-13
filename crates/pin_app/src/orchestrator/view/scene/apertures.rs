//! Open the generated playfield quad above each layer-zero scoop or VUK.
//! Reuse the exact cup lip vertices so oblique views see the inner wall
//! and the bottom, and the printed surface meets the cup without a gap.

use super::super::mechs::Hole;
use super::{IDENTITY, VisualMesh};

type Point = [f32; 2];

/// Only the generator's rectangular floor and closed kit cups qualify.
/// Unrecognised, transformed or pre-cut surfaces keep their own geometry.
pub(super) fn open_cups(meshes: &mut [VisualMesh], holes: &[Hole]) {
    if holes.is_empty() || holes.len() > 32 {
        return;
    }
    let Some(index) = meshes.iter().position(|m| m.name == "floor") else {
        return;
    };
    let floor = &meshes[index];
    let [_, _, [width, height, _], _] = floor.positions.as_slice() else {
        return;
    };
    let (w, h) = (*width, *height);
    if floor.model != IDENTITY
        || !(w > 0. && h > 0.)
        || floor.positions != [[0.; 3], [w, 0., 0.], [w, h, 0.], [0., h, 0.]]
        || floor.uvs != [[0., 1.], [1., 1.], [1., 0.], [0., 0.]]
        || floor.normals != [[0., 0., 1.]; 4]
        || floor.indices != [0, 1, 2, 0, 2, 3]
    {
        return;
    }

    let mut edges = Vec::new();
    let mut rows = vec![0., h];
    for cup in meshes.iter().filter(|m| {
        m.name.starts_with("visual:mech:") && m.name.ends_with("#cup") && m.model == IDENTITY
    }) {
        // The kit emits a band (bottom, top pairs) then its closed
        // bottom disc. Bound the scan conversion for untrusted bundles.
        if cup.positions.len() > 1024 {
            continue;
        }
        let rim: Vec<_> = cup
            .positions
            .iter()
            .filter(|p| p[2] == 0.)
            .map(|p| [p[0], p[1]])
            .collect();
        if rim.len() < 8 || cup.positions.len() != 3 * rim.len() + 1 {
            continue;
        }
        if rows.len() + rim.len() > 2048 {
            return;
        }
        if !holes.iter().any(|hole| {
            let [x, y, z] = hole.floor_m;
            hole.layer == 0
                && z == 0.
                && rim.iter().all(|&[a, b]| {
                    a > 0.
                        && a < w
                        && b > 0.
                        && b < h
                        && ((a - x).hypot(b - y) - hole.radius_m).abs() < 1e-5
                })
        }) {
            continue;
        }
        for (&a, &b) in rim.iter().zip(rim.iter().cycle().skip(1)) {
            rows.push(a[1]);
            if a[1] != b[1] {
                edges.push((a, b));
            }
        }
    }
    if edges.is_empty() {
        return;
    }
    rows.sort_by(f32::total_cmp);
    rows.dedup();
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    let mut cuts: Vec<Point> = Vec::new();
    // A band bounded by consecutive vertex y values has no interior
    // corners. Its filled spans are trapezoids, alternating with holes.
    for band in rows.windows(2) {
        let [lo, hi] = [band[0], band[1]];
        cuts.clear();
        cuts.extend([[0., 0.], [w, w]]);
        for &([x, y], [u, v]) in &edges {
            if y.min(v) <= lo && y.max(v) >= hi {
                let at = |t| {
                    if t == v {
                        u
                    } else {
                        x + (u - x) * ((t - y) / (v - y))
                    }
                };
                cuts.push([at(lo), at(hi)]);
            }
        }
        if cuts.len() > 66 || !cuts.len().is_multiple_of(2) {
            return;
        }
        cuts.sort_by(|a, b| (a[0] + a[1]).total_cmp(&(b[0] + b[1])));
        if cuts
            .windows(2)
            .any(|p| p[0][0] > p[1][0] || p[0][1] > p[1][1])
        {
            return;
        }
        for span in cuts.chunks_exact(2) {
            let [a, d] = span[0];
            let [b, c] = span[1];
            let i = positions.len() as u32;
            positions.extend([[a, lo, 0.], [b, lo, 0.], [c, hi, 0.], [d, hi, 0.]]);
            if b > a {
                indices.extend([i, i + 1, i + 2]);
            }
            if c > d {
                indices.extend([i, i + 2, i + 3]);
            }
        }
    }
    let floor = &mut meshes[index];
    floor.uvs = positions
        .iter()
        .map(|&[x, y, _]| [x / w, 1. - y / h])
        .collect();
    floor.normals = vec![[0., 0., 1.]; positions.len()];
    floor.positions = positions;
    floor.indices = indices;
}
