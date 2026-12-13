//! Visual model of the cabinet. Keep the mechanical interchange mesh,
//! named controls, texture quads and their UVs stable. Join hardware of
//! the same finish in the existing static draws rather than submitting
//! a new draw for each rail, screw, grille louvre and trim strip.

use super::backbox::Face;
use super::mesh::{Axis, MeshMm};
use super::{M_BACKBOX, M_BODY, M_GRILLE, M_TRIM, glb};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::cabinet::{BackboxTopProfile, CabinetGeometry};

/// A profile revolved about the face normal. Each (radius, relief)
/// sample is in millimetres. Connect the last sample to the first for
/// an annular section with a clear centre. CCW in (radius, relief).
fn bezel(mesh: &mut MeshMm, f: &Face, u: f64, v: f64, profile: &[(f64, f64)], steps: usize) {
    let point = |i: usize, (radius, relief): (f64, f64)| {
        let angle = core::f64::consts::TAU * (i % steps) as f64 / steps as f64;
        f.p(
            u + radius * libm::cos(angle),
            v + radius * libm::sin(angle),
            -relief,
        )
    };
    for i in 0..steps {
        for (j, &outer) in profile.iter().enumerate() {
            let inner = profile[(j + 1) % profile.len()];
            mesh.polygon(&[
                point(i, outer),
                point(i + 1, outer),
                point(i + 1, inner),
                point(i, inner),
            ]);
        }
    }
}

/// A horizontal or vertical face moulding with a 45 degree rolled edge.
/// The two faces run from the back to the front along the outward normal.
fn strip(mesh: &mut MeshMm, f: &Face, rect: [f64; 4], base: f64, height: f64) {
    let [l, b, r, t] = rect;
    let bevel = min_f64(height, 0.35 * min_f64(r - l, t - b));
    if bevel <= 0.0 {
        return;
    }
    let ring = |margin, z: f64| {
        vec![
            f.p(l + margin, b + margin, -z),
            f.p(r - margin, b + margin, -z),
            f.p(r - margin, t - margin, -z),
            f.p(l + margin, t - margin, -z),
        ]
    };
    mesh.loft(&[ring(0.0, base), ring(bevel, base + height)]);
}

fn speakers(g: &CabinetGeometry, f: &Face, bright: &mut MeshMm) {
    for grille in &g.backbox.grilles {
        let (u, v, r) = (
            f64::from(grille.u),
            f64::from(grille.v),
            f64::from(grille.diameter) * 0.5,
        );
        // A spun retaining ring, a narrow inner bead and a recessed
        // perforated face. All hardware stays within the grille footprint.
        if r < 12.0 {
            continue;
        }
        bezel(
            bright,
            f,
            u,
            v,
            &[
                (r * 0.83, 1.8),
                (r * 0.995, 1.8),
                (r * 0.995, 4.0),
                (r * 0.95, 7.5),
                (r * 0.88, 7.5),
                (r * 0.83, 4.5),
            ],
            48,
        );
        bezel(
            bright,
            f,
            u,
            v,
            &[
                (r * 0.76, 1.9),
                (r * 0.79, 1.9),
                (r * 0.785, 4.0),
                (r * 0.765, 4.0),
            ],
            40,
        );
        // Horizontal slats over the dark speaker cloth. Chords shorten
        // toward the rim so no corners intersect the inner bead.
        let spacing = r * 0.103;
        for row in -7..=7 {
            let y = f64::from(row) * spacing;
            let h = 0.18 * spacing;
            let half = libm::sqrt((0.755 * r).powi(2) - (y.abs() + h).powi(2));
            strip(
                bright,
                f,
                [u - half, v + y - h, u + half, v + y + h],
                2.1,
                1.6,
            );
        }
    }
}

