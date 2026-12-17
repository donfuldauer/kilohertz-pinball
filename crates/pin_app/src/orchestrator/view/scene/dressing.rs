//! Fixed scenic assemblies for the three reference layouts. Each author
//! opts in with a named plastic style. Dimensions in millimetres. Geometry
//! joins the static draw list at load, with one draw per shared finish.

use super::{IDENTITY, MaterialKind, VisualMesh, cross, lamp_parse_color, normalize, sub};
use pin_core::{TableManifest, schema::parts::PartKind};
pub(super) mod apron;
pub(super) mod bats;
mod bridge;
mod cards;
mod circuit;
#[cfg(test)]
mod clearance;
pub(in super::super) mod gates;
mod hardware;
mod occlusion;
pub(super) use occlusion::contact_shade;
pub(in super::super) mod motors;
pub(in super::super) mod period;
mod rails;
mod returns;
mod toys;
mod trough;
pub(in super::super) mod well;

type Point = [f32; 3];
const STEEL: usize = 0;
const BLACK: usize = 1;
const IVORY: usize = 2;
const PAINT: usize = 3;
const LENS: usize = 4;
const AMBER: usize = 5;

// A change anywhere in the interpolant can move the wire at a slot or
// change the bank over a fixed saddle. Only fit the stock assemblies.
fn stock_wire(table: &TableManifest, layer: u8, knots: &[Point]) -> bool {
    table.splines.iter().any(|s| {
        s.id == "ramp_wire"
            && s.kind == pin_core::schema::table::SplineKind::Wireform
            && s.layer == layer
            && s.gauge == Some(13.)
            && s.roll_deg.is_none()
            && s.points == knots
    })
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Model {
    Circuit,
    Deck,
    Lab,
}

pub(super) fn scenery(table: &TableManifest) -> Option<(Model, Point)> {
    let (model, id) = match table.meta.id.as_str() {
        "apex_circuit" => (Model::Circuit, "scenery_apex_circuit"),
        "sky_deck" => (Model::Deck, "scenery_sky_deck"),
        "feature_lab" => (Model::Lab, "scenery_feature_lab"),
        _ => return None,
    };
    let paint = table
        .part_styles
        .iter()
        .find(|s| s.id == id && s.kind == PartKind::Plastic)
        .and_then(|s| s.color.as_deref())
        .and_then(lamp_parse_color)?;
    Some((model, paint))
}

pub(super) fn append(
    table: &TableManifest,
    out: &mut Vec<VisualMesh>,
    lookup: impl Fn(&str) -> Option<usize>,
) {
    let Some((model, paint)) = scenery(table) else {
        return;
    };
    let mut kit = Kit::new(paint);
    kit.apron(model);
    if model == Model::Lab {
        kit.lab_returns(table);
    }
    kit.hardware(table);
    kit.ferrules(out);
    kit.orbit(model);
    match model {
        Model::Circuit => kit.car(),
        Model::Deck => {
            // Both elevated acrylic panels are clear enough to follow
            // play below, with a cool tint separating them from the
            // print at z = 0. Leave authored finishes and images alone.
            let authored = table.materials.iter().any(|mat| mat.id == "acrylic");
            for mesh in out.iter_mut().filter(|m| {
                matches!(m.name.as_str(), "decks[1]" | "decks[2]")
                    && m.transparent
                    && !m.is_textured()
                    && !authored
            }) {
                let m = &mut mesh.material;
                m.base_color = [0.035, 0.25, 0.43, 0.39];
                m.transmission = 0.72;
                m.clearcoat = 0.38;
                m.clearcoat_roughness = 0.23;
                m.roughness = 0.21;
                if mesh.name == "decks[2]" && mesh.model == IDENTITY {
                    kit.outlet(table);
                }
            }
            // Folded sheet at the mouth is the original collision deck,
            // down to its 0.1 mm height. Do not bridge the exit below it.
            if !table.materials.iter().any(|m| m.id == "wood")
                && let Some(lane) = out
                    .iter_mut()
                    .find(|m| m.name == "decks[0]" && !m.is_textured() && !m.transparent)
            {
                let p = &mut lane.material;
                p.base_color = [0.56, 0.62, 0.69, 1.];
                p.metallic = 0.76;
                p.roughness = 0.31;
                kit.threshold([175., 525.]);
                if stock_wire(table, 1, &hardware::DECK_WIRE) {
                    kit.wire_slots([175., 615.]);
                    kit.saddles();
                }
            }
            if !table.materials.iter().any(|m| m.id == "wood_painted")
                && out
                    .iter()
                    .any(|m| m.name == "visual:walls[14]" && m.positions.len() == 28)
            {
                kit.guard();
            }
            kit.slide(table, out);
            kit.jet();
        }
        Model::Lab => kit.robot(),
    }
    match model {
        Model::Lab => kit.elevator(),
        Model::Circuit if circuit::fitted(table) => kit.enclosure(),
        _ => kit.ramp(model),
    }
    let rear = kit.rails(model);
    kit.parts[AMBER].lamp = lookup(rear);
    out.extend(kit.parts);
}

struct Kit {
    parts: [VisualMesh; 6],
}
impl Kit {
    fn new(paint: Point) -> Self {
        let colors = [
            [0.57, 0.61, 0.69],
            [0.011, 0.016, 0.036],
            [0.94, 0.91, 0.79],
            paint,
            [0.04, 0.7, 1.0],
            [1.0, 0.73, 0.38],
        ];
        Self {
            parts: std::array::from_fn(|i| {
                let mut material = if i == STEEL {
                    MaterialKind::ChromeSteel
                } else {
                    MaterialKind::PlayfieldWood
                }
                .params();
                material.base_color[..3].copy_from_slice(&colors[i]);
                material.roughness = match i {
                    STEEL => 0.47,
                    BLACK => 0.43,
                    _ => 0.26,
                };
                if i == LENS || i == AMBER {
                    material.emissive = colors[i].map(|v| v * if i == AMBER { 1.85 } else { 0.85 });
                }
                VisualMesh {
                    name: format!("scenery_{i}"),
                    positions: vec![],
                    normals: vec![],
                    indices: vec![],
                    model: IDENTITY,
                    material,
                    transparent: false,
                    lamp: None,
                    double_sided: true,
                    uvs: vec![],
                    base_color_image: None,
                    emissive_image: None,
                }
            }),
        }
    }
    fn face(&mut self, c: usize, points: &[Point]) {
        let m = &mut self.parts[c];
        let base = m.positions.len() as u32;
        let n = normalize(cross(sub(points[1], points[0]), sub(points[2], points[0])));
        for p in points {
            m.positions.push(p.map(|x| x * 0.001));
            m.normals.push(n);
        }
        for i in 2..points.len() as u32 {
            m.indices.extend([base, base + i - 1, base + i]);
        }
    }
    // Each profile is convex and counter-clockwise when seen from above.
    fn slab(&mut self, c: usize, z: f32, h: f32, profile: &[[f32; 2]]) {
        let mut lo: Vec<_> = profile.iter().map(|&[x, y]| [x, y, z]).collect();
        let hi: Vec<_> = profile.iter().map(|&[x, y]| [x, y, z + h]).collect();
        for i in 0..lo.len() {
            let j = (i + 1) % lo.len();
            self.face(c, &[lo[i], lo[j], hi[j], hi[i]]);
        }
        self.face(c, &hi);
        lo.reverse();
        self.face(c, &lo);
    }
    fn block(&mut self, c: usize, [x, y, z]: Point, [w, d, h]: Point) {
        let (a, b) = (w * 0.5, d * 0.5);
        self.slab(
            c,
            z,
            h,
            &[
                [x - a, y - b],
                [x + a, y - b],
                [x + a, y + b],
                [x - a, y + b],
            ],
        );
    }
    fn rod(&mut self, c: usize, r: f32, a: Point, b: Point) {
        // The truss uses narrow hexagonal stock. Reserve more facets
        // for the larger round feet and hubs.
        if r <= 3. {
            self.prism::<6>(c, r, a, b);
        } else {
            self.prism::<10>(c, r, a, b);
        }
    }

    fn prism<const N: usize>(&mut self, c: usize, r: f32, a: Point, b: Point) {
        let [lo, hi] = self.tube::<N>(c, r, a, b);
        self.face(c, &hi);
        self.face(c, &lo);
    }

    // Callers fitting stock into other hardware only close exposed
    // ends. The two rims are already wound for their respective caps.
    fn tube<const N: usize>(&mut self, c: usize, r: f32, a: Point, b: Point) -> [[Point; N]; 2] {
        let dir = normalize(sub(b, a));
        let axis = if dir[2].abs() > 0.95 {
            [1., 0., 0.]
        } else {
            [0., 0., 1.]
        };
        let u = normalize(cross(dir, axis));
        let v = cross(dir, u);
        let ring = |p: Point| -> [Point; N] {
            std::array::from_fn(|i| {
                let (s, t) = (i as f32 * std::f32::consts::TAU / N as f32).sin_cos();
                std::array::from_fn(|k| p[k] + r * (u[k] * t + v[k] * s))
            })
        };
        // Share radial shading normals at the seams while retaining
        // the original stock silhouette and flat end faces.
        let mut l = ring(a);
        let h = ring(b);
        for i in 0..N {
            let j = (i + 1) % N;
            self.face(c, &[l[i], l[j], h[j], h[i]]);
            let n = normalize(sub(l[i], a));
            let next = normalize(sub(l[j], a));
            let normals = &mut self.parts[c].normals;
            let start = normals.len() - 4;
            normals[start..].copy_from_slice(&[n, next, next, n]);
        }
        l.reverse();
        [l, h]
    }
    fn stud(&mut self, x: f32, y: f32, z: f32) {
        // Rolled edge and shallow chamfer over a black washer. Omit
        // hidden underside faces; the screw always sits on its base.
        let ring = |r: f32, h: f32| -> [Point; 8] {
            std::array::from_fn(|i| {
                let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                [x + r * c, y + r * s, z + h]
            })
        };
        let a = ring(4.6, 0.);
        let b = ring(3.3, 1.5);
        self.face(BLACK, &ring(5.5, 0.15));
        self.face(STEEL, &b);
        for i in 0..8 {
            let j = (i + 1) % 8;
            self.face(STEEL, &[a[i], a[j], b[j], b[i]]);
            let n = |p: Point| normalize([p[0] - x, p[1] - y, 4.]);
            let normals = &mut self.parts[STEEL].normals;
            let start = normals.len() - 4;
            normals[start..].copy_from_slice(&[n(a[i]), n(a[j]), n(a[j]), n(a[i])]);
        }
        for (w, d) in [(5.0, 1.2), (1.2, 5.0)] {
            self.face(
                BLACK,
                &[
                    [x - w / 2., y - d / 2., z + 1.6],
                    [x + w / 2., y - d / 2., z + 1.6],
                    [x + w / 2., y + d / 2., z + 1.6],
                    [x - w / 2., y + d / 2., z + 1.6],
                ],
            );
        }
    }
    // Flush paint, diffuser lenses and runway markings.
    fn ink(&mut self, c: usize, x: f32, y: f32, z: f32, w: f32, d: f32) {
        let (w, d) = (w * 0.5, d * 0.5);
        self.face(
            c,
            &[
                [x - w, y - d, z],
                [x + w, y - d, z],
                [x + w, y + d, z],
                [x - w, y + d, z],
            ],
        );
    }

    fn apron(&mut self, model: Model) {
        // Return behind the lower flippers. The overhang clears the
        // normal ball and stops short of the XL lane on Feature Lab.
        let lab = model == Model::Lab;
        let end = if lab { 535. } else { 465. };
        let begin = if lab { 135. } else { 5. };
        for (x0, x1) in [(begin, 196.), (318., end)] {
            let x = (x0 + x1) * 0.5;
            let w = x1 - x0;
            self.block(BLACK, [x, 49., 35.], [w, 94., 5.]);
            self.block(PAINT, [x, 88., 40.], [w - 4., 9., 1.]);
            self.block(STEEL, [x, 94., 40.], [w, 3., 2.]);
            for y in [10., 87.] {
                for u in [x0 + 8., x1 - 8.] {
                    self.stud(u, y, 41.);
                }
            }
        }
        self.centre_return(model);
        self.block(STEEL, [257., 57., 40.], [122., 4., 2.]);
        for i in -4..=4 {
            let x = 257. + i as f32 * 11.;
            self.ink(PAINT, x, 32., 40.25, 7., 28.);
        }
        for x in [196., 318.] {
            self.rod(STEEL, 3., [x, 57., 40.], [x, 92., 40.]);
            self.stud(x, 57., 42.);
        }
    }
    fn orbit(&mut self, model: Model) {
        // Loop runs through (36,780) between the orbit guide rails.
        for x in [15., 57.] {
            self.tube::<6>(STEEL, 3., [x, 780., 0.], [x, 780., 48.]);
            self.rod(PAINT, 4., [x, 780., 31.], [x, 780., 42.]);
        }
        self.block(BLACK, [36., 780., 45.], [55., 19., 8.]);
        for i in -2..=2 {
            let x = 36. + i as f32 * 10.;
            for j in [-1., 1.] {
                let c = if model == Model::Circuit {
                    if (i % 2 == 0) == (j > 0.) {
                        IVORY
                    } else {
                        BLACK
                    }
                } else if i == 0 {
                    AMBER
                } else {
                    LENS
                };
                self.ink(c, x, 780. + j * 4., 53.2, 9., 7.);
            }
        }
    }
    fn elevator(&mut self) {
        for x in [405., 445.] {
            self.rod(STEEL, 3., [x, 495., 40.], [x, 633., 40.]);
            for y in [495., 557., 633.] {
                self.rod(PAINT, 4., [x, y, 33.], [x, y, 46.]);
                self.stud(x, y, 46.);
            }
        }
        for y in [535., 560., 585.] {
            for side in [-1., 1.] {
                let x = 425. + side * 13.;
                self.face(
                    LENS,
                    &[
                        [x, y, 0.6],
                        [425., y + 9., 0.6],
                        [425., y + 13., 0.6],
                        [x, y + 4., 0.6],
                    ],
                );
            }
        }
    }
    fn ramp(&mut self, model: Model) {
        let deck = model == Model::Deck;
        let x = if deck { 175. } else { 445. };
        let rails: &[(f32, f32)] = if deck {
            &[
                (550., 36.),
                (660., 36.),
                (725., 42.),
                (780., 56.),
                (835., 71.),
                (900., 86.),
            ]
        } else {
            &[
                (570., 36.),
                (705., 36.),
                (760., 36.),
                (815., 41.),
                (880., 52.),
            ]
        };
        let channel = |kit: &mut Kit, c, r, a: Point, b: Point| {
            let [near, far] = kit.tube::<6>(c, r, a, b);
            if a[1] == rails[0].0 {
                kit.face(c, &near);
            }
            if b[1] == rails[rails.len() - 1].0 {
                kit.face(c, &far);
            }
        };
        for sign in [-1., 1.] {
            let x = x + sign * 20.;
            for w in rails.windows(2) {
                let (a, b) = (w[0], w[1]);
                // Black channel under the rolled lip, with a narrow edge
                // glint and a cast base at each support. Keep the glass
                // between the rails open so the ball remains in view.
                self.face(
                    BLACK,
                    &[
                        [x - 3.5, a.0, a.1 - 9.],
                        [x + 3.5, a.0, a.1 - 9.],
                        [x + 3.5, b.0, b.1 - 9.],
                        [x - 3.5, b.0, b.1 - 9.],
                    ],
                );
                // Only the two ends of each continuous channel are open.
                channel(self, STEEL, 2.4, [x, a.0, a.1], [x, b.0, b.1]);
                channel(self, PAINT, 3., [x, a.0, a.1 - 7.], [x, b.0, b.1 - 7.]);
            }
            for &(y, z) in rails {
                let foot = (z - 18.).max(30.);
                self.block(BLACK, [x, y, foot - 1.], [9., 12., 3.]);
                // A flush insert on the foot. Omit the buried back
                // and edges under the post and the rolled channels.
                let top = foot + 2.1;
                self.face(
                    STEEL,
                    &[
                        [x - 3.5, y - 5., top],
                        [x + 3.5, y - 5., top],
                        [x + 3.5, y + 5., top],
                        [x - 3.5, y + 5., top],
                    ],
                );
                self.tube::<6>(STEEL, 2.8, [x, y, foot], [x, y, z + 2.]);
                let [_, cap] = self.tube::<6>(AMBER, 3., [x, y, z + 2.], [x, y, z + 5.]);
                self.face(AMBER, &cap);
            }
        }
        if deck {
            // The throat curves into a pair of separate raised tracks.
            // Fold a shoe over each guide; leave the running surface,
            // rollover switch and artwork between the walls exposed.
            for x in [155., 195.] {
                let sign = if x < 175. { -1. } else { 1. };
                let edge = x + sign * 3.;
                self.rod(STEEL, 2., [x, 516., 35.], [x, 558., 35.]);
                self.block(BLACK, [edge, 535., 32.], [6., 40., 6.]);
                self.block(IVORY, [edge, 535., 35.], [5., 40., 1.]);
                self.stud(edge, 523., 36.);
                self.stud(edge, 547., 36.);
                // A box girder along the outside of each wire. The
                // front end rests on the guide, the back on the raised
                // bridge. Keep a clear 30 mm under the whole span.
                for w in rails.windows(2) {
                    let [(a, za), (b, zb)] = [w[0], w[1]];
                    let base = |z: f32| (z - 18.).max(30.);
                    self.face(
                        BLACK,
                        &[
                            [edge, a, base(za)],
                            [edge, b, base(zb)],
                            [edge, b, zb - 2.],
                            [edge, a, za - 2.],
                        ],
                    );
                    channel(
                        self,
                        STEEL,
                        1.75,
                        [edge, a, base(za) + 2.],
                        [edge, b, base(zb) + 2.],
                    );
                    let outer = edge + sign * 5.;
                    self.face(
                        PAINT,
                        &[
                            [edge, a, za - 2.],
                            [outer, a, za - 3.],
                            [outer, b, zb - 3.],
                            [edge, b, zb - 2.],
                        ],
                    );
                    channel(self, IVORY, 1.8, [outer, a, za - 3.], [outer, b, zb - 3.]);
                }
                self.rod(STEEL, 2.5, [edge, 900., 69.], [edge, 925., 62.]);
            }
            for x in [250., 465.] {
                self.rod(STEEL, 2., [x, 775., 66.], [x, 1000., 66.]);
                for y in [788., 850., 912., 974.] {
                    self.block(LENS, [x, y, 68.], [4., 20., 2.]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rolled_guide_closes_only_the_exposed_ends() {
        let mut kit = Kit::new([1.; 3]);
        for (a, b) in [(0., 60.), (60., 120.)] {
            kit.face(
                STEEL,
                &[[a, 0., 0.], [b, 0., 0.], [b, 0., 35.], [a, 0., 35.]],
            );
        }
        let m = &mut kit.parts[STEEL];
        m.name = "visual:walls[0]".into();
        let original = m.positions.clone();
        let mut finish = super::super::finishes::Finishes::new(&[]);
        finish.apply(m, "wood_painted", &mut Vec::new());
        assert!(m.positions.starts_with(&original));
        assert!(m.is_textured());
        let mut ends = [0; 2];
        for tri in m.indices.chunks_exact(3) {
            let i = tri[0] as usize;
            let nx = m.normals[i][0];
            if nx.abs() == 1. {
                let end = usize::from(nx > 0.);
                ends[end] += 1;
                let [a, b, c] = [0, 1, 2].map(|j| m.positions[tri[j] as usize]);
                assert!(cross(sub(b, a), sub(c, a))[0] * nx > 0.);
                for p in [a, b, c] {
                    assert_eq!(p[0], [original[0][0], original[5][0]][end]);
                    assert!(p[1].abs() <= 0.0025 && p[2] <= original[2][2]);
                }
            }
        }
        assert_eq!(ends, [7, 7]);
    }
    #[test]
    fn req_tbl_001_static_scenery_stays_in_the_cabinet() {
        macro_rules! manifest {
            ($id:literal) => {
                TableManifest::from_toml_str(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tables/",
                    $id,
                    "/table.toml"
                )))
                .unwrap()
            };
        }
        for (mut table, width, glass) in [
            (manifest!("apex_circuit"), 0.514, 0.090),
            (manifest!("sky_deck"), 0.514, 0.122),
            (manifest!("feature_lab"), 0.584, 0.112),
        ] {
            // Exercise the entire eight-insert budget, including the
            // ceiling for untrusted additional insert nodes.
            let mut insert = Kit::new([1.; 3]).parts.into_iter().next().unwrap();
            insert.name = "inserts[0]".into();
            insert.lamp = Some(0);
            insert.positions = (0..48)
                .map(|i| {
                    let (s, c) = (i as f32 * std::f32::consts::TAU / 48.).sin_cos();
                    [0.175 + c * 0.008, 0.464 + s * 0.008, 0.0001]
                })
                .collect();
            let mut m = vec![insert.clone(); 9];
            insert.lamp = None;
            insert.name = "decks[0]".into();
            m.push(insert.clone());
            insert.name = "visual:walls[14]".into();
            insert.positions.truncate(28);
            m.push(insert);
            append(&table, &mut m, |name| {
                table.lamps.iter().position(|l| l.id == name)
            });
            let m = m.split_off(11);
            let lamp = m[AMBER].lamp.expect("marquee follows the existing GI lamp");
            assert_eq!(
                table.lamps[lamp].kind,
                pin_core::schema::table::LampKind::Gi
            );
            assert_eq!(m.len(), 6);
            let tris = m.iter().map(|v| v.indices.len() / 3).sum::<usize>();
            eprintln!("{}: {tris} scenic triangles", table.meta.id);
            assert!(tris < 8000);
            // Keep 3 mm between the feed sphere and every part of the XL
            // hood. Read both centre and radius from the shipping design.
            let xl_limit = (table.meta.id == "feature_lab").then(|| {
                let feed = table.dispensers.iter().find(|d| d.id == "xl_feed").unwrap();
                assert_eq!(feed.contents[0], "jumbo_xl_resin");
                let ball = pin_core::builtin_profile(&feed.contents[0]).unwrap();
                feed.exit_position[1] * 0.001 - ball.radius_m() - 0.003
            });
            for part in &m {
                assert!(!part.positions.is_empty());
                assert_eq!(part.normals.len(), part.positions.len());
                assert_eq!(part.indices.len() % 3, 0);
                assert!(
                    part.indices
                        .iter()
                        .all(|&i| (i as usize) < part.positions.len())
                );
                assert!(
                    part.normals
                        .iter()
                        .all(|n| (n.iter().map(|x| x * x).sum::<f32>() - 1.).abs() < 0.001)
                );
                for &[x, y, z] in &part.positions {
                    assert!(
                        (0.0..=width).contains(&x)
                            && (0.0..=1.070).contains(&y)
                            && (0.0..=glass).contains(&z),
                        "{}: {x} {y} {z}",
                        table.meta.id
                    );
                    // Keep the entire lower flipper sweep and the shooter free.
                    assert!(
                        x < width - 0.037
                            || (x >= width - 0.006 && z >= 0.036)
                            || (y > 1.032 && z > 0.045)
                    );
                    // Feature Lab has a walled 130 mm XL bay outside the left pivot.
                    let xl_hood = xl_limit.is_some_and(|limit| y <= limit)
                        && x < 0.132
                        && (z >= 0.084 || (x >= 0.130 && z >= 0.035));
                    assert!(xl_hood || !(0.104..0.235).contains(&y));
                    if y < 0.100 {
                        assert!(z > 0.030);
                    }
                    if table.meta.id == "sky_deck"
                        && (0.255..0.458).contains(&x)
                        && (0.78..1.03).contains(&y)
                    {
                        // Runway markings on the upper surface. Leave
                        // the bat and target bank clear above the ink.
                        assert!(z <= 0.066);
                    }
                }
            }
            let mut custom = table.clone();
            custom.meta.id = "custom".into();
            let mut none = Vec::new();
            append(&custom, &mut none, |_| None);
            assert!(none.is_empty());
            table.part_styles.retain(|s| !s.id.starts_with("scenery_"));
            append(&table, &mut none, |_| None);
            assert!(none.is_empty());
        }
    }
}
