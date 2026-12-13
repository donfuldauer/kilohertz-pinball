//! Small matrix type on the two physical instruction cards.
//! Three-bit rows, most significant bit at left.
use super::Kit;
impl Kit {
    pub(super) fn caption(&mut self, x: f32, y: f32, w: f32, text: &str, ink: usize) {
        let n = (text.len() * 4 - 1) as f32;
        let step = (w / n).min(4.);
        for (i, glyph) in text.bytes().enumerate() {
            let rows = match glyph {
                b'A' => [2, 5, 7, 5, 5],
                b'B' => [6, 5, 6, 5, 6],
                b'C' => [3, 4, 4, 4, 3],
                b'D' => [6, 5, 5, 5, 6],
                b'F' => [7, 4, 6, 4, 4],
                b'U' => [5, 5, 5, 5, 7],
                b'X' => [5, 5, 2, 5, 5],
                b'E' => [7, 4, 6, 4, 7],
                b'I' => [7, 2, 2, 2, 7],
                b'K' => [5, 5, 6, 5, 5],
                b'L' => [4, 4, 4, 4, 7],
                b'M' => [5, 7, 7, 5, 5],
                b'N' => [5, 7, 7, 7, 5],
                b'O' => [7, 5, 5, 5, 7],
                b'P' => [7, 5, 7, 4, 4],
                b'R' => [6, 5, 6, 5, 5],
                b'S' => [7, 4, 7, 1, 7],
                b'T' => [7, 2, 2, 2, 2],
                b'Y' => [5, 5, 2, 2, 2],
                b'2' => [7, 1, 7, 4, 7],
                b'5' => [7, 4, 7, 1, 7],
                b' ' => continue,
                _ => unreachable!("card text is fixed"),
            };
            for (j, row) in rows.iter().enumerate() {
                for k in 0..3 {
                    if row & (4 >> k) == 0 {
                        continue;
                    }
                    let u = x + ((i * 4 + k) as f32 - n * 0.5) * step;
                    let v = y + (1.5 - j as f32) * 4.;
                    self.face(
                        ink,
                        &[
                            [u, v, 42.7],
                            [u + step, v, 42.7],
                            [u + step, v + 4., 42.7],
                            [u, v + 4., 42.7],
                        ],
                    );
                }
            }
        }
    }
}
