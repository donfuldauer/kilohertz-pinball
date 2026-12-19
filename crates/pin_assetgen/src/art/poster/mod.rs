//! Original spot-colour illustrations. The print is chosen by theme motif,
//! never the table id. Each plate has the same 512 × 384 registration grid
//! as the translite. The logo, light mask and smaller cabinet impressions
//! come from the same drawing as the playfield.
mod engraving;
mod history;
use history::Era;
mod field;
mod lettering;
pub(super) use lettering::caption;
pub(crate) use lettering::hand_caption_shaped;
mod scenes;

use super::look::{Hand, Look, pen};
use super::{BLACK, ColorType, Image, WHITE, mix, palette_color};
use crate::TableMeta;

type Ink = [u8; 3];
type Point = (i64, i64);

#[derive(Copy, Clone)]
pub(crate) enum Print {
    Race,
    Flight,
    Lab,
    Historical(Era),
}

impl Print {
    pub(crate) fn for_motif(id: &str) -> Option<Self> {
        match id {
            "circuit" => Some(Self::Race),
            "dots" => Some(Self::Flight),
            "atomic" => Some(Self::Lab),
            "penny_fair" => Some(Self::Historical(Era::Fair)),
            "bell_garden" => Some(Self::Historical(Era::Garden)),
            "solar_relay" => Some(Self::Historical(Era::Solar)),
            "night_post" => Some(Self::Historical(Era::Post)),
            "deep_current" => Some(Self::Historical(Era::Ocean)),
            _ => None,
        }
    }
    fn inks(self, meta: &TableMeta) -> Palette {
        let c = |i| palette_color(meta, i);
        let (shade, key, spot, light) = match self {
            Self::Race | Self::Flight => (c(1), c(2), c(3), c(4)),
            Self::Lab => (c(3), c(1), c(2), c(4)),
            Self::Historical(era) => return era.inks(),
        };
        Palette {
            dark: mix(c(0), BLACK, 116),
            shade,
            key,
            spot,
            light,
        }
    }
}

#[derive(Copy, Clone)]
struct Palette {
    dark: Ink,
    shade: Ink,
    key: Ink,
    spot: Ink,
    light: Ink,
}

struct Plate {
    img: Image,
    pal: Palette,
    look: Look,
    /// The plate prints small where it is seen (the playfield's own
    /// wordmark): lettering takes its small-text form.
    small: bool,
}

/// Union of the square nib impressions along a DDA line. The nib centre
/// is monotone in both axes, so the first and last steps touching each
/// scanline bound a single opaque span. This preserves the proof image
/// while keeping work proportional to ink area at high print densities.
fn stroke(img: &mut Image, a: Point, b: Point, width: i64, ink: Ink) {
    let steep = (a.1 - b.1).abs() > (a.0 - b.0).abs();
    let axis = |(x, y)| if steep { (y, x) } else { (x, y) };
    let (u, v) = axis(a);
    let (end, last) = axis(b);
    let count = (end - u).abs();
    let d = (end - u).signum();
    let at = |step: i64| v + (last - v) * step.clamp(0, count) / count.max(1);
    let left = width / 2;
    let right = width.max(1) - left;
    for i in u.min(end) - left..u.max(end) + right {
        let p = at((i - u - right + 1) * d);
        let q = at((i - u + left) * d);
        let (x0, y0) = axis((i, p.min(q) - left));
        let (x1, y1) = axis((i + 1, p.max(q) + right));
        img.fill_rect(x0, y0, x1, y1, ink, 255);
    }
}