fn surrounds(g: &CabinetGeometry, f: &Face, bright: &mut MeshMm) {
    let o = &g.backbox.translite_opening;
    let bottom = f64::from(o.bottom);
    let top = bottom + f64::from(o.height);
    let hw = f64::from(o.width) * 0.5;
    let margin = min_f64(
        f.w * 0.5 - hw,
        min_f64(
            bottom - f64::from(g.backbox.speaker_panel_height),
            f.v_top(f.w * 0.5, 0.0, 0.0) - top,
        ),
    );
    if margin > 6.0 {
        let d = min_f64(margin, 12.0) * 0.6;
        for y in [bottom - d - 1.0, top + 1.0] {
            strip(
                bright,
                f,
                [-hw - d - 1.0, y, hw + d + 1.0, y + d],
                -0.2,
                2.8,
            );
        }
        for sign in [-1.0, 1.0] {
            let x = sign * (hw + 1.0 + d * 0.5);
            strip(
                bright,
                f,
                [x - d * 0.5, bottom - 0.8, x + d * 0.5, top + 0.8],
                -0.2,
                2.8,
            );
            let post = sign * (hw + f.w * 0.5) * 0.5;
            if f.w * 0.5 - hw > 20.0 {
                for y in [bottom + 13.0, top - 13.0] {
                    bezel(
                        bright,
                        f,
                        post,
                        y,
                        &[(2.0, -0.2), (5.0, -0.2), (4.0, 2.0), (2.0, 2.0)],
                        8,
                    );
                }
            }
        }
    }
    let sd = &g.backbox.score_display;
    let x = f64::from(sd.width) * 0.5;
    let mid = f64::from(sd.centre_v);
    let y = f64::from(sd.height) * 0.5;
    let clearance = g
        .backbox
        .grilles
        .iter()
        .all(|gr| f64::from(gr.u.abs() - gr.diameter * 0.5) > x + 9.0);
    if clearance
        && mid - y >= 9.0
        && mid + y + 9.0 <= f64::from(g.backbox.speaker_panel_height)
        && x + 9.0 < f.w * 0.5
    {
        for x0 in [-x - 8.0, x + 1.0] {
            strip(bright, f, [x0, mid - y, x0 + 7.0, mid + y], -0.25, 3.0);
        }
        for y0 in [mid - y - 8.0, mid + y + 1.0] {
            strip(bright, f, [-x - 8.0, y0, x + 8.0, y0 + 7.0], -0.25, 3.0);
        }
    }
}

/// Neoprene neck cover between the shoulder of the body and the head.
/// Mount on the casing behind the playfield, out of the path of balls.
fn neck(g: &CabinetGeometry, f: &Face, dark: &mut MeshMm, bright: &mut MeshMm) {
    let hw = 0.5 * f64::from(g.body.width) - f64::from(g.body.side_rail.width) - 2.0;
    let rear_top = g.floor_height_mm(0.0, f64::from(g.body.length), f64::from(g.body.rear_height));
    let back = min_f64(f.rear(), f64::from(g.body.length)) - 8.0;
    let front = f.y0 + 10.0;
    if hw < 100.0 || f.zb - rear_top < 55.0 || back - front < 60.0 || f.w * 0.5 < hw {
        return;
    }
    dark.aabb([-hw, front, rear_top - 4.0], [hw, back, f.zb + 0.5]);
    for y in [rear_top + 9.0, f.zb - 12.0] {
        dark.extrude_x(
            &[
                [front + 0.5, y],
                [front + 0.5, y + 6.0],
                [front - 5.0, y + 5.0],
                [front - 5.0, y + 2.0],
            ],
            -hw,
            hw,
        );
    }
    for sign in [-1.0, 1.0] {
        let x = (hw - 20.0) * sign;
        bright.aabb(
            [x - 12.0, front - 5.0, rear_top + 17.0],
            [x + 12.0, front + 0.5, f.zb - 16.0],
        );
        for z in [rear_top + 23.0, f.zb - 22.0] {
            dark.lathe(
                [x, front - 4.5, z],
                Axis::NegY,
                &[(0.0, 4.8), (2.0, 4.8), (3.0, 3.2)],
                6,
            );
        }
    }
}

/// Paired banks of ventilation slots over the amplifier. Follow the
/// actual top slope. The arched variant keeps its continuous crown.
fn vents(g: &CabinetGeometry, f: &Face, dark: &mut MeshMm) {
    let y0 = f.y_ft + f.t;
    let depth = f.rear() - y0;
    if g.backbox.top_profile == BackboxTopProfile::Arched || depth < 50.0 || f.w < 150.0 {
        return;
    }
    for sign in [-1.0, 1.0] {
        let x = sign * f.w * 0.24;
        for k in -6..=6 {
            let center = x + f64::from(k) * f.w * 0.023;
            let w = f.w * 0.006;
            dark.extrude_y(
                &[
                    [center - w, -0.2],
                    [center + w, -0.2],
                    [center + w, 1.0],
                    [center + 0.55 * w, 3.5],
                    [center - w, 3.5],
                ],
                y0 + depth * 0.19,
                y0 + depth * 0.81,
                |y| f.z_top(center, y),
            );
        }
    }
}

