//! Pressed, turned and folded fittings on the generated case only. Millimetres
//! in cabinet space until upload. Each finish shares its stock opaque draw.

use super::super::{
    VisualMesh, cross,
    legs::{quad, spindle},
    normalize, sub,
};
use pin_core::schema::cabinet::{CabinetGeometry, preset_ids};

type Point = [f32; 3];

fn metres(p: Point) -> Point {
    p.map(|v| v * 0.001)
}

/// Loft a convex profile along its outward normal. Each end is a flat fan.
fn press(m: &mut VisualMesh, profile: &[[f32; 2]], point: impl Fn(f32, f32, bool) -> Point) {
    for end in [false, true] {
        let n = profile.len();
        let face = |i: usize| {
            let [a, b] = profile[if end { i } else { n - 1 - i }];
            metres(point(a, b, end))
        };
        let normal = normalize(cross(sub(face(1), face(0)), sub(face(2), face(0))));
        let start = m.positions.len() as u32;
        for i in 0..n {
            m.positions.push(face(i));
            m.normals.push(normal);
            if i >= 2 {
                m.indices
                    .extend([start, start + i as u32 - 1, start + i as u32]);
            }
        }
    }
    for i in 0..profile.len() {
        let [x, y] = profile[i];
        let [u, v] = profile[(i + 1) % profile.len()];
        quad(
            m,
            [
                point(x, y, false),
                point(u, v, false),
                point(u, v, true),
                point(x, y, true),
            ]
            .map(metres),
        );
    }
}

/// Front edge extrusion with a rolled leading edge, across the case.
fn lip(m: &mut VisualMesh, [x, y, z]: Point, width: f32, depth: f32, height: f32) {
    let h = height * 0.5;
    let r = (h * 0.72).min(4.);
    press(
        m,
        &[
            [r, -h],
            [depth, -h],
            [depth, h],
            [r, h],
            [0.25 * r, h - 0.25 * r],
            [0., h - r],
            [0., r - h],
            [0.25 * r, 0.25 * r - h],
        ],
        |u, v, end| {
            [
                x + if end { width * 0.5 } else { -width * 0.5 },
                y + u,
                z + v,
            ]
        },
    );
}

/// Cabinet spindle measured from the front plane. Reuse for side-facing
/// controls by rotating the resulting local points and normals about z.
fn turn(m: &mut VisualMesh, at: Point, side: f32, profile: &[(f32, f32)], steps: usize) {
    let begin = m.positions.len();
    let profile: Vec<_> = profile
        .iter()
        .map(|&(d, r)| (d * 0.001, r * 0.001))
        .collect();
    spindle(m, [0.; 3], -1., &profile, steps);
    let offset = metres(at);
    let rotate = |p: Point| {
        if side == 0. {
            p
        } else {
            [-side * p[1], side * p[0], p[2]]
        }
    };
    for (p, n) in m.positions[begin..].iter_mut().zip(&mut m.normals[begin..]) {
        *p = rotate(*p);
        for i in 0..3 {
            p[i] += offset[i];
        }
        *n = rotate(*n);
    }
}

struct Case<'a> {
    g: &'a CabinetGeometry,
    front: f32,
    bottom: f32,
    top: f32,
    half: f32,
}

impl<'a> Case<'a> {
    fn new(g: &'a CabinetGeometry) -> Self {
        let b = &g.backbox;
        let bottom = g.floor_height_mm(0., b.front_y.into(), b.bottom_z.into()) as f32;
        Self {
            g,
            front: b.front_y,
            bottom,
            top: bottom + b.height,
            half: b.width * 0.5,
        }
    }

