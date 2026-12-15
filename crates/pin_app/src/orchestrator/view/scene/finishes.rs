//! Small screen-printed surfaces for the generated parts kit. The patterns
//! share one texture per finish per table. They follow the existing meshes,
//! including their animated transforms, without another draw or shader.
use super::{ImageData, VisualMesh};

pub(super) mod period;

type Ink = [u8; 3];
const IVORY: Ink = [252, 246, 221];
const INK: Ink = [12, 19, 38];
const SILVER: Ink = [188, 205, 224];
const SIDE: u32 = 128;

#[derive(Clone, Copy, PartialEq)]
enum Print {
    Bumper,
    Wing,
    Bat,
    Rim,
    Target,
    Stud,
    Post,
    Band,
    Rail,
    Guard,
    Guide(period::Era),
    Pillar(period::Era),
}

pub(super) struct Finishes {
    accent: Ink,
    trim: Ink,
    images: Vec<(Print, usize)>,
    remaining_lips: usize,
}

impl Finishes {
    pub(super) fn new(palette: &[Ink]) -> Self {
        Self {
            accent: palette.get(2).copied().unwrap_or([245, 74, 36]),
            trim: palette.get(3).copied().unwrap_or([78, 198, 248]),
            images: Vec::new(),
            // Bound extra geometry even for untrusted custom tables.
            remaining_lips: 1024,
        }
    }

    // Form the exposed ends and top of stock sheet-metal guards.
    // The cabinet perimeter reaches the glass and gets no additional lip.
    pub(super) fn guard(
        &mut self,
        m: &mut VisualMesh,
        table: &pin_core::TableManifest,
        images: &mut Vec<ImageData>,
    ) -> bool {
        let Some(wall) = m.name.strip_prefix("visual:walls[") else {
            return false;
        };
        let motif = table.theme.as_ref().and_then(|t| t.motif.as_deref());
        let (height, narrow) = match (table.meta.id.as_str(), motif, wall) {
            ("feature_lab", Some("atomic"), "1]" | "7]" | "8]" | "9]") => (0.092, false),
            ("deep_current", Some("deep_current"), "1]") => (0.100, false),
            // Sky 14 has its own inset wing panel directly inside the crown.
            ("sky_deck", Some("dots"), "1]" | "2]") => (0.100, wall == "2]"),
            ("apex_circuit", Some("circuit"), "1]") => (0.035, false),
            _ => return false,
        };
        if m.model != super::IDENTITY
            || !period::ribbon(m, self.remaining_lips)
            || !m.positions.len().is_multiple_of(4)
            || !m
                .positions
                .chunks_exact(4)
                .all(|p| (p[2][2] - height).abs() < 1e-6)
        {
            return false;
        }
        // The shortened diagonal fold only fits the stock 45° cabinet exit.
        if narrow
            && (m.positions.len() != 8
                || m.positions[1] != m.positions[4]
                || (m.positions[4][0] - 0.466).abs() > 1e-6
                || (m.positions[4][1] - 1.004).abs() > 1e-6
                || (m.positions[5][0] - 0.514).abs() > 1e-6
                || (m.positions[5][1] - 0.956).abs() > 1e-6)
        {
            return false;
        }
        period::trim(m, &mut self.remaining_lips, narrow);
        m.material.base_color = [1.; 4];
        m.material.metallic = 0.68;
        m.material.roughness = 0.38;
        m.material.clearcoat = 0.12;
        self.bind(m, images, Print::Guard);
        true
    }

