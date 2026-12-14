//! Stock cabinet artwork, fitted around the coin door. The same printed
//! side sheet supplies the title, racing stripes and illustrated badges.
//! This runs once at upload, leaving the bundle and authored meshes intact.
use super::{CabinetGeometry, TableVisuals, VisualMesh};

/// Fingerprint the decoded sheet, so even an author replacing a PNG at
/// the built-in path keeps their design. The file's compression is immaterial.
fn sheet(visuals: &TableVisuals, index: usize) -> Option<u64> {
    let pixels = &visuals.images.get(index)?.rgba8;
    Some(pixels.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    }))
}

pub(super) fn finish(
    m: &VisualMesh,
    g: &CabinetGeometry,
    visuals: &TableVisuals,
) -> Option<VisualMesh> {
    if !super::dressing::period::active(&visuals.cabinet_meshes)
        && let Some(mut detailed) =
            super::cabinet::fittings::button(m, g).or_else(|| super::cabinet::fittings::fit(m, g))
    {
        if m.name == "cabinet.backbox.hinge"
            && let Some(rear) = rear(&detailed, g, true)
        {
            detailed = rear;
        }
        if m.name == "cabinet.backbox.hinge"
            && visuals
                .cabinet_meshes
                .iter()
                .find(|v| v.name == "cabinet.coin_door")
                .is_some_and(|door| stock_door(door, g, visuals))
        {
            door_trim(&mut detailed, g);
        }
        return Some(detailed);
    }
    match m.name.as_str() {
        "cabinet.body.rear" => return rear(m, g, false),
        "cabinet.backbox.hinge" => return rear(m, g, true),
        "cabinet.coin_door" => return coin_door(m, g, visuals),
        _ => {}
    }
    if m.name != "cabinet.body.front"
        || g.art.contains_key("img_cabinet_front")
        || g.art.contains_key("img_cabinet_side_left")
    {
        return None;
    }
    let side = visuals
        .cabinet_meshes
        .iter()
        .find(|v| v.name == "cabinet.body.side_left")?
        .base_color_image?;
    let pair = (sheet(visuals, m.base_color_image?)?, sheet(visuals, side)?);
    if !matches!(
        pair,
        (0x42cf_9914_ce7a_9048, 0x5d54_3774_9557_1a6e) // Sky Deck
        | (0xc20c_cb67_96b7_5103, 0xf78b_c1e4_4aea_e547) // Apex Circuit
        | (0x12a8_55cc_d037_0a8f, 0x512d_5771_7b0d_37cf) // Feature Lab
        | (0x96ae_7cab_54ff_c741, 0x6ae2_79e5_8b25_957a) // Penny Fair
        | (0xbdb5_7165_98d5_27b4, 0xf9c6_0b38_7599_fe02) // Bell Garden
        | (0x50cf_f476_39fa_14ea, 0xb2d2_0c83_2f1f_2eab) // Solar Relay
        | (0x0425_6df0_3777_8bd9, 0x2da6_b044_a070_bdf0) // Night Post
        | (0x392f_298f_0411_38d3, 0x1157_3fda_4385_1958) // Deep Current
    ) {
        return None;
    }
    let door = &g.controls.coin_door;
    let top = g.body.front_height;
    let lintel = door.centre[2] + door.height * 0.5;
    let inside = door.width * 0.5 + 7.;
    let edge = g.body.width * 0.5 - g.body.wall_thickness.max(30.);
    let width = edge - inside;
    let strip = (top - lintel - 7.).min(44.);
    if width < 80. || strip < 26. || door.centre[0].abs() > 0.1 || !m.is_textured() {
        return None;
    }
    // Body coordinates in mm. Each decal is outside the front face and
    // behind its raised hardware. No overlapping coplanar triangles.
    let z0 = g.floor_height_mm(0., 0., 0.) as f32;
    let mut out = m.clone();
    out.base_color_image = Some(side);
    out.uvs.fill([0.52, 0.35]);
    let mid = (top + lintel) * 0.5;
    let half = strip * 1.65;
    let mut plate = Plate { mesh: &mut out, z0 };
    plate.band(-half, half, mid, mid, strip, [0.502, 0.382, 0.99, 0.698]);
    for sign in [-1., 1.] {
        // Use a narrow section of the three bands on the poster.
        // It gives each stripe even thickness on the sloping rails.
        let x = sign * (inside + edge) * 0.5;
        let z = if sign < 0. {
            g.controls.start_button[2] - 127.
        } else {
            g.controls.plunger[2] - 111.
        };
        let r = (width * 0.45).min(55.);
        if z - r < 45. || z + r > lintel - 20. {
            return None;
        }
        let bars = [0.75, 0.055, 0.752, 0.245];
        plate.band(
            sign * (half + 4.),
            sign * edge,
            mid,
            mid,
            strip * 0.39,
            bars,
        );
        for k in [-1., 1.] {
            let y = z + k * (r + 24.);
            plate.band(sign * inside, sign * edge, y + 12., y - 12., 22., bars);
        }
        plate.badge(x, z, r);
    }
    Some(out)
}

