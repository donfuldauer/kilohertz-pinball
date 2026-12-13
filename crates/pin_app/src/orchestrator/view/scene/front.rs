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