    pub(super) fn apply(
        &mut self,
        m: &mut VisualMesh,
        material: &str,
        images: &mut Vec<ImageData>,
    ) {
        let p = &mut m.material;
        if material == "playfield_art" && m.base_color_image.is_some() {
            // The exported art already includes its background. Tinting it
            // again with bare wood flattens blues and dulls the white ink.
            p.base_color = [1.0; 4];
            p.clearcoat = 0.48;
            p.clearcoat_roughness = 0.28;
            return;
        }
        // Give the generated GI lens a polished rolled shoulder. It
        // retains its real lamp channel and original footprint. No
        // additive sprite, light, draw call, or opaque marker.
        if material == "lamp_lens"
            && m.name.starts_with("visual:lamp:gi_")
            && m.positions.len() == 37
            && m.lamp.is_some()
            && m.base_color_image.is_none()
            && m.emissive_image.is_none()
        {
            let centre = |axis: usize| {
                let (lo, hi) = m
                    .positions
                    .iter()
                    .fold((f32::MAX, f32::MIN), |(lo, hi), p| {
                        (lo.min(p[axis]), hi.max(p[axis]))
                    });
                (lo + hi) * 0.5
            };
            let (x, y) = (centre(0), centre(1));
            for (pos, n) in m.positions.iter().zip(&mut m.normals) {
                *n = super::normalize([pos[0] - x, pos[1] - y, 0.004]);
            }
            p.clearcoat = 0.64;
            p.clearcoat_roughness = 0.16;
        }
        if m.base_color_image.is_some() || m.emissive_image.is_some() || m.lamp.is_some() {
            return;
        }
        let name = m.name.as_str();
        // The generated VUK annulus is wound in inner/outer pairs.
        // Roll its shading normals across the 3 mm strip so moving the
        // camera catches a narrow chrome glint on either edge. Do not
        // alter the capture radius, the silhouette or the flush height.
        if material == "chrome"
            && name.starts_with("visual:mech:")
            && name.ends_with("#rim")
            && m.positions.len().is_multiple_of(2)
            && m.positions.chunks_exact(2).all(|pair| {
                let [a, b] = [pair[0], pair[1]];
                a[2] == b[2] && ((b[0] - a[0]).hypot(b[1] - a[1]) - 0.003).abs() < 1e-5
            })
        {
            for (pair, normals) in m
                .positions
                .chunks_exact(2)
                .zip(m.normals.chunks_exact_mut(2))
            {
                let [a, b] = [pair[0], pair[1]];
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let k = 0.6 / dx.hypot(dy);
                normals[0] = [-k * dx, -k * dy, 0.8];
                normals[1] = [k * dx, k * dy, 0.8];
            }
            p.base_color = [0.89, 0.92, 0.99, 1.0];
            p.metallic = 0.64;
            p.roughness = 0.19;
            p.clearcoat = 0.36;
            return;
        }
        // The layout ramp sleeve is outside the part-kit wireform
        // on some tables. Keep the exported steel colour and mapping.
        if material == "steel" && name.starts_with("ramps[") {
            p.roughness = 0.6;
            return;
        }
        let print = match material {
            "plastic_translucent" if name.starts_with("visual:mech:") && name.ends_with("#cap") => {
                Print::Bumper
            }
            "plastic_translucent"
                if name.starts_with("visual:part:") || name.ends_with("#cover") =>
            {
                Print::Wing
            }
            "rubber_white" if name.starts_with("visual:posts[") && name.ends_with("#ring") => {
                p.base_color = [0.014, 0.019, 0.025, 1.0];
                p.roughness = 0.58;
                return;
            }
            "rubber_white" if name.starts_with("visual:posts[") => Print::Post,
            "rubber_black" if name.starts_with("visual:flipper:") && name.ends_with("#rubber") => {
                Print::Band
            }
            "plastic_white" if name.starts_with("visual:flipper:") => Print::Bat,
            "plastic_white" if name.starts_with("mech:") && name.ends_with(".face") => {
                Print::Target
            }
            "chrome" if name.ends_with("#shaft") || name.ends_with("#cap") => Print::Stud,
            "wood_painted" if name.starts_with("visual:walls[") => Print::Rail,
            "steel" if name.starts_with("visual:tablegen:lanes[") => Print::Rail,
            "chrome" if name.starts_with("visual:") || name.ends_with(".ring") => Print::Rail,
            _ => return,
        };
        let Some(mut uvs) = project(&m.positions, print) else {
            return;
        };
        // The raised lip of the tyre wraps 2.3 mm over the cap, so it
        // remains visible looking directly down. Only the regular 76 mm
        // lower bats use this mould. Keep curved and short profiles intact.
        let print = if print == Print::Bat
            && matches!(
                name,
                "visual:flipper:lower_left" | "visual:flipper:lower_right"
            )
            && regular_bat(&m.positions, &mut uvs)
        {
            Print::Rim
        } else {
            print
        };
        if print == Print::Rail {
            // A guide shoulder can project to a single pixel. A satin
            // finish spreads the highlight across the shoulder instead
            // of alternating clipped and unlit samples down a diagonal.
            p.base_color = [0.7, 0.74, 0.81, 1.0];
            p.metallic = 0.72;
            p.roughness = 0.5;
            p.clearcoat = 0.;
        } else if print == Print::Stud {
            p.base_color = [0.89, 0.92, 0.99, 1.0];
            p.metallic = 0.72;
            p.roughness = 0.21;
            p.clearcoat = 0.24;
        } else {
            p.clearcoat = 0.65;
            p.clearcoat_roughness = 0.25;
            p.roughness = 0.31;
            p.base_color = [1.0; 4];
            p.subsurface = 0.12;
        }
        if print == Print::Band {
            p.roughness = 0.52;
            p.clearcoat = 0.08;
        }
        m.uvs = uvs;
        if print == Print::Rail {
            roll_lips(m, &mut self.remaining_lips, 0.080, false, false);
        }
        self.bind(m, images, print);
    }