impl Plate {
    fn new(pal: Palette, color: ColorType) -> Self {
        Self {
            img: Image::new(512, 384, color),
            pal,
            look: Look::LEGACY,
            small: false,
        }
    }
    fn scaled(pal: Palette, height: u32, density: u32) -> Self {
        Self {
            img: Image::new(512 * density, height * density, ColorType::Rgb),
            pal,
            look: Look::LEGACY,
            small: false,
        }
    }
    fn with(self, look: Look) -> Self {
        Self { look, ..self }
    }
    fn inks(&self) -> [Ink; 5] {
        let p = self.pal;
        [p.dark, p.shade, p.key, p.spot, p.light]
    }
    fn density(&self) -> i64 {
        i64::from(self.img.width / 512)
    }
    fn circle(&mut self, x: i64, y: i64, r: i64, ring: i64, c: Ink, alpha: u8) {
        let d = self.density();
        self.img.circle(x * d, y * d, r * d, ring * d, c, alpha);
    }
    fn poly(&mut self, ink: Ink, outline: &[Point]) {
        let d = self.density() as f64;
        let p: Vec<_> = outline
            .iter()
            .map(|&(x, y)| [x as f64 * d, y as f64 * d])
            .collect();
        super::layout::fill_poly(&mut self.img, &p, ink, &mut Vec::new());
    }
    fn line(&mut self, ink: Ink, sz: i64, pts: &[Point]) {
        for pair in pts.windows(2) {
            let [(a, b), (c, d)] = [pair[0], pair[1]];
            let k = self.density();
            stroke(&mut self.img, (a * k, b * k), (c * k, d * k), sz * k, ink);
        }
    }
    fn rect(&mut self, ink: Ink, x: i64, y: i64, w: i64, h: i64) {
        let d = self.density();
        self.img
            .fill_rect(x * d, y * d, (x + w) * d, (y + h) * d, ink, 255)
    }
    fn ellipse(&mut self, ink: Ink, x: i64, y: i64, rx: i64, ry: i64) {
        let d = self.density();
        let (x, y, rx, ry) = (x * d, y * d, rx * d, ry * d);
        for dy in -ry..=ry {
            let half = libm::sqrt((ry * ry - dy * dy) as f64) * rx as f64 / ry as f64;
            self.img.fill_rect(
                x - half as i64,
                y + dy,
                x + half as i64 + 1,
                y + dy + 1,
                ink,
                255,
            );
        }
    }
    fn disc(&mut self, ink: Ink, x: i64, y: i64, r: i64) {
        self.ellipse(ink, x, y, r, r)
    }
    fn spark(&mut self, x: i64, y: i64, r: i64) {
        self.poly(
            WHITE,
            &[
                (x, y - r),
                (x + 2, y - 2),
                (x + r, y),
                (x + 2, y + 2),
                (x, y + r),
                (x - 2, y + 2),
                (x - r, y),
                (x - 2, y - 2),
            ],
        )
    }
    fn sky(&mut self, top: Ink, horizon: Ink, edge: i64) {
        for y in 0..edge {
            self.rect(mix(top, horizon, (y * 255 / edge) as u8), 0, y, 512, 1);
        }
        // Fine halftone on a staggered grid, concentrated at the edges.
        for row in 0..edge / 7 {
            for col in 0..74 {
                let x = col * 7 + row % 2 * 3;
                let y = row * 7;
                if (x - 256i64).abs() + y / 4 > 160 {
                    self.circle(x, y, 2, 0, WHITE, 36);
                }
            }
        }
    }

    // A small, symmetric filter at plate resolution softens stairsteps
    // on raked edges. Apply it before registration marks and lettering.
    fn soften(&mut self) {
        if self.density() > 1 {
            return;
        }
        let stride = self.img.width as usize * 3;
        let src = &self.img.data;
        let mut dst = src.clone();
        for (i, pixel) in dst
            .iter_mut()
            .enumerate()
            .take(src.len() - stride)
            .skip(stride)
        {
            let a = |j: usize| u16::from(src[j]);
            *pixel =
                ((8 * a(i) + a(i - 3) + a(i + 3) + a(i - stride) + a(i + stride) + 6) / 12) as u8;
        }
        self.img.data = dst;
    }

    fn scenery(&mut self, print: Print) {
        match print {
            Print::Race => self.race(),
            Print::Flight => self.flight(),
            Print::Lab => self.lab(),
            Print::Historical(era) => self.vignette(era),
        }
        self.soften();
    }
}

pub(crate) fn translite(
    print: Print,
    meta: &TableMeta,
    title: &str,
    layer: ColorType,
    look: Look,
) -> Image {
    let mut p = Plate::new(print.inks(meta), layer).with(look);
    if layer == ColorType::Rgb {
        p.scenery(print);
        border(&mut p, look);
    }
    p.wordmark(print, title);
    p.img
}