struct Plate<'a> {
    mesh: &'a mut VisualMesh,
    z0: f32,
}
impl Plate<'_> {
    fn vertex(&mut self, x: f32, z: f32, uv: [f32; 2]) {
        self.mesh
            .positions
            .push([x * 0.001, -0.0006, (self.z0 + z) * 0.001]);
        self.mesh.normals.push([0., -1., 0.]);
        self.mesh.uvs.push(uv);
    }
    fn band(&mut self, a: f32, b: f32, za: f32, zb: f32, h: f32, [u, v, s, t]: [f32; 4]) {
        let n = self.mesh.positions.len() as u32;
        self.vertex(a, za - h * 0.5, [u, t]);
        self.vertex(b, zb - h * 0.5, [s, t]);
        self.vertex(b, zb + h * 0.5, [s, v]);
        self.vertex(a, za + h * 0.5, [u, v]);
        let mut idx = [n, n + 1, n + 2, n, n + 2, n + 3];
        if a > b {
            idx.reverse();
        }
        self.mesh.indices.extend(idx);
    }
    fn badge(&mut self, x: f32, z: f32, r: f32) {
        const SEGMENTS: u32 = 48;
        let n = self.mesh.positions.len() as u32;
        self.vertex(x, z, [0.25, 0.5]);
        for i in 0..SEGMENTS {
            let (s, c) = (std::f32::consts::TAU * i as f32 / SEGMENTS as f32).sin_cos();
            self.vertex(x + c * r, z + s * r, [0.25 + 0.225 * c, 0.5 - 0.48 * s]);
            self.mesh
                .indices
                .extend([n, n + 1 + i, n + 1 + (i + 1) % SEGMENTS]);
        }
    }
}

/// A pressed rectangular boss. Faces point towards the player. Successive
/// profiles form a rolled rim or a recessed lip. Dimensions are mm.
fn bezel(mesh: &mut VisualMesh, [x, y, z]: [f32; 3], profile: &[[f32; 3]], ink: [f32; 2]) {
    let layer = |[w, h, d]: [f32; 3]| {
        [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]].map(|[u, v]| {
            [
                (x + u * w * 0.5) * 0.001,
                (y - d) * 0.001,
                (z + v * h * 0.5) * 0.001,
            ]
        })
    };
    for pair in profile.windows(2) {
        let [a, b] = [layer(pair[0]), layer(pair[1])];
        for i in 0..4 {
            let j = (i + 1) % 4;
            super::legs::quad(mesh, [a[i], a[j], b[j], b[i]]);
        }
    }
    if mesh.base_color_image.is_some() || mesh.emissive_image.is_some() {
        mesh.uvs.resize(mesh.positions.len(), ink);
    }
}

/// A rolled escutcheon, including the return on the inside of the opening.
/// Radial normals round each corner but stop at the stamped profile breaks.
fn rolled(mesh: &mut VisualMesh, [x, y, z]: [f32; 3], profile: &[[f32; 3]], radius: f32) {
    const ARC: u32 = 4;
    let count = 4 * (ARC + 1);
    for pair in profile.windows(2) {
        let start = mesh.positions.len() as u32;
        for i in 0..count {
            let corner = i / (ARC + 1);
            let f = corner as f32 + (i % (ARC + 1)) as f32 / ARC as f32;
            let (v, u) = (f * std::f32::consts::FRAC_PI_2).sin_cos();
            let side = if corner == 1 || corner == 2 { -1. } else { 1. };
            let top = if corner < 2 { 1. } else { -1. };
            let at = |[w, h, d]: [f32; 3]| {
                let r = radius.min(w.min(h) * 0.45);
                [
                    (x + side * (w * 0.5 - r) + u * r) * 0.001,
                    (y - d) * 0.001,
                    (z + top * (h * 0.5 - r) + v * r) * 0.001,
                ]
            };
            let (a, b) = (at(pair[0]), at(pair[1]));
            let [dx, dy, dz] = super::sub(b, a);
            let n = super::normalize([-u * dy, u * dx + v * dz, -v * dy]);
            mesh.positions.extend([a, b]);
            mesh.normals.extend([n, n]);
            let p = start + 2 * i;
            let q = start + 2 * ((i + 1) % count);
            mesh.indices.extend([p, q, q + 1, p, q + 1, p + 1]);
        }
    }
}

