//! Illuminated rail trim and a raked marquee. The warm diffuser material
//! is modulated by an actual GI output, with no extra point lights.
use super::*;

impl Kit {
    pub(super) fn rails(&mut self, model: Model) -> &'static str {
        let (width, top, title, gi) = match model {
            Model::Circuit => (514., 88., "APEX CIRCUIT", "gi_top_left"),
            Model::Deck => (514., 120., "SKY DECK", "gi_bow"),
            Model::Lab => (584., 110., "FEATURE LAB", "gi_orbit"),
        };
        // The diagonal shooter return and the orbit rise all the way to
        // the glass on Circuit and Lab. A rectangular strip across the
        // cabinet would pass through both walls. Taper the two ends of
        // the plate to follow those shoulders as it rakes upfield.
        let ends = |h: f32| match model {
            Model::Deck => [8., width - 8.],
            _ => [142.5 + h * 1.75, width - 94. - h * 0.68],
        };
        let (mid, count, start_stripe, stride, stripe) = match model {
            Model::Circuit => (280., 2, 161., 11., 6.),
            Model::Lab => (315., 4, 161., 15., 9.),
            Model::Deck => (257., 5, 34., 20., 11.),
        };
        // The upper deck's rear rail runs to y = 1040 at z = 100.
        // Stand its marquee behind that rail, with both edge rods
        // inside the rear wall (1070) and below the glass (122).
        let (back, center, rake) = if model == Model::Deck {
            (1058.5, top - 18.5, 0.46)
        } else {
            (1052., top - 20., 0.68)
        };
        let on_sign = |x: f32, h: f32, d: f32| [x, back + h * rake - d, center + h];
        for (inset, h, d, c) in [
            (0., 18., 0., BLACK),
            (3., 16., 0.45, PAINT),
            (7., 13., 0.9, BLACK),
        ] {
            let [a, b] = ends(-h);
            let [c1, d1] = ends(h);
            self.face(
                c,
                &[
                    on_sign(a + inset, -h, d),
                    on_sign(b - inset, -h, d),
                    on_sign(d1 - inset, h, d),
                    on_sign(c1 + inset, h, d),
                ],
            );
        }
        let start = self.parts[AMBER].positions.len();
        self.caption(mid, 0., 200., title, AMBER);
        let m = &mut self.parts[AMBER];
        for (p, n) in m.positions[start..]
            .iter_mut()
            .zip(m.normals[start..].iter_mut())
        {
            *p = on_sign(p[0] * 1000., p[1] * 1000., 1.35).map(|v| v * 0.001);
            *n = normalize([0., -1., rake]);
        }
        for h in [-18., 18.] {
            let [left, right] = ends(h);
            self.rod(STEEL, 1.6, on_sign(left, h, 0.), on_sign(right, h, 0.));
        }
        for (side, sign) in [(0, 1.), (1, -1.)] {
            let edge = |h| on_sign(ends(h)[side], h, 0.);
            self.rod(STEEL, 1.6, edge(-18.), edge(18.));
            for k in 0..count {
                let a = mid + sign * (start_stripe - mid + k as f32 * stride);
                let p = |u: f32, h: f32| on_sign(a + sign * (u + h * 0.6), h, 1.4);
                self.face(
                    if k % 2 == 0 { AMBER } else { PAINT },
                    &[p(0., -9.), p(stripe, -9.), p(stripe, 9.), p(0., 9.)],
                );
            }
            // Rail-mounted diffuser strips and brushed retaining channel.
            let x = [3., width - 3.][side];
            let (end, strips) = match (model, side) {
                (Model::Deck, _) => (1048., 7),
                (_, 0) => (780., 5),
                _ => (960., 6),
            };
            let len = end - 248.;
            let center = 248. + len * 0.5;
            // Recess the dark bed inside the two lips. Coincident top,
            // side and end faces shimmered as the depth precision changed.
            self.block(BLACK, [x, center, 37.], [4.5, len, 12.]);
            for (offset, finish) in [(-1.8, STEEL), (1.8, PAINT)] {
                self.block(
                    finish,
                    [x + sign * offset, center, 47.2],
                    [1.4, len - 0.8, 2.6],
                );
            }
            for i in 0..strips {
                let y = 248. + (i as f32 + 0.5) * len / strips as f32;
                self.block(AMBER, [x, y, 47.4], [3.3, 72., 2.8]);
                self.ink(STEEL, x, y - 40., 50., 5., 6.);
            }
        }
        gi
    }
}