    // Two raised banks. Black backing hides the simpler generated louvers.
    // The bent metal dividers leave open slots that show the recessed bed.
    fn crown(&self, m: &mut VisualMesh, black: bool) {
        let b = &self.g.backbox;
        let z = self.top;
        let y = self.front;
        if !black {
            lip(m, [0., y - 9., z - 1.], b.width + 10., 39., 16.);
            lip(m, [0., y - 9., self.bottom + 1.], b.width + 10., 38., 15.);
            lip(
                m,
                [0., y - 8., self.bottom + b.speaker_panel_height],
                b.width + 6.,
                14.,
                10.,
            );
        }
        for sign in [-1., 1.] {
            let x = b.width * 0.24 * sign;
            let pitch = b.width * 0.023;
            let w = 6.5 * pitch;
            if black {
                lip(m, [x, y + 51., z + 1.5], w * 2. + 6., 161., 6.);
            } else {
                for k in -6..=7 {
                    let center = x + (k as f32 - 0.5) * pitch;
                    press(
                        m,
                        &[
                            [-5., 3.],
                            [5., 3.],
                            [5., 6.],
                            [3., 8.],
                            [-3., 8.],
                            [-5., 6.],
                        ],
                        |u, v, end| [center + u, y + if end { 53. } else { 208. }, z + v],
                    );
                }
                for dy in [47., 207.] {
                    lip(m, [x, y + dy, z + 4.], 2. * w + 10., 9., 8.);
                }
                // Protective edge moulding wrapping around the end grain.
                press(
                    m,
                    &[
                        [-9., -12.],
                        [3., -12.],
                        [7., -9.],
                        [9., -4.],
                        [9., 12.],
                        [-9., 12.],
                    ],
                    |u, v, end| {
                        [
                            sign * (self.half + u),
                            y + v,
                            if end == (sign > 0.) {
                                z + 4.
                            } else {
                                self.bottom - 4.
                            },
                        ]
                    },
                );
                for dy in [30., b.depth - 31.] {
                    press(
                        m,
                        &[
                            [0., -6.],
                            [3., -6.],
                            [5., -4.],
                            [5., 4.],
                            [3., 6.],
                            [0., 6.],
                        ],
                        |u, v, end| {
                            [
                                sign * (self.half + u),
                                y + dy + v,
                                if end == (sign > 0.) {
                                    z - 4.
                                } else {
                                    self.bottom + 4.
                                },
                            ]
                        },
                    );
                }
            }
        }
    }