/// The acceptor face sits 16 mm proud of the steel door. Leave a real
/// window through it so the coin track reads as a recess from both sides.
fn acceptor(mesh: &mut VisualMesh, [x, y, z]: [f32; 3], ink: [f32; 2]) {
    let ring = |cx: f32, w: f32, h: f32| {
        [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]].map(|[u, v]| {
            [
                (x + cx + u * w) * 0.001,
                (y - 16.) * 0.001,
                (z + v * h) * 0.001,
            ]
        })
    };
    let rim = ring(0., 38., 43.);
    let hole = ring(-18., 4.5, 23.);
    for i in 0..4 {
        let j = (i + 1) % 4;
        super::legs::quad(mesh, [rim[i], rim[j], hole[j], hole[i]]);
    }
    mesh.uvs.resize(mesh.positions.len(), ink);
}

fn stock_door(m: &VisualMesh, g: &CabinetGeometry, visuals: &TableVisuals) -> bool {
    let door = &g.controls.coin_door;
    let Some(hash) = m.base_color_image.and_then(|i| sheet(visuals, i)) else {
        return false;
    };
    !g.art.contains_key("img_cabinet_coin_door")
        && !g.art.contains_key("cabinet.coin_door")
        && m.is_textured()
        && door.width == 300.
        && door.height == 330.
        && matches!(
            hash,
            0x2d5e_9760_fb41_84a7
                | 0x518a_b7b8_0947_4904
                | 0xa6c5_e57c_15a7_8c91
                | 0xb44a_b2d9_ea74_d641
                // Twin-slot hinged doors from the electromechanical era onward.
                | 0xd853_15c3_56f4_3b68 // Bell Garden
                | 0x722e_a8bc_6f6f_a5ef // Solar Relay
                | 0x199e_9f26_e5e0_cdef // Night Post
                | 0x76ce_d820_3ddc_4dd2 // Deep Current
        )
}

/// The polished hinge batch also carries coin escutcheons, two-piece
/// return cups, lock and hinge pins. Keep the slot itself recessed.
fn door_trim(m: &mut VisualMesh, g: &CabinetGeometry) {
    let [x, y, h] = g.controls.coin_door.centre;
    let z = g.floor_height_mm(0., y.into(), h.into()) as f32;
    for s in [-1., 1.] {
        let cx = x + 64. * s;
        let at = [cx, y, z + 73.];
        rolled(
            m,
            at,
            &[
                [96., 106., 7.],
                [95., 105., 10.],
                [92., 102., 12.],
                [89., 99., 12.6],
                [84., 94., 12.6],
                [81., 91., 10.],
            ],
            6.,
        );
        rolled(
            m,
            [cx - 18., y, z + 73.],
            &[
                [22., 65., 14.],
                [21., 64., 19.],
                [19., 62., 20.5],
                [16., 59., 21.],
                [11., 54., 21.],
                [8., 49., 19.],
                [6., 44., 14.],
                [6., 44., 6.],
            ],
            3.5,
        );
        // Countersunk mounts above and below the slot.
        for h in [-36., 36.] {
            super::legs::spindle(
                m,
                [(cx - 18.) * 0.001, y * 0.001, (z + 73. + h) * 0.001],
                -1.,
                &[
                    (0.015, 0.0028),
                    (0.0165, 0.0028),
                    (0.017, 0.002),
                    (0.017, 0.0008),
                ],
                16,
            );
        }
        super::legs::spindle(
            m,
            [(cx + 14.) * 0.001, y * 0.001, (z + 73.) * 0.001],
            -1.,
            &[
                (0.013, 0.019),
                (0.018, 0.019),
                (0.020, 0.017),
                (0.020, 0.015),
                (0.015, 0.015),
            ],
            40,
        );
        // A cast return cup with a recessed finger pocket, a rounded
        // rolled sill, and a second inner rib under the top lip.
        rolled(
            m,
            [cx, y, z - 67.],
            &[
                [90., 79., 13.],
                [86., 76., 26.],
                [83., 73., 28.],
                [80., 70., 28.5],
                [76., 66., 28.5],
                [73., 63., 27.],
                [72., 62., 23.],
                [71., 61., 15.],
            ],
            7.,
        );
        rolled(
            m,
            [cx, y, z - 92.],
            &[
                [72., 15., 12.],
                [72., 15., 28.],
                [69., 13., 32.],
                [66., 11., 33.],
                [63., 8., 33.],
                [59., 5., 32.5],
                [54., 2., 32.5],
            ],
            4.,
        );
        bezel(
            m,
            [cx, y, z - 92.],
            &[[55., 3., 32.4], [0.2, 0.2, 32.4]],
            [0.; 2],
        );
        // Hinge barrels interleave around a continuous recessed pin.
        for dz in [-19., 0., 19.] {
            super::legs::spindle(
                m,
                [
                    (x - 145.) * 0.001,
                    (y - 12.) * 0.001,
                    (z + s * 97. + dz) * 0.001,
                ],
                0.,
                &[
                    (-0.009, 0.004),
                    (-0.009, 0.006),
                    (-0.008, 0.007),
                    (0.008, 0.007),
                    (0.009, 0.006),
                    (0.009, 0.004),
                ],
                24,
            );
        }
        super::legs::spindle(
            m,
            [(x - 145.) * 0.001, (y - 12.) * 0.001, (z + s * 97.) * 0.001],
            0.,
            &[
                (-0.030, 0.004),
                (0.029, 0.004),
                (0.030, 0.003),
                (0.030, 0.0001),
            ],
            16,
        );
        rolled(
            m,
            [x - 136., y, z + s * 97.],
            &[
                [20., 33., 4.],
                [19., 31., 10.],
                [16., 29., 11.],
                [1., 1., 11.],
            ],
            3.,
        );
    }
    super::legs::spindle(
        m,
        [x * 0.001, y * 0.001, z * 0.001],
        -1.,
        &[
            (0.005, 0.016),
            (0.010, 0.016),
            (0.012, 0.015),
            (0.013, 0.013),
            (0.013, 0.011),
            (0.012, 0.010),
            (0.013, 0.009),
            (0.013, 0.004),
        ],
        40,
    );
    bezel(m, [x, y, z], &[[12., 12., 13.], [3., 11., 13.1]], [0.; 2]);
}

