//! Small screen-printed surfaces for the generated parts kit. The patterns
//! share one texture per finish per table. They follow the existing meshes,
//! including their animated transforms, without another draw or shader.
use super::{ImageData, VisualMesh};
use pin_assets::gltf::PbrMaterial;
use pin_core::{TableManifest, schema::PartLibrary};

mod livery;
pub(super) mod period;
mod pressings;
#[cfg(test)]
mod tests;

type Ink = [u8; 3];
const IVORY: Ink = [252, 246, 221];
const INK: Ink = [12, 19, 38];
const SILVER: Ink = [188, 205, 224];
const SIDE: u32 = 128;

#[derive(Clone, Copy, PartialEq)]
enum Print {
    Bumper,
    Cup,
    Ring,
    Sling,
    Wing,
    Bat,
    Rim,
    Target,
    Stud,
    Post,
    Band,
    Rail,
    Guard(Option<Ink>),
    Guide(period::Era),
    Pillar(period::Era, bool),
}

pub(super) struct Finishes {
    accent: Ink,
    trim: Ink,
    light: Ink,
    dark: Ink,
    metal: Ink,
    flipper: Ink,
    rubber: [f32; 3],
    stock: Option<PartLibrary>,
    images: Vec<(Print, usize)>,
    remaining_lips: usize,
    remaining_rings: usize,
    remaining_seats: usize,
}

impl Finishes {
    pub(super) fn for_table(table: &TableManifest, era: Option<period::Era>) -> Self {
        let theme = table.effective_theme();
        let kit = Self::new(&theme.palette);
        let motif = table.theme.as_ref().and_then(|t| t.motif.as_deref());
        let livery = livery::Livery::of(&table.meta.id, motif);
        Self {
            stock: if super::dressing::scenery(table).is_some() || era.is_some() {
                PartLibrary::builtin().ok()
            } else {
                None
            },
            ..match livery {
                Some(l) => Self {
                    accent: l.accent,
                    trim: l.trim,
                    light: l.light,
                    dark: l.dark,
                    metal: l.metal,
                    flipper: l.flipper,
                    rubber: l.rubber,
                    ..kit
                },
                None => kit,
            }
        }
    }

    /// The shared kit look tinted by a theme `palette`: accent from its
    /// third colour, trim from its fourth (a three-colour palette uses its
    /// second instead of a fixed blue). Entries are read by index with a
    /// fallback, so a short or empty palette is fine.
    pub(super) fn new(palette: &[Ink]) -> Self {
        let trim = match palette.len() {
            3 => palette.get(1).copied(),
            _ => palette.get(3).copied(),
        };
        Self {
            accent: palette.get(2).copied().unwrap_or([245, 74, 36]),
            trim: trim.unwrap_or([78, 198, 248]),
            light: IVORY,
            dark: INK,
            metal: SILVER,
            flipper: IVORY,
            rubber: livery::KIT_RUBBER,
            stock: None,
            images: Vec::new(),
            // Bound extra geometry even for untrusted custom tables.
            remaining_lips: 1024,
            remaining_rings: 4,
            remaining_seats: 32,
        }
    }

    // Only form the untextured, unmodified kit. A replacement material,
    // a per-part colour or a different profile keeps its own finish.
    pub(super) fn form(
        &mut self,
        m: &mut VisualMesh,
        table: &TableManifest,
        g: &PbrMaterial,
        images: &mut Vec<ImageData>,
    ) -> bool {
        if m.name.starts_with("visual:walls[") {
            return g.metallic == 0. && g.roughness == 0.5 && self.sheet(m, table, g, images);
        }
        let post = m.name.starts_with("visual:posts[");
        let cup = m.name.starts_with("visual:mech:") && m.name.ends_with("#cup");
        if !(post
            || cup
            || m.name.starts_with("mech:bumper_")
            || m.name.starts_with("visual:mech:sling_"))
        {
            return false;
        }
        let Some(def) = self.stock.as_ref().and_then(|lib| lib.material(&g.name)) else {
            return false;
        };
        if g.metallic != def.metallic
            || g.roughness != def.roughness
            || !matches_paint(g, &def.base_color)
        {
            return false;
        }
        let id = g.name.as_str();
        if cup && id == "plastic_black" && pressings::cup(m) {
            self.bind(m, images, Print::Cup);
        } else if pressings::sling(m, id) {
            self.bind(m, images, Print::Sling);
        } else if id == "chrome" && self.remaining_rings > 0 && pressings::bumper_ring(m) {
            self.remaining_rings -= 1;
            self.bind(m, images, Print::Ring);
        } else if post
            && ((id == "chrome" && m.name.ends_with("#cap"))
                || (id == "rubber_white" && m.name.ends_with(']')))
            && let Some(profile) = period::cylinder(m)
        {
            self.apply(m, id, images);
            if id == "chrome" {
                pressings::stud(m, profile);
            } else {
                self.mount(m, profile);
            }
        } else {
            return false;
        }
        true
    }