fn rail_caps(g: &CabinetGeometry, dark: &mut MeshMm) {
    let side = &g.body.side_rail;
    let w = f64::from(side.width);
    let length = f64::from(g.body.length);
    if w < 11.0 || length < 180.0 || side.height < 5.0 {
        return;
    }
    let height = |y: f64| {
        g.floor_height_mm(
            0.0,
            y,
            f64::from(g.body.front_height)
                + y / length * f64::from(g.body.rear_height - g.body.front_height),
        ) + f64::from(side.height)
    };
    for sign in [-1.0, 1.0] {
        let x = sign * (f64::from(g.body.width) - w) * 0.5;
        dark.extrude_y(
            &[
                [x - 2.5, -2.0],
                [x + 2.5, -2.0],
                [x + 2.5, 0.3],
                [x + 1.5, 1.1],
                [x - 1.5, 1.1],
                [x - 2.5, 0.3],
            ],
            18.0,
            length - 18.0,
            height,
        );
        for k in 0..=4 {
            let y = 42.0 + (length - 84.0) * f64::from(k) / 4.0;
            dark.lathe(
                [x, y, height(y)],
                Axis::PosZ,
                &[(-3.5, 4.8), (1.3, 4.8), (2.5, 3.4)],
                8,
            );
        }
    }
}

/// The grip strips keep the centre of the bar and the button travel free.
fn grip(g: &CabinetGeometry, dark: &mut MeshMm, bright: &mut MeshMm) {
    let hw = f64::from(g.body.width) * 0.5 - f64::from(g.body.wall_thickness);
    let y = f64::from(g.body.lockdown_bar.depth) * 0.5;
    let z = g.lockdown_bar_top_height_mm();
    let x0 = f64::from(g.controls.action_button[0].abs()) + 40.0;
    if hw < x0 + 80.0 || y < 24.0 || g.body.lockdown_bar.height < 4.0 {
        return;
    }
    for sign in [-1.0, 1.0] {
        let a = sign * x0;
        let b = sign * (hw - 9.0);
        dark.extrude_x(
            &[
                [y - 8.0, z - 1.0],
                [y + 8.0, z - 1.0],
                [y + 8.0, z + 0.4],
                [y + 6.0, z + 1.5],
                [y - 6.0, z + 1.5],
                [y - 8.0, z + 0.4],
            ],
            min_f64(a, b),
            max_f64(a, b),
        );
        for x in [a + 9.0 * sign, b - 9.0 * sign] {
            bright.lathe(
                [x, y, z],
                Axis::PosZ,
                &[(0.2, 4.75), (1.8, 4.75), (2.7, 3.0)],
                8,
            );
        }
    }
}

/// Modify the display copy only. The existing draw names remain stable.
/// The hinge carries polished fittings. The grille batch carries the dark neck,
/// grille sockets, fasteners and vents. All are fixed in cabinet space.
pub(super) fn finish(g: &CabinetGeometry, nodes: &mut [glb::Node], mats: &mut [glb::Material]) {
    let f = Face::new(g);
    let mut dark = super::backbox::grilles(g).mesh;
    let mut bright = super::backbox::hinge(g).mesh;
    speakers(g, &f, &mut bright);
    surrounds(g, &f, &mut bright);
    neck(g, &f, &mut dark, &mut bright);
    vents(g, &f, &mut dark);
    rail_caps(g, &mut dark);
    grip(g, &mut dark, &mut bright);
    // Dark metal housing, gunmetal rails and a satin graphite rear wall.
    mats[M_BACKBOX].base_color = [0.035, 0.046, 0.064, 1.0];
    mats[M_BODY].base_color = [0.018, 0.022, 0.031, 1.0];
    mats[M_GRILLE].base_color = [0.012, 0.015, 0.021, 1.0];
    mats[M_GRILLE].metallic = 0.4;
    mats[M_GRILLE].roughness = 0.52;
    mats[M_TRIM].roughness = 0.31;
    // Leave a zero-grille node empty. Such a cabinet has no grille
    // batch, so attach its remaining hardware to the hinge batch.
    if g.backbox.grilles.is_empty() {
        let offset = bright.positions.len() as u32;
        bright.positions.append(&mut dark.positions);
        bright.normals.append(&mut dark.normals);
        bright
            .indices
            .extend(dark.indices.iter().map(|i| i + offset));
    }
    for n in nodes {
        match n.name {
            "cabinet.backbox.hinge" => n.mesh = Some(bright.to_glb()),
            "cabinet.backbox.translite_frame" => n.material = M_BACKBOX,
            "cabinet.backbox.grilles" if !g.backbox.grilles.is_empty() => {
                n.mesh = Some(dark.to_glb())
            }
            _ => {}
        }
    }
}