    fn bind(&mut self, m: &mut VisualMesh, images: &mut Vec<ImageData>, print: Print) {
        let index = match self.images.iter().find(|(k, _)| *k == print) {
            Some((_, index)) => *index,
            None => {
                let index = images.len();
                images.push(self.image(print));
                self.images.push((print, index));
                index
            }
        };
        m.base_color_image = Some(index);
    }

    fn image(&self, print: Print) -> ImageData {
        let mut rgba8 = Vec::with_capacity((SIDE * SIDE * 4) as usize);
        for y in 0..SIDE {
            for x in 0..SIDE {
                // Centred coordinates in [-1,1]. Uniform pixel centres
                // keep symmetric designs aligned on even-sized textures.
                let coord = |v| ((2 * v + 1) as f32 - SIDE as f32) / SIDE as f32;
                let [r, g, b] = self.ink(print, coord(x), coord(y));
                rgba8.extend_from_slice(&[r, g, b, 255]);
            }
        }
        ImageData {
            width: SIDE,
            height: SIDE,
            rgba8,
        }
    }

    fn ink(&self, print: Print, x: f32, y: f32) -> Ink {
        let a = x.abs();
        let b = y.abs();
        let r2 = a * a + b * b;
        match print {
            Print::Guide(era) => era.guide(x, y),
            Print::Pillar(era) => era.pillar(y),
            Print::Bumper => {
                // Concentric moulded lip, veneered ring and eight bright
                // petals around the central starburst.
                let spoke = a
                    .min(b)
                    .min((a - b).abs() * std::f32::consts::FRAC_1_SQRT_2);
                if r2 > 0.94 {
                    INK
                } else if r2 > 0.80 {
                    if y < 0.0 { IVORY } else { SILVER }
                } else if r2 > 0.72 {
                    INK
                } else if r2 > 0.30 {
                    if spoke < 0.045 { IVORY } else { self.accent }
                } else if r2 > 0.25 {
                    IVORY
                } else if a + 3.0 * b < 0.44 || b + 3.0 * a < 0.44 {
                    self.trim
                } else {
                    INK
                }
            }
            Print::Wing => {
                // Twin pinstripes around a colour-stepped chevron panel.
                let edge = b.max(a);
                let stripe = (x + 0.22 * b).rem_euclid(0.48);
                if edge > 0.89 {
                    self.trim
                } else if edge > 0.73 || stripe < 0.08 {
                    INK
                } else if stripe < 0.16 {
                    IVORY
                } else {
                    self.accent
                }
            }
            Print::Post => {
                // A turned ferrule, dark compression ring and warm nylon
                // shoulder. The projecting rubber ring is a separate mesh.
                let h = (1.0 - y) * 0.5;
                if (0.30..0.48).contains(&h) || !(0.05..0.95).contains(&h) {
                    INK
                } else if (0.12..0.27).contains(&h) || (0.50..0.73).contains(&h) {
                    self.accent
                } else if h > 0.87 {
                    SILVER
                } else {
                    IVORY
                }
            }
            Print::Band => {
                // Raking bands on the exposed tyre, in the local frame
                // of the flipper so both the raised and resting bat read.
                if b > 0.84 {
                    [59, 10, 11]
                } else if b < 0.24 {
                    [241, 59, 36]
                } else {
                    [197, 24, 14]
                }
            }
            Print::Rim => {
                let u = (x + 1.) * 46.75 - 11.;
                let t = u.clamp(0., 76.);
                let d = 11. - 4.5 * t / 76. - (u - t).hypot(y * 11.);
                if d < 0.45 {
                    [120, 16, 18]
                } else if d < 1.2 {
                    [249, 74, 43]
                } else if d < 2.3 {
                    [190, 21, 17]
                } else if d < 2.8 {
                    [147, 119, 108]
                } else if d < 3.3 {
                    [255, 255, 252]
                } else if (10.0..58.0).contains(&u) && b < 0.075 {
                    [208, 197, 178]
                } else {
                    IVORY
                }
            }
            Print::Bat => {
                // Quiet ivory moulding with a narrow, debossed centre rib.
                // Avoid another bright striped patch over the inlane art.
                if b > 0.87 {
                    SILVER
                } else if a + b * 1.4 < 0.50 && b < 0.10 {
                    [211, 202, 180]
                } else {
                    IVORY
                }
            }
            Print::Target => {
                if !(0.10..=0.54).contains(&r2) {
                    self.accent
                } else if r2 < 0.25 {
                    INK
                } else {
                    IVORY
                }
            }
            Print::Stud => {
                if r2 > 0.86 || (0.53..0.69).contains(&r2) || (r2 < 0.38 && a.min(b) < 0.13) {
                    INK
                } else if (x + 0.35 * y).abs() < 0.22 || (r2 > 0.69 && y < 0.) {
                    IVORY
                } else {
                    SILVER
                }
            }
            Print::Guard => {
                // The same atlas covers the satin face, recessed crease
                // below the fold, polished crown and returned end hems.
                let h = (1. - y) * 0.5;
                if x > 0.56 {
                    SILVER.map(|v| (v as f32 * (0.22 + 0.95 * h)) as u8)
                } else if (0.888..0.922).contains(&h) || h < 0.06 {
                    INK
                } else if (0.86..0.888).contains(&h) || (0.085..0.105).contains(&h) {
                    SILVER
                } else {
                    let shade = 76. + 55. * h + 3. * (155. * y + 2. * x).sin();
                    [shade as u8, (shade + 14.) as u8, (shade + 28.) as u8]
                }
            }
            Print::Rail => {
                // Steel fading toward the shadowed foot. Leave the
                // specular lobe to the lighting, even on narrow tubes.
                let v = (163.0 - 47.0 * y) as u8;
                [v.saturating_sub(12), v, v.saturating_add(19)]
            }
        }
    }
}