/// The translite's border: the house border, or the plain three-line frame.
fn border(p: &mut Plate, look: Look) {
    if let Some(house) = look.house() {
        let inks = p.inks();
        super::look::trim::translite_border(&mut p.img, house, inks);
        return;
    }
    for (inset, ink) in [(0, p.pal.dark), (3, p.pal.key), (5, p.pal.dark)] {
        let (r, b) = (511 - inset, 383 - inset);
        p.line(
            ink,
            if inset == 0 { 5 } else { 2 },
            &[
                (inset, inset),
                (r, inset),
                (r, b),
                (inset, b),
                (inset, inset),
            ],
        );
    }
}

/// The translite border of `print` with `look` on a plain ground of the
/// palette's light ink, with no scenery or wordmark: the border alone.
pub(crate) fn border_specimen(print: Print, meta: &TableMeta, look: Look) -> Image {
    let mut p = Plate::new(print.inks(meta), ColorType::Rgb).with(look);
    let light = p.pal.light;
    p.rect(light, 0, 0, 512, 384);
    border(&mut p, look);
    p.img
}

/// Scale a rectangular impression of the plate. Coordinates are design
/// constants; destination clips against the generated surface bounds.
fn stamp(img: &mut Image, plate: &Image, region: [i64; 4], dest: [i64; 4], opacity: u8) {
    let d = i64::from(plate.width / 512);
    let [sx, sy, sw, sh] = region.map(|v| v * d);
    let [dx, dy, dw, dh] = dest;
    for y in dy.max(0)..(dy + dh).min(img.height.into()) {
        for x in dx.max(0)..(dx + dw).min(img.width.into()) {
            let u = sx + (x - dx) * sw / dw;
            let v = sy + (y - dy) * sh / dh;
            let off = ((u + v * i64::from(plate.width)) * 3) as usize;
            let rgb = [plate.data[off], plate.data[off + 1], plate.data[off + 2]];
            img.blend(x, y, rgb, opacity);
        }
    }
}

/// [`stamp`] turned a quarter: the region's width runs up the destination
/// (`up`, reading from the bottom) or down it.
fn stamp_turned(img: &mut Image, plate: &Image, region: [i64; 4], dest: [i64; 4], up: bool) {
    let d = i64::from(plate.width / 512);
    let [sx, sy, sw, sh] = region.map(|v| v * d);
    let [dx, dy, dw, dh] = dest;
    if dw <= 0 || dh <= 0 {
        return;
    }
    for y in dy.max(0)..(dy + dh).min(img.height.into()) {
        for x in dx.max(0)..(dx + dw).min(img.width.into()) {
            let (along, across) = if up {
                (dh - 1 - (y - dy), x - dx)
            } else {
                (y - dy, dw - 1 - (x - dx))
            };
            let u = sx + along * sw / dh;
            let v = sy + across * sh / dw;
            let off = ((u + v * i64::from(plate.width)) * 3) as usize;
            let rgb = [plate.data[off], plate.data[off + 1], plate.data[off + 2]];
            img.blend(x, y, rgb, 255);
        }
    }
}

impl Print {
    pub(super) fn mark(
        self,
        img: &mut Image,
        meta: &TableMeta,
        title: &str,
        band: [i64; 2],
        density: u32,
        look: Look,
    ) {
        let mut p = Plate::scaled(self.inks(meta), 106, density).with(look);
        p.small = true;
        let border = 2 * i64::from(density);
        let [top, bottom] = band;
        let w = i64::from(img.width);
        // Small lettering reads best light on the dark ground, the
        // showcard's too.
        p.rect(p.pal.dark, 0, 0, 512, 104);
        p.wordmark(self, title);
        let h = bottom - top;
        if matches!(self, Self::Historical(Era::Ocean)) {
            // The centre of the submerged playfield remains visible between
            // the funnel walls, even at a shallow playing angle.
            let x = w * 128 / 512;
            let width = w * 236 / 512;
            let y = i64::from(img.height) * 465 / 1070;
            let h = width * 100 / 512;
            stamp(img, &p.img, [0, 6, 512, 100], [x, y, width, h], 255);
            for r in [y, y + h - border] {
                img.fill_rect(x, r, x + width, r + border, p.pal.key, 255);
            }
            return;
        }
        // Register ribbons on each plate's 514 × 1070 mm grid. Keep
        // Penny Fair between the final pegs and the scoring guides,
        // and Solar Relay between the two outside posts.
        let ribbon = |row, margin, height| {
            let left = w * margin / 514;
            let right = w * (470 - margin) / 514;
            (
                i64::from(img.height) * row / 1070,
                left,
                right,
                right - left,
                height,
            )
        };
        let (top, left, right, width, height) = match self {
            Self::Historical(Era::Fair) => ribbon(580, 107, h * 3 / 5),
            Self::Historical(Era::Garden) => ribbon(234, 85, h * 3 / 4),
            Self::Historical(Era::Solar) => ribbon(385, 85, h * 3 / 4),
            Self::Historical(Era::Post) => ribbon(737, 85, h * 3 / 4),
            _ => (top, w / 12, w * 53 / 60, w * 4 / 5, h),
        };
        stamp(
            img,
            &p.img,
            [0, 6, 512, 100],
            [left, top, width, height],
            255,
        );
        for y in [top, top + height - border] {
            img.fill_rect(left, y, right, y + border, p.pal.key, 255);
        }
    }