/// Use the stock print as a palette only. The slot surrounds stand proud
/// of a dark plate and the coin returns sit inside projecting hoods.
fn coin_door(m: &VisualMesh, g: &CabinetGeometry, visuals: &TableVisuals) -> Option<VisualMesh> {
    if !stock_door(m, g, visuals) {
        return None;
    }
    let door = &g.controls.coin_door;
    let [x, y, h] = door.centre;
    let z = g.floor_height_mm(0., f64::from(y), f64::from(h)) as f32;
    let mut out = m.clone();
    let dark = [0.45, 0.212];
    let steel = [0.50, 0.694];
    let chrome = [0.316, 0.214];
    let amber = [0.296, 0.164];
    out.uvs.fill(dark);
    out.material.metallic = 0.42;
    out.material.roughness = 0.39;
    bezel(
        &mut out,
        [x, y, z],
        &[
            [296., 326., 4.],
            [288., 318., 10.],
            [274., 304., 10.],
            [268., 298., 4.],
        ],
        steel,
    );
    let detailed = !super::dressing::period::active(&visuals.cabinet_meshes)
        && super::cabinet::fittings::standard(g);
    if detailed {
        // Use the printed accent as the lit return lens. No extra image
        // allocation, illumination of the black steel remains negligible.
        out.emissive_image = out.base_color_image.take();
        out.material.base_color = [0.029, 0.034, 0.042, 1.];
        out.uvs.fill(dark);
    }
    for sign in [-1., 1.] {
        let at = [x + sign * 64., y, z + 73.];
        if detailed {
            bezel(
                &mut out,
                at,
                &[
                    [102., 110., 4.],
                    [97., 104., 9.],
                    [81., 90., 11.],
                    [76., 86., 16.],
                ],
                dark,
            );
            acceptor(&mut out, at, dark);
            super::legs::spindle(
                &mut out,
                [(at[0] + 14.) * 0.001, y * 0.001, at[2] * 0.001],
                -1.,
                &[
                    (0.015, 0.014),
                    (0.021, 0.014),
                    (0.023, 0.013),
                    (0.024, 0.011),
                    (0.024, 0.0001),
                ],
                40,
            );
            out.uvs.resize(out.positions.len(), amber);
            // Contrast-printed chevron points down to the return cup.
            for [u, v] in [[-7., 0.], [0., 7.]] {
                let at_lens = |dx: f32, h: f32| {
                    [
                        (at[0] + 14. + dx) * 0.001,
                        (y - 24.2) * 0.001,
                        (at[2] + dx.abs() * 0.75 + h) * 0.001,
                    ]
                };
                super::legs::quad(
                    &mut out,
                    [
                        at_lens(u, -5.),
                        at_lens(v, -5.),
                        at_lens(v, -0.5),
                        at_lens(u, -0.5),
                    ],
                );
            }
            out.uvs.resize(out.positions.len(), dark);
            bezel(
                &mut out,
                [at[0], y, z - 67.],
                &[
                    [98., 91., 4.],
                    [94., 88., 19.],
                    [81., 69., 22.],
                    [73., 62., 4.],
                ],
                dark,
            );
        } else {
            bezel(
                &mut out,
                at,
                &[
                    [80., 106., 4.],
                    [74., 100., 16.],
                    [64., 90., 18.],
                    [60., 86., 5.],
                ],
                steel,
            );
            bezel(
                &mut out,
                at,
                &[
                    [57., 83., 4.],
                    [57., 83., 14.],
                    [52., 78., 17.],
                    [15., 54., 17.],
                ],
                amber,
            );
            bezel(&mut out, at, &[[15., 54., 17.], [12., 52., 4.]], dark);
            bezel(
                &mut out,
                [at[0], y, at[2] + 33.],
                &[[35., 9., 17.], [31., 7., 19.], [1., 1., 19.]],
                chrome,
            );
            bezel(
                &mut out,
                [at[0], y, z - 66.],
                &[
                    [92., 86., 4.],
                    [84., 78., 24.],
                    [74., 66., 24.],
                    [69., 59., 4.],
                ],
                steel,
            );
            bezel(
                &mut out,
                [at[0], y, z - 89.],
                &[
                    [66., 12., 4.],
                    [62., 10., 16.],
                    [60., 8., 18.],
                    [1., 1., 18.],
                ],
                dark,
            );
        }
        for offset in [-139., 139.] {
            super::legs::spindle(
                &mut out,
                [(x + sign * 128.) * 0.001, y * 0.001, (z + offset) * 0.001],
                -1.,
                &[(0.004, 0.005), (0.006, 0.005), (0.008, 0.0001)],
                16,
            );
            out.uvs.resize(out.positions.len(), steel);
        }
    }
    if detailed {
        return Some(out);
    }
    super::legs::spindle(
        &mut out,
        [x * 0.001, y * 0.001, z * 0.001],
        -1.,
        &[
            (0.004, 0.016),
            (0.009, 0.016),
            (0.012, 0.013),
            (0.012, 0.002),
        ],
        16,
    );
    out.uvs.resize(out.positions.len(), chrome);
    Some(out)
}

