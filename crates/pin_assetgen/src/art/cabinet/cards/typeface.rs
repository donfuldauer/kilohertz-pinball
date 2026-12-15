//! Typeset the unmodified Ubuntu Light bundled by epaint_default_fonts.
//! © Canonical Ltd, Ubuntu Font Licence 1.0. Only ink on the page enters
//! the kits. No system font lookup, platform hinting or font subsetting.
use super::{Image, Ink};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{DrawSettings, OutlinePen},
};

pub(super) enum Face {
    Book,
    Bold,
    Display,
    Slanted,
}

type Point = [i64; 2];

#[derive(Default)]
struct Pen {
    edges: Vec<(Point, Point)>,
    start: Point,
    here: Point,
    advance: i64,
}

impl Pen {
    fn point(&self, x: f32, y: f32) -> Point {
        [self.advance + x.round() as i64, -y.round() as i64]
    }

    fn to(&mut self, p: Point) {
        if self.here[1] != p[1] {
            self.edges.push((self.here, p));
        }
        self.here = p;
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.point(x, y);
        self.here = self.start;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.to(self.point(x, y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (a, b, c) = (self.here, self.point(cx, cy), self.point(x, y));
        // Uniform subdivisions in unscaled design units. The largest cap
        // on the sheet is under 90 pixels high.
        for i in 1..=12 {
            let j = 12 - i;
            self.to(std::array::from_fn(|k| {
                (j * j * a[k] + 2 * i * j * b[k] + i * i * c[k]) / 144
            }));
        }
    }

    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        unreachable!("the bundled TrueType face has only quadratic curves")
    }

    fn close(&mut self) {
        self.to(self.start);
    }
}

// x, y are the left edge and cap line. Fit long captions horizontally.
// Centre or align right by supplying the corresponding anchor.
pub(super) enum Align {
    Left,
    Center,
    Right,
}

pub(super) fn line(
    img: &mut Image,
    text: &str,
    [x, y, w, h]: [i64; 4],
    ink: Ink,
    face: Face,
    align: Align,
) -> i64 {
    let font = FontRef::new(epaint_default_fonts::UBUNTU_LIGHT).unwrap();
    let map = font.charmap();
    let outlines = font.outline_glyphs();
    let loc = LocationRef::default();
    let size = Size::unscaled();
    let metrics = font.glyph_metrics(size, loc);
    let mut pen = Pen::default();
    let (pressure, tracking, slant) = match face {
        Face::Book => (1, 10, 0),
        Face::Bold => (2, 32, 0),
        Face::Display => (4, 30, 0),
        Face::Slanted => (4, 36, 22),
    };
    for c in text.chars() {
        let glyph = map.map(c).expect("missing stock label glyph");
        if c != ' ' {
            outlines
                .get(glyph)
                .unwrap()
                .draw(DrawSettings::unhinted(size, loc), &mut pen)
                .unwrap();
        }
        pen.advance += metrics.advance_width(glyph).unwrap() as i64 + tracking;
    }
    let cap = 693;
    let span = (pen.advance * h / cap).min(w - pressure - h * slant / 100);
    let left = x + match align {
        Align::Left => 0,
        Align::Center => (w - span) / 2,
        Align::Right => w - span - pressure,
    };
    // Two samples per axis on a 4x print. Expand the spans at fixed
    // pressure to simulate heavier ink without changing the type file.
    let transform = |[u, v]: Point| {
        [
            2 * left + 2 * (u - v * slant / 100) * span / pen.advance,
            2 * (y + h) + 2 * v * h / cap,
        ]
    };
    // All shipped captions must stay in their own column, including
    // the forward projection of slanted type and the extra press ink.
    #[cfg(test)]
    for (a, b) in &pen.edges {
        for point in [a, b] {
            let [u, v] = transform(*point);
            assert!(
                u >= 2 * (x - 1) && u + 2 * pressure <= 2 * (x + w + 1),
                "{text}: ink x={} outside {x}..{}",
                u / 2,
                x + w
            );
            assert!(
                (48..=750).contains(&v)
                    && u > 48
                    && u + 2 * pressure < 2 * i64::from(img.width) - 48,
                "{text}: ink on frame"
            );
        }
    }
    let mut rows = vec![Vec::new(); (h * 4) as usize];
    let top = y - h / 2;
    for (a, b) in pen.edges {
        let [u, v] = transform(a);
        let [r, s] = transform(b);
        for scan in v.min(s)..v.max(s) {
            if let Some(row) = rows.get_mut((scan - 2 * top) as usize) {
                row.push(u + (r - u) * (2 * (scan - v) + 1) / (2 * (s - v)));
            }
        }
    }
    let mut mask = vec![0u8; img.width as usize * 2];
    for (j, pair) in rows.chunks_mut(2).enumerate() {
        mask.fill(0);
        for row in pair {
            row.sort_unstable();
            let mut end = 0;
            for edge in row.chunks_exact(2) {
                let start = edge[0].max(end);
                end = edge[1] + 2 * pressure;
                for sample in &mut mask[start as usize..end as usize] {
                    *sample += 1;
                }
            }
        }
        let sy = top + j as i64;
        for (i, coverage) in mask.chunks_exact(2).enumerate() {
            let n = coverage[0] + coverage[1];
            if n > 0 {
                img.blend(i as i64, sy, ink, (n as u16 * 255 / 4) as u8);
                if pressure > 1 {
                    img.blend(i as i64, sy + 1, ink, n * 48);
                }
            }
        }
    }
    span
}