    // Keep the stock guide finish usable with both generator formats.
    // The newer kit encodes the body colour in the material name and
    // repeats it as a linear factor. Leave re-coloured meshes alone.
    fn sheet(
        &mut self,
        m: &mut VisualMesh,
        table: &TableManifest,
        g: &PbrMaterial,
        images: &mut Vec<ImageData>,
    ) -> bool {
        if g.name == "wood_painted" {
            return g.base_color == [0.024157632, 0.026241222, 0.054480277, 1.]
                && self.guard(m, table, images);
        }
        if self.stock.is_none() {
            return false;
        }
        let (id, motif) = (
            table.meta.id.as_str(),
            table.theme.as_ref().and_then(|t| t.motif.as_deref()),
        );
        let expected = match (id, motif) {
            ("apex_circuit", Some("circuit")) => "#1c2541",
            ("sky_deck", Some("dots")) => "#203973",
            ("feature_lab", Some("atomic")) => "#223e67",
            ("deep_current", Some("deep_current")) => "#0a2545",
            _ => return false,
        };
        if g.name.strip_prefix("wood_painted") != Some(expected) || !matches_paint(g, expected) {
            return false;
        }
        self.fold(
            m,
            table,
            images,
            pin_core::schema::parts::parse_color(expected),
        )
    }

    fn guard(
        &mut self,
        m: &mut VisualMesh,
        table: &TableManifest,
        images: &mut Vec<ImageData>,
    ) -> bool {
        self.fold(m, table, images, None)
    }