/// Recessed charcoal louvers on the inner rear wall. Nothing extends
/// farther forward than the last 10 mm behind the end of the glass.
fn rear(m: &VisualMesh, g: &CabinetGeometry, bright: bool) -> Option<VisualMesh> {
    let b = &g.body;
    let y = b.length - b.wall_thickness;
    let width = b.width - 2. * b.wall_thickness;
    if m.is_textured()
        || width < 400.
        || y < g.mount.inset + g.glass_panel.length + 21.
        || b.rear_height < 300.
    {
        return None;
    }
    let top = g.floor_height_mm(0., f64::from(b.length), f64::from(b.rear_height)) as f32;
    let mut out = m.clone();
    if !bright {
        out.material.base_color = [0.006, 0.009, 0.014, 1.];
        out.material.metallic = 0.55;
        out.material.roughness = 0.47;
    }
    for sign in [-1., 1.] {
        let x = sign * width * 0.235;
        let w = width * 0.39;
        if bright {
            // Folded edges catch the room key under the glass.
            for offset in [-1., 1.] {
                let x = x + offset * (w + 10.) * 0.5;
                for h in [28., 176.] {
                    super::legs::spindle(
                        &mut out,
                        [x * 0.001, y * 0.001, (top - h) * 0.001],
                        -1.,
                        &[(0., 0.005), (0.006, 0.005), (0.008, 0.0001)],
                        8,
                    );
                }
            }
            for n in 0..8 {
                bezel(
                    &mut out,
                    [x, y, top - 42. - 17. * n as f32],
                    &[[w - 13., 4., 9.], [w - 16., 2., 11.], [w - 18., 1., 11.]],
                    [0.; 2],
                );
            }
            continue;
        }
        bezel(
            &mut out,
            [x, y, top - 102.],
            &[
                [w + 16., 160., 0.],
                [w + 10., 154., 5.],
                [w + 4., 148., 5.],
                [w, 144., 0.],
            ],
            [0.; 2],
        );
        for n in 0..8 {
            bezel(
                &mut out,
                [x, y, top - 42. - 17. * n as f32],
                &[[w - 8., 11., 0.], [w - 12., 5., 9.], [w - 15., 1., 9.]],
                [0.; 2],
            );
        }
    }
    Some(out)
}