// A projected straight capsule spans pivot radius + length + tip
// radius. Orient the wider end at u = 0 regardless of bat handedness.
fn regular_bat(points: &[[f32; 3]], uvs: &mut [[f32; 2]]) -> bool {
    let Some((a, b)) = uvs
        .iter()
        .position(|p| p[0] == 0.)
        .zip(uvs.iter().position(|p| p[0] == 1.))
    else {
        return false;
    };
    let length = (points[a][0] - points[b][0]).hypot(points[a][1] - points[b][1]);
    if (length - 0.0935).abs() > 0.0003 {
        return false;
    }
    let ends = uvs.iter().fold([0.0_f32; 2], |mut e, [u, v]| {
        if !(0.17..=0.83).contains(u) {
            let i = usize::from(*u > 0.5);
            e[i] = e[i].max((v - 0.5).abs());
        }
        e
    });
    if (ends[0] - ends[1]).abs() < 0.10 {
        return false;
    }
    if ends[0] < ends[1] {
        for uv in uvs {
            uv[0] = 1. - uv[0];
        }
    }
    true
}

/// Planar projection in the part's own frame. Determine a bat or
/// playfield plate's major axis from its longest rim-to-rim span; UVs
/// then rotate with the bat. Steel uses its height and targets their face.
fn project(points: &[[f32; 3]], print: Print) -> Option<Vec<[f32; 2]>> {
    let mut axis = [1.0, 0.0];
    if matches!(print, Print::Wing | Print::Bat | Print::Target) {
        let mut p = *points.first()?;
        for _ in 0..2 {
            let mut far = 0.0;
            let mut end = p;
            for q in points {
                let d = (q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2);
                if d > far {
                    far = d;
                    end = *q;
                }
            }
            if far > 0.0 {
                axis = [(end[0] - p[0]) / far.sqrt(), (end[1] - p[1]) / far.sqrt()];
            }
            p = end;
        }
    }
    let [u, v] = axis;
    let coords = |[x, y, z]: [f32; 3]| {
        let across = if matches!(
            print,
            Print::Rail | Print::Target | Print::Band | Print::Post
        ) {
            z
        } else {
            y * u - x * v
        };
        [x * u + y * v, across]
    };
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for p in points {
        let q = coords(*p);
        for i in 0..2 {
            if !q[i].is_finite() {
                return None;
            }
            min[i] = min[i].min(q[i]);
            max[i] = max[i].max(q[i]);
        }
    }
    if !(max[0] - min[0]).is_finite()
        || !(max[1] - min[1]).is_finite()
        || max[1] <= min[1]
        || (max[0] <= min[0] && print != Print::Rail)
    {
        return None;
    }
    let uv = |x: f32, i: usize| (x - min[i]) / (max[i] - min[i]).max(1e-8);
    Some(
        points
            .iter()
            .map(|p| {
                let [x, y] = coords(*p);
                [uv(x, 0), 1.0 - uv(y, 1)]
            })
            .collect(),
    )
}