    // Form the exposed ends and top of stock sheet-metal guards.
    // The cabinet perimeter reaches the glass and gets no additional lip.
    fn fold(
        &mut self,
        m: &mut VisualMesh,
        table: &TableManifest,
        images: &mut Vec<ImageData>,
        paint: Option<Ink>,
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
            // The lower stock guides reach 35 mm, or 32 mm under
            // the apron. Exclude perimeter, acrylics and tall shields.
            (_, _, w)
                if paint.is_some()
                    && w.strip_suffix(']')
                        .and_then(|v| v.parse::<u16>().ok())
                        .is_some_and(|i| i > 0)
                    && m.positions.get(2).is_some_and(|p| {
                        (p[2] - 0.035).abs() < 1e-6 || (p[2] - 0.032).abs() < 1e-6
                    }) =>
            {
                (m.positions[2][2], false)
            }
            _ => return false,
        };
        // The two jogs in the right return are 7.07 mm (Circuit)
        // and 11 mm (Deck). Each has room for the 5 mm end fold.
        // A 2 mm mounting tab behind a sling does not.
        let min_span = if matches!(
            (table.meta.id.as_str(), wall),
            ("apex_circuit", "10]") | ("sky_deck", "19]")
        ) {
            0.007
        } else {
            0.012
        };
        if m.model != super::IDENTITY
            || !period::guide_strip(m, self.remaining_lips, min_span)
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
        m.material.metallic = 0.72;
        m.material.roughness = 0.54;
        m.material.clearcoat = 0.08;
        m.material.clearcoat_roughness = 0.45;
        self.bind(m, images, Print::Guard(paint));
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
        // A solid round wire has no painted web or darkened foot.
        // Keep the narrow, bright crest on the part kit's actual tube.
        if material == "chrome" && name == "visual:ramp_wire" {
            p.base_color = [0.75, 0.80, 0.87, 1.];
            p.metallic = 0.70;
            p.roughness = 0.36;
            p.clearcoat = 0.;
            return;
        }
        // A freestanding layout rail keeps the exported steel colour.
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
                let [r, g, b] = self.rubber;
                p.base_color = [r, g, b, 1.0];
                p.roughness = 0.58;
                return;
            }
            "rubber_white" if name.starts_with("visual:posts[") => Print::Post,
            "rubber_black" | "rubber_red"
                if name.starts_with("visual:flipper:") && name.ends_with("#rubber") =>
            {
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
        } else if print == Print::Band {
            // Preserve the kit's rubber colour, including the red
            // replacement band on Apex Circuit.
            p.roughness = 0.56;
            p.clearcoat = 0.06;
        } else {
            p.clearcoat = 0.65;
            p.clearcoat_roughness = 0.25;
            p.roughness = 0.31;
            p.base_color = [1.0; 4];
            p.subsurface = 0.12;
        }
        m.uvs = uvs;
        if print == Print::Rail {
            roll_lips(m, &mut self.remaining_lips, 0.080, false, false);
        }
        self.bind(m, images, print);
    }

    fn mount(&mut self, m: &mut VisualMesh, profile: [f32; 3]) {
        if self.remaining_seats > 0 && pressings::seat(m, profile) {
            self.remaining_seats -= 1;
        }
    }

    fn bind(&mut self, m: &mut VisualMesh, images: &mut Vec<ImageData>, print: Print) {
        // Reserve the far strip of both post prints for the countersunk
        // seat. The barrel spans the full height of the texture.
        if matches!(print, Print::Post | Print::Pillar(..)) {
            for uv in &mut m.uvs {
                uv[0] *= 0.72;
            }
        }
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
            Print::Pillar(era, steel) => era.pillar(x, y, steel),
            Print::Sling => {
                pressings::sling_ink(x, y, self.trim, [self.light, self.dark, self.metal])
            }
            Print::Cup => pressings::cup_ink(x, y),
            Print::Ring => {
                // A pressed chrome striking band between the skirt
                // seat and the narrow recess under the rolled lip.
                let h = (1. - y) * 0.5;
                if h < 0.10 || (0.73..0.84).contains(&h) {
                    [52, 61, 75]
                } else if !(0.20..0.67).contains(&h) {
                    [239, 243, 251]
                } else {
                    [148, 162, 182]
                }
            }
            Print::Bumper => {
                // Concentric moulded lip, veneered ring and eight bright
                // petals around the central starburst.
                let spoke = a
                    .min(b)
                    .min((a - b).abs() * std::f32::consts::FRAC_1_SQRT_2);
                if r2 > 0.94 {
                    self.dark
                } else if r2 > 0.80 {
                    if y < 0.0 { self.light } else { self.metal }
                } else if r2 > 0.72 {
                    self.dark
                } else if r2 > 0.30 {
                    if spoke < 0.045 {
                        self.light
                    } else {
                        self.accent
                    }
                } else if r2 > 0.25 {
                    self.light
                } else if a + 3.0 * b < 0.44 || b + 3.0 * a < 0.44 {
                    self.trim
                } else {
                    self.dark
                }
            }
            Print::Wing => {
                // Twin pinstripes around a colour-stepped chevron panel.
                let edge = b.max(a);
                let stripe = (x + 0.22 * b).rem_euclid(0.48);
                if edge > 0.89 {
                    self.trim
                } else if edge > 0.73 || stripe < 0.08 {
                    self.dark
                } else if stripe < 0.16 {
                    self.light
                } else {
                    self.accent
                }
            }
            Print::Post => {
                // A turned ferrule, dark compression ring and warm nylon
                // shoulder. The projecting rubber ring is a separate mesh.
                let h = (1.0 - y) * 0.5;
                if x > 0.56 {
                    pressings::seat_ink(self.metal, y)
                } else if (0.30..0.48).contains(&h) || !(0.05..0.95).contains(&h) {
                    self.dark
                } else if (0.12..0.27).contains(&h) || (0.50..0.73).contains(&h) {
                    self.accent
                } else if h > 0.87 {
                    self.metal
                } else {
                    self.light
                }
            }
            Print::Band => {
                // Only the moulding's relief modulates the material.
                if b > 0.84 {
                    [132; 3]
                } else if b < 0.24 {
                    [255; 3]
                } else {
                    [227; 3]
                }
            }
            Print::Rim => {
                let u = (x + 1.) * 46.75 - 11.;
                let t = u.clamp(0., 76.);
                let d = 11. - 4.5 * t / 76. - (u - t).hypot(y * 11.);
                if d < 0.45 {
                    [22, 23, 29]
                } else if d < 1.2 {
                    [75, 79, 87]
                } else if d < 2.3 {
                    [31, 32, 38]
                } else if d < 2.8 {
                    [147, 119, 108]
                } else if d < 3.3 {
                    [255, 255, 252]
                } else if (4.4..5.6).contains(&u.hypot(y * 11.)) {
                    [130, 122, 111]
                } else if (u - u.clamp(10., 58.)).hypot(y * 11.) < 1.05 {
                    if y > 0.025 { [255; 3] } else { [199, 190, 172] }
                } else {
                    self.flipper
                }
            }
            Print::Bat => {
                // Quiet moulding with a narrow, debossed centre rib.
                // Avoid another bright striped patch over the inlane art.
                if b > 0.87 {
                    self.metal
                } else if a + b * 1.4 < 0.50 && b < 0.10 {
                    [211, 202, 180]
                } else {
                    self.flipper
                }
            }
            Print::Target => {
                if !(0.10..=0.54).contains(&r2) {
                    self.accent
                } else if r2 < 0.25 {
                    self.dark
                } else {
                    self.light
                }
            }
            Print::Stud => {
                if r2 > 0.86 || (0.53..0.69).contains(&r2) || (r2 < 0.38 && a.min(b) < 0.13) {
                    self.dark
                } else if (x + 0.35 * y).abs() < 0.22 || (r2 > 0.69 && y < 0.) {
                    self.light
                } else {
                    self.metal
                }
            }
            Print::Guard(paint) => {
                // The same atlas covers the satin face, recessed crease
                // below the fold, polished crown and returned end hems.
                let h = (1. - y) * 0.5;
                if x > 0.56 {
                    // A narrow burnished line at the apex of the fold,
                    // with a satin finish on both shoulders.
                    let ridge = (1. - 24. * (1. - h)).max(0.);
                    let gain = 0.17 + 0.65 * h.sqrt() + 0.36 * ridge;
                    SILVER.map(|v| (v as f32 * gain) as u8)
                } else if (0.888..0.922).contains(&h) || h < 0.06 {
                    INK
                } else if (0.86..0.888).contains(&h) || (0.085..0.105).contains(&h) {
                    SILVER
                } else {
                    let grain = 3. * (155. * y + 2. * x).sin();
                    paint
                        .unwrap_or([131, 145, 159])
                        .map(|v| (v as f32 * (0.58 + 0.48 * h) + grain) as u8)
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

fn matches_paint(g: &PbrMaterial, paint: &str) -> bool {
    g.base_color[3] == 1.
        && super::lamp_parse_color(paint).is_some_and(|rgb| {
            rgb.iter()
                .zip(g.base_color)
                .all(|(a, b)| (a - b).abs() < 1e-6)
        })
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

// A pressed corner has a common cut plane on both sides of its bend.
// The sum of the two unit normals divided by 1 + cos(angle) projects
// to exactly one radius on each side. Avoid long spikes on a reversal
// and leave short pieces, discontinuities and notched ends square.
fn mitre(prev: [f32; 3], p: [f32; 3], next: [f32; 3]) -> Option<[f32; 2]> {
    if prev[2] != p[2] || p[2] != next[2] {
        return None;
    }
    let normal = |a: [f32; 3], b: [f32; 3]| {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = dx.hypot(dy);
        (0.007..=3.).contains(&len).then(|| [-dy / len, dx / len])
    };
    let a = normal(prev, p)?;
    let b = normal(p, next)?;
    let d = 1. + a[0] * b[0] + a[1] * b[1];
    let short = (p[0] - prev[0]).hypot(p[1] - prev[1]) < 0.012
        || (p[0] - next[0]).hypot(p[1] - next[1]) < 0.012;
    // A short span leaves under two millimetres after the end fold.
    (d >= if short { 1.5 } else { 0.5 }).then(|| [(a[0] + b[0]) / d, (a[1] + b[1]) / d])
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
    // A pressed crown above two straight flanges. |x|³ + z³ = 1
    // gives a broader highlight than a circular bead in the same
    // envelope. Entries are offset, height, unit normal and texture V.
    const SECTION: [(f32, f32, f32, f32, f32); 9] = [
        (-1., -1.5, -1., 0., 0.98),
        (-1., 0., -1., 0., 0.68),
        (-0.909, 0.630, -0.9013, 0.4333, 0.42),
        (-0.630, 0.909, -0.4333, 0.9013, 0.16),
        (0., 1., 0., 1., 0.),
        (0.630, 0.909, 0.4333, 0.9013, 0.16),
        (0.909, 0.630, 0.9013, 0.4333, 0.42),
        (1., 0., 1., 0., 0.68),
        (1., -1.5, 1., 0., 0.98),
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
        let square = [-dy / length, dx / length];
        let start_cut = if i >= 4 && m.positions[i - 2] == a {
            mitre(m.positions[i - 1], a, m.positions[i + 2])
        } else {
            None
        };
        let end_cut = if i + 4 < n && m.positions[i + 7] == b {
            mitre(a, b, m.positions[i + 6])
        } else {
            None
        };
        let ends = [
            (a, start_cut.unwrap_or(square)),
            (b, end_cut.unwrap_or(square)),
        ];
        let start = m.positions.len() as u32;
        for (j, (radial, height, side, up, v)) in SECTION.iter().copied().enumerate() {
            let nx = -dy / length * side;
            let ny = dx / length * side;
            for ([x, y, z], [u, v_axis]) in ends {
                m.positions.push([
                    x + radius * u * radial,
                    y + radius * v_axis * radial,
                    z + radius * (height - 1.0),
                ]);
                m.normals.push([nx, ny, up]);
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
                // Carry the polish around the corner. The normal still
                // changes abruptly at this planar end.
                m.uvs.push(m.uvs[k]);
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
        if low_a[2] == 0.
            && low_b[2] == 0.
            && length >= 0.007
            && m.name.starts_with("visual:walls[")
        {
            for hand in [-1., 1.] {
                let start = m.positions.len() as u32;
                for (w, h, v) in [
                    (0., 0.0014, 0.95),
                    (0.002, 0.0014, 0.95),
                    (0.003, 0.0003, 0.35),
                ] {
                    let w = if narrow { w * 0.25 } else { w };
                    for ([x, y, _], [u, v_axis]) in ends {
                        m.positions
                            .push([x + u * w * hand, y + v_axis * w * hand, h]);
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

/// Largest height spread (metres, table frame) of a flush insert: flat in
/// the deck it is set into.
const FLUSH_INSERT_THICKNESS: f32 = 0.0005;

/// Whether `m` is a flush lamp insert: an opaque, lamp-driven emitter
/// lying flat in a deck (every vertex within [`FLUSH_INSERT_THICKNESS`]
/// in height and every normal facing up in the table frame). Bulbs, domes,
/// lenses and lit buttons are not.
pub(crate) fn is_flush_insert(m: &VisualMesh) -> bool {
    // False for a NaN emission too.
    let emits = m.material.lamp_emissive > 0.0;
    if m.lamp.is_none() || !emits || m.transparent || m.positions.is_empty() {
        return false;
    }
    let world = |p: [f32; 3]| pin_render::pbr::math::transform_point(&m.model, p);
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for &p in &m.positions {
        let z = world(p)[2];
        lo = lo.min(z);
        hi = hi.max(z);
    }
    let origin = world([0.0; 3]);
    let up = m.normals.iter().all(|&n| {
        let w = world(n);
        let d = [w[0] - origin[0], w[1] - origin[1], w[2] - origin[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        len > 0.0 && d[2] / len > 0.99
    });
    hi - lo <= FLUSH_INSERT_THICKNESS && up
}

/// Flush lamp inserts sit under the playfield's lacquer: give one without
/// a clear coat of its own the playfield's ([`MaterialKind::PlayfieldWood`]
/// clear coat and its roughness), so lit or dark it shows the same glossy
/// highlight as the field around it. Returns whether it changed.
pub(crate) fn lacquer_flush_insert(m: &mut VisualMesh) -> bool {
    if !is_flush_insert(m) || m.material.clearcoat > 0.0 {
        return false;
    }
    let wood = pin_render::pbr::MaterialKind::PlayfieldWood.params();
    m.material.clearcoat = wood.clearcoat;
    m.material.clearcoat_roughness = wood.clearcoat_roughness;
    true
}