    fn speakers(&self, m: &mut VisualMesh, batch: Batch) {
        for grille in &self.g.backbox.grilles {
            let [x, y, z] = [grille.u, self.front, self.bottom + grille.v];
            match batch {
                Batch::Graphite => {
                    // Deep pressed cone, roll surround and dust cap inside
                    // the guard. The original plate remains behind the cone.
                    turn(
                        m,
                        [x, y, z],
                        0.,
                        &[
                            (1., 75.),
                            (13., 75.),
                            (18., 72.),
                            (19., 66.),
                            (17., 62.),
                            (12., 61.),
                            (13., 58.),
                            (12., 53.),
                            (6., 28.),
                            (6., 21.),
                            (9., 18.),
                            (11., 12.),
                            (12., 0.2),
                        ],
                        48,
                    );
                }
                Batch::Steel => {
                    turn(
                        m,
                        [x, y, z],
                        0.,
                        &[
                            (15., 74.),
                            (18.5, 72.),
                            (19.5, 70.),
                            (19.5, 68.),
                            (18., 67.),
                        ],
                        48,
                    );
                    for (a, b) in [(46., 46.), (-46., 46.), (-46., -46.), (46., -46.)] {
                        turn(
                            m,
                            [x + a, y, z + b],
                            0.,
                            &[(17., 2.6), (19., 2.6), (20., 1.5), (20., 0.5)],
                            8,
                        );
                    }
                }
                Batch::Mesh => {
                    // Crossed wire chords clipped to the rolled surround.
                    for dir in [-1., 1.] {
                        for k in -11..=11 {
                            let d = k as f32 * 5.25;
                            let l = (63.5 * 63.5 - d * d).sqrt();
                            let depth = 15. + dir * 0.85;
                            press(
                                m,
                                &[[-0.8, 0.], [0., -0.8], [0.8, 0.], [0., 0.8]],
                                |u, v, end| {
                                    let t = if end { l } else { -l };
                                    let c = std::f32::consts::FRAC_1_SQRT_2;
                                    [
                                        x + (t - dir * (u + d)) * c,
                                        y - depth - v,
                                        z + (dir * t + u + d) * c,
                                    ]
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    fn support(&self, m: &mut VisualMesh, steel: bool) {
        let b = &self.g.body;
        let y = self.front;
        let h = self.bottom;
        let top = self
            .g
            .floor_height_mm(0., b.length.into(), b.rear_height.into()) as f32;
        let w = b.width;
        if !steel {
            lip(m, [0., y - 8., h - 10.], w + 24., 225., 20.);
            lip(m, [0., y - 5., top + 20.], w - 37., 220., 12.);
            for i in 0..4 {
                lip(
                    m,
                    [0., y + 1., top + 37. + 12. * i as f32],
                    w - 145.,
                    15.,
                    6.,
                );
            }
        }
        for s in [-1., 1.] {
            let x = (w * 0.5 - 31.) * s;
            let z = top + 0.53 * (h - top);
            if steel {
                lip(m, [x, y - 3., z], 30., 17., h - top - 45.);
                for v in [top + 34., h - 34.] {
                    turn(
                        m,
                        [x, y, v],
                        0.,
                        &[(2., 6.), (5., 6.), (7., 4.), (7., 0.2)],
                        6,
                    );
                }
                turn(
                    m,
                    [s * (w * 0.5 + 3.), y + 44., z],
                    s,
                    &[
                        (0., 17.),
                        (7., 17.),
                        (9., 15.),
                        (9., 11.),
                        (13., 11.),
                        (15., 8.),
                        (15., 0.2),
                    ],
                    16,
                );
            } else {
                // Fold-out side cheeks extend down to the side rail.
                press(
                    m,
                    &[[0., top], [190., top], [213., h - 8.], [0., h - 8.]],
                    |a, v, end| {
                        [
                            s * (w * 0.5 + if end == (s > 0.) { 4. } else { -31. }),
                            y + a,
                            v,
                        ]
                    },
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Batch {
    Graphite,
    Mesh,
    Steel,
}

fn controls(g: &CabinetGeometry, m: &mut VisualMesh, steel: bool) {
    let c = &g.controls;
    let at = |[x, y, h]: Point| [x, y, g.floor_height_mm(x.into(), y.into(), h.into()) as f32];
    for (pos, side) in [
        (c.start_button, 0.),
        (c.left_flipper_button, -1.),
        (c.right_flipper_button, 1.),
    ] {
        let profile: &[(f32, f32)] = if steel {
            &[(3., 24.), (5., 24.), (6.5, 23.6), (7.4, 22.7), (7.4, 21.)]
        } else {
            &[
                (-2., 25.),
                (4., 25.),
                (6., 23.),
                (8.4, 21.),
                (8.4, 16.),
                (-1., 16.),
            ]
        };
        turn(m, at(pos), side, profile, 40);
    }
    let p = at(c.plunger);
    if steel {
        turn(
            m,
            p,
            0.,
            &[
                (5., 18.),
                (8., 18.),
                (10., 17.5),
                (12., 16.),
                (13.5, 14.),
                (14., 11.),
                (14., 8.),
            ],
            40,
        );
        for dx in [-20., 20.] {
            turn(
                m,
                [p[0] + dx, p[1], p[2]],
                0.,
                &[(4., 3.), (7., 3.), (8., 2.), (8., 0.3)],
                6,
            );
        }
    } else {
        turn(
            m,
            p,
            0.,
            &[
                (0., 27.),
                (5., 27.),
                (6.6, 25.5),
                (6.6, 16.),
                (13., 9.),
                (15., 8.),
                (15., 5.1),
                (4., 5.1),
            ],
            40,
        );
    }
}

fn rail(g: &CabinetGeometry, m: &mut VisualMesh, side: f32) {
    let b = &g.body;
    let s = &b.side_rail;
    let width = s.width;
    let hw = b.width * 0.5;
    let point = |a: f32, v: f32, end| {
        let y = if end == (side < 0.) { b.length } else { 0. };
        let h = if y > 0. {
            b.rear_height
        } else {
            b.front_height
        };
        let z = g.floor_height_mm(0., y.into(), h.into()) as f32;
        [side * (hw + a), y, z + v + s.height]
    };
    // Raised outboard shoulder and rolled skirt over the decal edge.
    press(
        m,
        &[
            [-8., -12.],
            [1., -22.],
            [3., -21.],
            [3., -3.],
            [2., 0.],
            [-1., 2.],
            [-4., 2.],
            [-8., 0.],
        ],
        point,
    );
    press(
        m,
        &[
            [-width, -9.],
            [-width + 7., -9.],
            [-width + 7., 0.],
            [-width + 4., 1.],
            [-width + 2., 0.],
        ],
        point,
    );
    m.material.roughness = 0.24;
}

pub(in super::super) fn standard(g: &CabinetGeometry) -> bool {
    preset_ids().iter().any(|id| {
        CabinetGeometry::preset(id).is_ok_and(|p| {
            p.backbox == g.backbox
                && p.body == g.body
                && p.controls == g.controls
                && p.trim == g.trim
        })
    })
}

/// Keep the frame-mounted bezel fixed. Only the 30 mm moulded cap
/// moves, along the stock button axis in its existing node.
pub(in super::super) fn button(m: &VisualMesh, g: &CabinetGeometry) -> Option<VisualMesh> {
    if !matches!(
        m.name.as_str(),
        "cabinet.button.left_flipper" | "cabinet.button.right_flipper" | "cabinet.button.start"
    ) || m.is_textured()
        || !standard(g)
    {
        return None;
    }
    let mut cap = m.clone();
    super::action_lens(&mut cap);
    let (_, axis, _) = super::part_of(&m.name);
    if axis[0] != 0. {
        for [x, y, _] in cap.positions.iter_mut().chain(&mut cap.normals) {
            (*x, *y) = (axis[0] * *y, -axis[0] * *x);
        }
    }
    Some(cap)
}

pub(in super::super) fn fit(m: &VisualMesh, g: &CabinetGeometry) -> Option<VisualMesh> {
    if !matches!(
        m.name.as_str(),
        "cabinet.backbox.translite"
            | "cabinet.backbox.shell"
            | "cabinet.backbox.grilles"
            | "cabinet.backbox.hinge"
            | "cabinet.backbox.translite_frame"
            | "cabinet.rail.left"
            | "cabinet.rail.right"
            | "cabinet.lockdown_bar"
            | "cabinet.plunger.rod"
    ) || m.is_textured()
        || !standard(g)
    {
        return None;
    }
    let case = Case::new(g);
    let mut out = m.clone();
    if m.name == "cabinet.backbox.translite" {
        // Seat the sheet in a routed rebate. The original full 19 mm
        // reveal cuts off the title from above. Keep artwork UVs intact.
        for p in &mut out.positions {
            p[1] -= (g.body.wall_thickness - 3.) * 0.001;
        }
        return Some(out);
    }
    // These stock metal batches have no image maps. Drop unused generator UVs.
    out.uvs.clear();
    match m.name.as_str() {
        "cabinet.backbox.shell" => {
            case.crown(&mut out, false);
            case.support(&mut out, false);
            out.material.roughness = 0.34;
            out.material.metallic = 0.22;
        }
        "cabinet.backbox.grilles" => {
            case.crown(&mut out, true);
            case.speakers(&mut out, Batch::Graphite);
            controls(g, &mut out, false);
            out.material.base_color = [0.005, 0.007, 0.009, 1.];
            out.material.roughness = 0.59;
        }
        "cabinet.backbox.hinge" => {
            case.speakers(&mut out, Batch::Steel);
            case.support(&mut out, true);
            controls(g, &mut out, true);
        }
        "cabinet.backbox.translite_frame" => {
            case.speakers(&mut out, Batch::Mesh);
            out.material.base_color = [0.080, 0.096, 0.120, 1.];
            // The grille receives a satin powder coat. Its 1.6 mm wires
            // project to less than one pixel at Standard in a 1080p window.
            out.material.roughness = 0.61;
            out.material.metallic = 0.12;
        }
        "cabinet.rail.left" => rail(g, &mut out, -1.),
        "cabinet.rail.right" => rail(g, &mut out, 1.),
        "cabinet.lockdown_bar" => {
            let top = g.lockdown_bar_top_height_mm() as f32;
            let width = g.body.width - 2. * g.body.wall_thickness;
            lip(&mut out, [0., -3., top - 10.], width, 21., 16.);
            lip(
                &mut out,
                [0., g.body.lockdown_bar.depth - 14., top - 7.],
                width,
                14.,
                11.,
            );
            out.material.roughness = 0.26;
        }
        "cabinet.plunger.rod" => {
            // A single turned shaft and palm grip. Keep the original
            // pivot and full 100 mm tail (20 mm remains at full pull).
            // Replacing the low-sided core prevents it breaking through
            // the waist and reflecting a second set of highlights.
            out.positions.clear();
            out.normals.clear();
            out.indices.clear();
            out.material.roughness = 0.205;
            turn(
                &mut out,
                [0.; 3],
                0.,
                &[
                    (-100., 4.75),
                    (54., 4.75),
                    (54., 7.),
                    (55., 8.),
                    (58., 8.),
                    (59., 13.5),
                    (60., 15.),
                    (63., 17.),
                    (66., 17.9),
                    (69., 18.),
                    (72., 17.5),
                    (76., 16.),
                    (78., 16.),
                    (81., 17.1),
                    (85., 17.5),
                    (89., 17.3),
                    (93., 16.2),
                    (97., 14.),
                    (100., 10.),
                    (101.5, 6.),
                    (102., 0.1),
                ],
                48,
            );
        }
        _ => return None,
    }
    Some(out)
}
