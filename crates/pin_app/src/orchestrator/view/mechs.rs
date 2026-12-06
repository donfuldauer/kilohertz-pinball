//! The moving parts of the table view: the flipper bat mesh and the
//! table-frame model matrices of bats and balls (the renderer composes them
//! with the table → room transform each frame).

use super::Mat4;
use crate::orchestrator::table::FlipperOutline;
use pin_render::pbr::MeshGeometry;

/// `m · [p, 1]` (affine).
pub(super) fn transform(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let mut o = [0.0f32; 3];
    for (r, v) in o.iter_mut().enumerate() {
        *v = m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    }
    o
}

/// A unit bat: a box from `(0, −½, 0)` to `(1, ½, 1)`.
pub(super) fn unit_box() -> MeshGeometry {
    let mut g = MeshGeometry::default();
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 0.0, 1.0],
            [
                [0.0, -0.5, 1.0],
                [1.0, -0.5, 1.0],
                [1.0, 0.5, 1.0],
                [0.0, 0.5, 1.0],
            ],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [0.0, -0.5, 0.0],
                [0.0, 0.5, 0.0],
                [1.0, 0.5, 0.0],
                [1.0, -0.5, 0.0],
            ],
        ),
        (
            [1.0, 0.0, 0.0],
            [
                [1.0, -0.5, 0.0],
                [1.0, 0.5, 0.0],
                [1.0, 0.5, 1.0],
                [1.0, -0.5, 1.0],
            ],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [0.0, -0.5, 0.0],
                [0.0, -0.5, 1.0],
                [0.0, 0.5, 1.0],
                [0.0, 0.5, 0.0],
            ],
        ),
        (
            [0.0, 1.0, 0.0],
            [
                [0.0, 0.5, 0.0],
                [0.0, 0.5, 1.0],
                [1.0, 0.5, 1.0],
                [1.0, 0.5, 0.0],
            ],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [0.0, -0.5, 0.0],
                [1.0, -0.5, 0.0],
                [1.0, -0.5, 1.0],
                [0.0, -0.5, 1.0],
            ],
        ),
    ];
    for (n, quad) in faces {
        let base = g.positions.len() as u32;
        for p in quad {
            g.positions.push(p);
            g.normals.push(n);
        }
        g.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    g
}

/// Bat width and height (m) of the flipper draw.
const BAT_WIDTH_M: f32 = 0.012;
const BAT_HEIGHT_M: f32 = 0.02;

/// The table-frame model of a bat of `f` at `angle_rad` from rest.
pub(super) fn flipper_model(f: &FlipperOutline, angle_rad: f32) -> Mat4 {
    let a = f.rest_rad + angle_rad;
    let (s, c) = a.sin_cos();
    let [x, y, z] = f.base_m;
    [
        [c * f.length_m, s * f.length_m, 0.0, 0.0],
        [-s * BAT_WIDTH_M, c * BAT_WIDTH_M, 0.0, 0.0],
        [0.0, 0.0, BAT_HEIGHT_M, 0.0],
        [x, y, z, 1.0],
    ]
}

/// The table-frame model of a ball of radius `r` at `p`.
pub(super) fn ball_model(p: [f32; 3], r: f32) -> Mat4 {
    [
        [r, 0.0, 0.0, 0.0],
        [0.0, r, 0.0, 0.0],
        [0.0, 0.0, r, 0.0],
        [p[0], p[1], p[2], 1.0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flipper_model_maps_the_bat_tip() {
        let f = FlipperOutline {
            base_m: [0.1, 0.2, 0.0],
            length_m: 0.07,
            rest_rad: 0.0,
        };
        let m = flipper_model(&f, std::f32::consts::FRAC_PI_2);
        let tip = transform(&m, [1.0, 0.0, 0.0]);
        assert!(
            (tip[0] - 0.1).abs() < 1e-6 && (tip[1] - 0.27).abs() < 1e-6,
            "{tip:?}"
        );
    }

    #[test]
    fn ball_model_scales_and_places_the_unit_sphere() {
        let m = ball_model([0.1, 0.2, 0.3], 0.5);
        assert_eq!(transform(&m, [1.0, 0.0, 0.0]), [0.6, 0.2, 0.3]);
        let b = unit_box();
        assert_eq!(b.positions.len(), 24);
        assert_eq!(b.indices.len(), 36);
    }
}