/// The generated playfield walls are vertical quads in the order
/// low A, low B, high B, high A. Roll a narrow steel lip over the top
/// edge. Keep its crown within the wall height and the original strip in
/// place, so the ball clearance and collision surfaces stay unchanged.
fn roll_lips(
    m: &mut VisualMesh,
    remaining: &mut usize,
    max_height: f32,
    fitted: bool,
    narrow: bool,
) {
    // Profile offsets in units of the 2.5 mm radius. Use symmetric
    // texture coordinates, with the same tint at both crowns.
    const SECTION: [(f32, f32, f32); 9] = [
        (-1.0, -1.5, 0.98),
        (-1.0, 0.0, 0.68),
        (-0.866, 0.5, 0.42),
        (-0.5, 0.866, 0.16),
        (0.0, 1.0, 0.0),
        (0.5, 0.866, 0.16),
        (0.866, 0.5, 0.42),
        (1.0, 0.0, 0.68),
        (1.0, -1.5, 0.98),
    ];
    // A return under the apron has two extra vertices marking the
    // tray edge. Terminate the trim there, above the original face.
    let n = m.positions.len() - if fitted { 2 } else { 0 };
    if !n.is_multiple_of(4) || n / 4 > *remaining {
        return;
    }
    for i in (0..n).step_by(4) {
        let [low_a, mut low_b, mut b, a] = std::array::from_fn(|j| m.positions[i + j]);
        if fitted && i + 4 == n {
            b = m.positions[n + 1];
            low_b = [b[0], b[1], low_a[2]];
        }
        let radius = if narrow { 0.00075 } else { 0.0025 };
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let length = (dx * dx + dy * dy).sqrt();
        if !(0.0001..=3.0).contains(&length)
            || [(a, low_a), (b, low_b)].iter().any(|(hi, lo)| {
                hi[..2] != lo[..2] || !(0.032..=max_height).contains(&(hi[2] - lo[2]))
            })
        {
            continue;
        }
        // Sky Deck's launch lip at x=466 is just 1 mm from the raised
        // x=465 guard. A folded 1.5 mm section leaves 0.25 mm clear.
        // Set its last diagonal cut back along the rail so the roll and
        // mounting foot end inside x=514. The actual face stays untouched.
        if narrow && i + 4 == n {
            b[0] -= 0.00075;
            b[1] += 0.00075;
        }
        let start = m.positions.len() as u32;
        for (j, (radial, height, v)) in SECTION.iter().copied().enumerate() {
            let nx = -dy / length * radial;
            let ny = dx / length * radial;
            for [x, y, z] in [a, b] {
                m.positions.push([
                    x + radius * nx,
                    y + radius * ny,
                    z + radius * (height - 1.0),
                ]);
                m.normals.push([nx, ny, height.max(0.)]);
                m.uvs.push([0.5, v]);
            }
            if j > 0 {
                let k = start + 2 * (j as u32 - 1);
                m.indices.extend([k, k + 1, k + 2, k + 2, k + 1, k + 3]);
            }
        }
        // Close the cut section at exposed ends. Duplicate the ring
        // for a planar end normal, leaving the rolled edge smooth.
        for (side, end, neighbour) in [(0, a, i.checked_sub(2)), (1, b, Some(i + 7))] {
            if neighbour.is_some_and(|j| j < n && m.positions[j] == end) {
                continue;
            }
            let sign = if side == 0 { -1. } else { 1. };
            let cap = m.positions.len() as u32;
            for j in 0..SECTION.len() {
                let k = start as usize + j * 2 + side;
                m.positions.push(m.positions[k]);
                m.normals.push([sign * dx / length, sign * dy / length, 0.]);
                m.uvs.push([0.5, 0.65]);
                if j >= 2 {
                    let last = cap + j as u32;
                    m.indices.extend(if side == 0 {
                        [cap, last - 1, last]
                    } else {
                        [cap, last, last - 1]
                    });
                }
            }
        }
        // A shadowed mounting channel where the metal enters the wood.
        // Keep the flush skirt clear of the ends of the lane. Lower
        // rails only, never span a transfer window or a raised wireform.
        if low_a[2] == 0. && low_b[2] == 0. && length > 0.012 && m.name.starts_with("visual:walls[")
        {
            for hand in [-1., 1.] {
                let start = m.positions.len() as u32;
                for (w, h, v) in [
                    (0., 0.0014, 0.95),
                    (0.002, 0.0014, 0.95),
                    (0.003, 0.0003, 0.35),
                ] {
                    let w = if narrow { w * 0.25 } else { w };
                    for [x, y, _] in [a, b] {
                        m.positions.push([
                            x - dy / length * w * hand,
                            y + dx / length * w * hand,
                            h,
                        ]);
                        m.normals.push([0., 0., 1.]);
                        m.uvs.push([0.5, v]);
                    }
                }
                for k in [start, start + 2] {
                    for mut tri in [[k, k + 1, k + 2], [k + 2, k + 1, k + 3]] {
                        if hand < 0. {
                            tri.reverse();
                        }
                        m.indices.extend(tri);
                    }
                }
            }
        }
        *remaining -= 1;
    }
}