    pub(super) fn side(
        self,
        img: &mut Image,
        meta: &TableMeta,
        title: &str,
        left: bool,
        look: Look,
    ) {
        let mut p = Plate::new(self.inks(meta), ColorType::Rgb).with(look);
        p.scenery(self);
        let w = i64::from(img.width);
        let h = i64::from(img.height);
        let half = w / 2;
        let x = if left { 0 } else { half };
        let text_x = half - x;
        let Palette {
            key,
            spot,
            light,
            dark,
            ..
        } = p.pal;
        // Mirror the layout of the panels, keeping lettering left-to-right.
        stamp(img, &p.img, [0, 94, 512, 290], [x, 0, half, h], 255);
        let y = h * 54 / 100;
        for (i, ink) in [(0, key), (4, light), (8, spot), (12, key)] {
            for sign in [-1, 1] {
                let y0 = y + sign * h * (24 + i) / 100;
                img.line(text_x, y0, text_x + half, y0 - h / 7, 7, ink, 220);
            }
        }
        let band = look.house().map_or(dark, |house| title_band(&p, house));
        p.rect(band, 0, 0, 512, 105);
        p.wordmark(self, title);
        stamp(
            img,
            &p.img,
            [0, 0, 512, 104],
            [text_x, y - h / 6, half, h / 3],
            255,
        );
    }
}

/// The ground behind a cabinet wordmark: the dark ink, except for the
/// showcard hand, whose red letters need the light paper behind them.
fn title_band(p: &Plate, house: Hand) -> Ink {
    if house == Hand::Tuscan {
        p.pal.light
    } else {
        p.pal.dark
    }
}

impl Print {
    /// The cabinet front of a table with a house style: a crop of the
    /// scenery, the house ornament bands and the wordmark.
    pub(super) fn front(
        self,
        img: &mut Image,
        meta: &TableMeta,
        title: &str,
        look: Look,
        door: [i64; 4],
    ) {
        let Some(house) = look.house() else {
            return;
        };
        let mut p = Plate::new(self.inks(meta), ColorType::Rgb).with(look);
        p.scenery(self);
        let (w, h) = (i64::from(img.width), i64::from(img.height));
        stamp(img, &p.img, [0, 120, 512, 264], [0, 0, w, h], 255);
        img.fill_rect(0, 0, w, h, p.pal.dark, 96);
        let inks = p.inks();
        let band = title_band(&p, house);
        p.rect(band, 0, 0, 512, 105);
        p.wordmark(self, title);
        let [dx0, dy0, dx1, dy1] = door;
        if dx0 >= w * 15 / 100 && w - dx1 >= w * 15 / 100 && dy1 > dy0 {
            // The coin door covers the middle: ornaments above and below
            // it and the wordmark up the left flank and down the right.
            let top = (dy0 - h / 100).max(0);
            if top >= h * 5 / 100 {
                super::look::trim::ornament(img, house, inks, top / 6, top - top / 6);
            }
            let bottom = (dy1 + h / 100).min(h);
            if h - bottom >= h * 4 / 100 {
                let pad = (h - bottom) / 6;
                super::look::trim::ornament(img, house, inks, bottom + pad, h - pad);
            }
            for (x0, x1, up) in [(0, dx0, true), (dx1, w, false)] {
                let fw = x1 - x0;
                let len = (h * 92 / 100).min(fw * 512 * 80 / (104 * 100));
                let thick = len * 104 / 512;
                let dest = [x0 + (fw - thick) / 2, (h - len) / 2, thick, len];
                img.fill_rect(
                    dest[0] - 2,
                    dest[1] - 2,
                    dest[0] + thick + 2,
                    dest[1] + len + 2,
                    band,
                    255,
                );
                stamp_turned(img, &p.img, [0, 0, 512, 104], dest, up);
            }
            return;
        }
        for (a, b) in [(6, 13), (87, 94)] {
            super::look::trim::ornament(img, house, inks, h * a / 100, h * b / 100);
        }
        let bw = w * 92 / 100;
        let bh = bw * 104 / 512;
        stamp(
            img,
            &p.img,
            [0, 0, 512, 104],
            [(w - bw) / 2, h * 50 / 100 - bh / 2, bw, bh],
            255,
        );
    }

