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
        let mid = width * 0.5;
        // Rake towards the player, leaving the full loop open below.
        let center = top - 20.;
        let on_sign = |x: f32, h: f32, d: f32| [x, 1052. + h * 0.68 - d, center + h];
        for (x, w, h, d, c) in [
            (mid, width - 16., 18., 0., BLACK),
            (mid, width - 22., 16., 0.45, PAINT),
            (mid, width - 30., 13., 0.9, BLACK),
        ] {
            self.face(
                c,
                &[
                    on_sign(x - w * 0.5, -h, d),
                    on_sign(x + w * 0.5, -h, d),
                    on_sign(x + w * 0.5, h, d),
                    on_sign(x - w * 0.5, h, d),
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
            *n = normalize([0., -1., 0.68]);
        }
        for h in [-18., 18.] {
            self.rod(STEEL, 1.6, on_sign(8., h, 0.), on_sign(width - 8., h, 0.));
        }
        for (x, sign) in [(3., 1.), (width - 3., -1.)] {
            for k in 0..5 {
                let a = x + sign * (31. + k as f32 * 20.);
                let p = |u: f32, h: f32| on_sign(a + sign * (u + h * 0.6), h, 1.4);
                self.face(
                    if k % 2 == 0 { AMBER } else { PAINT },
                    &[p(0., -9.), p(11., -9.), p(11., 9.), p(0., 9.)],
                );
            }
            // Rail-mounted diffuser strips and brushed retaining channel.
            self.block(BLACK, [x, 648., 37.], [5., 800., 11.]);
            self.block(STEEL, [x - sign * 1.8, 648., 48.], [1.4, 800., 1.8]);
            self.block(PAINT, [x + sign * 1.8, 648., 46.], [1.4, 800., 3.]);
            for i in 0..7 {
                let y = 305. + i as f32 * 110.;
                self.block(AMBER, [x, y, 48.], [3.3, 72., 2.]);
                self.block(STEEL, [x, y - 40., 48.], [5., 6., 3.]);
            }
        }
        gi
    }
}