    /// A backbox side of a table with a house style: a tall slice of the
    /// scenery, ornament bands and the wordmark near the top.
    pub(super) fn backbox(
        self,
        img: &mut Image,
        meta: &TableMeta,
        title: &str,
        left: bool,
        look: Look,
    ) {
        let Some(house) = look.house() else {
            return;
        };
        let mut p = Plate::new(self.inks(meta), ColorType::Rgb).with(look);
        p.scenery(self);
        let (w, h) = (i64::from(img.width), i64::from(img.height));
        // The slice nearer the machine's front faces the player.
        let sx = if left { 300 } else { 80 };
        stamp(img, &p.img, [sx, 0, 132, 384], [0, 0, w, h], 255);
        img.fill_rect(0, 0, w, h, p.pal.dark, 70);
        let inks = p.inks();
        for (a, b) in [(4, 7), (36, 38), (93, 96)] {
            super::look::trim::ornament(img, house, inks, h * a / 100, h * b / 100);
        }
        let band = title_band(&p, house);
        p.rect(band, 0, 0, 512, 105);
        p.wordmark(self, title);
        let bw = w * 94 / 100;
        let bh = bw * 104 / 512;
        img.fill_rect(0, h * 9 / 100, w, h * 9 / 100 + bh + 4, band, 255);
        stamp(
            img,
            &p.img,
            [0, 0, 512, 104],
            [(w - bw) / 2, h * 9 / 100 + 2, bw, bh],
            255,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art::playfield_from_layout;
    use pin_core::{LayoutManifest, TableManifest};

    #[test]
    fn illuminated_type_registers_on_all_posters() {
        let meta = TableMeta {
            title: "Custom".into(),
            palette: vec![[17, 71, 22], [247, 230, 100]],
            seed: 5,
        };
        for (style, name) in [
            (Print::Race, "Apex Circuit"),
            (Print::Flight, "Sky Deck"),
            (Print::Lab, "Feature Lab"),
            (Print::Lab, &"A long custom title · ".repeat(40)[..]),
        ] {
            let mask = translite(style, &meta, name, ColorType::Gray, Look::LEGACY);
            let layer = translite(style, &meta, name, ColorType::Rgba, Look::LEGACY);
            let mut total = 0;
            for (i, (&light, pixel)) in mask.data.iter().zip(layer.data.chunks_exact(4)).enumerate()
            {
                assert!(matches!(light, 0 | 255));
                if light == 255 {
                    assert_eq!(pixel, [255; 4]);
                    assert!(i < 512 * 104);
                    total += 1;
                }
            }
            assert!(total > 100);
            let poster = translite(style, &meta, name, ColorType::Rgb, Look::LEGACY);
            assert_eq!(
                poster.to_png().unwrap(),
                translite(style, &meta, name, ColorType::Rgb, Look::LEGACY)
                    .to_png()
                    .unwrap()
            );
            let mut changed = meta.clone();
            changed.palette[0] = [177, 8, 25];
            assert_ne!(
                poster.data,
                translite(style, &changed, name, ColorType::Rgb, Look::LEGACY).data
            );
        }
    }

    #[test]
    fn era_titles_leave_lamp_surrounds_and_captions_clear() {
        macro_rules! board {
            ($era:ident, $id:literal) => {
                (
                    Era::$era,
                    include_str!(concat!(
                        "../../../../../tables/generations/",
                        $id,
                        "/layout.toml"
                    )),
                )
            };
        }
        for (era, source) in [
            board!(Fair, "penny_fair"),
            board!(Garden, "bell_garden"),
            board!(Solar, "solar_relay"),
            board!(Post, "night_post"),
        ] {
            let layout = LayoutManifest::from_toml_str(source).unwrap();
            let band = crate::art::title_band_mm(&layout);
            let mut mask = Image::new(514, 1070, ColorType::Rgb);
            let meta = TableMeta {
                title: "Title".into(),
                palette: vec![],
                seed: 0,
            };
            Print::Historical(era).mark(
                &mut mask,
                &meta,
                &meta.title,
                [(1070. - band[3]) as i64, (1070. - band[1]) as i64],
                1,
                Look::LEGACY,
            );
            assert!(mask.data.iter().any(|&v| v != 0));
            for lamp in layout.inserts {
                // The plates are printed at one pixel per mm. Reserve the
                // bezel above and the label below each circular insert.
                let row = 1070 - lamp.position[1] as usize;
                let area = &mask.data[(row - 22) * 514 * 3..(row + 38) * 514 * 3];
                assert!(area.iter().all(|&v| v == 0), "title obscures {}", lamp.lamp);
            }
        }
    }

    #[test]
    fn labels_and_layout_visible_on_illustrated_boards() {
        macro_rules! pair {
            ($name:literal) => {
                (
                    include_str!(concat!("../../../../../tables/", $name, "/table.toml")),
                    include_str!(concat!("../../../../../tables/", $name, "/layout.toml")),
                )
            };
        }
        for (table, layout) in [
            pair!("apex_circuit"),
            pair!("sky_deck"),
            pair!("feature_lab"),
        ] {
            let table = TableManifest::from_toml_str(table).unwrap();
            let mut layout = LayoutManifest::from_toml_str(layout).unwrap();
            let theme = table.effective_theme();
            let meta = TableMeta {
                title: theme.title,
                palette: theme.palette,
                seed: 0,
            };
            let a = playfield_from_layout(&meta, &layout, &table);
            assert_eq!(
                a.to_png().unwrap(),
                playfield_from_layout(&meta, &layout, &table)
                    .to_png()
                    .unwrap()
            );
            for band in a.data.chunks(a.data.len().div_ceil(3)) {
                let n = band
                    .chunks_exact(3)
                    .filter(|c| c.iter().any(|&k| k > 128))
                    .count();
                assert!(n > band.len() / 100);
            }
            layout.inserts[0].lamp = "first".into();
            let b = playfield_from_layout(&meta, &layout, &table);
            layout.inserts[0].lamp = "other".into();
            let c = playfield_from_layout(&meta, &layout, &table);
            assert!(b.data.iter().zip(&c.data).filter(|(x, y)| x != y).count() > 50);
        }
    }
}

#[cfg(test)]
mod print_tests {
    use super::*;
    #[test]
    fn span_strokes_preserve_the_square_nib_at_cuts_and_endcaps() {
        for width in [1, 2, 5, 16] {
            for a in [(5, 6), (19, 27), (-1, -3)] {
                for b in [(9, 17), (0, 22), (3, -2), (22, 19), a] {
                    let mut actual = Image::new(20, 24, ColorType::Rgb);
                    let mut reference = Image::new(20, 24, ColorType::Rgb);
                    reference.line(a.0, a.1, b.0, b.1, width, WHITE, 255);
                    stroke(&mut actual, a, b, width, WHITE);
                    assert!(actual == reference, "{a:?} {b:?} {width}");
                }
            }
        }
    }

    #[test]
    fn req_vis_003_captions_use_smooth_angled_strokes() {
        let mut img = Image::new(120, 64, ColorType::Rgb);
        assert!(caption(&mut img, "A V", [0, 0], 6, WHITE, BLACK));
        assert!(img.data.chunks_exact(3).filter(|p| *p == WHITE).count() > 140);
        assert!(!caption(&mut img, ".!?", [0, 0], 6, WHITE, BLACK));
    }
}
