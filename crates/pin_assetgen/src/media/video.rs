//! Original animated display artwork. Coordinates are actual display
//! pixels on the dot panels. The LCD uses 3D projection with a banked
//! airframe, rolling runway markings and parallax city lights.

use super::Show;
use crate::art::{ColorType, Image};
use std::io;

type Color = [u8; 3];

pub(super) fn render(show: Show, name: &str) -> io::Result<Vec<u8>> {
    let lcd = matches!(show, Show::Flight | Show::Dive);
    let (w, h, fps) = if lcd {
        (320u32, 180u32, 15u32)
    } else {
        (128, 32, 16)
    };
    let count = fps
        * match name {
            "intro" => 4,
            "mode" => 3,
            _ => 1,
        };
    let mut bytes = b"KPV1".to_vec();
    for n in [w, h, fps, 1, count] {
        bytes.extend(n.to_le_bytes());
    }
    for frame in 0..count {
        let mut image = Image::new(w, h, if lcd { ColorType::Rgb } else { ColorType::Gray });
        let phase = frame as f32 / count as f32;
        match show {
            Show::Dive => dive(&mut image, name, phase),
            Show::Flight => flight(&mut image, name, phase),
            Show::Circuit => race(&mut image, name, phase),
            Show::Lab => robot(&mut image, name, phase),
            _ => return Err(io::Error::other("hardware has no video panel")),
        }
        let png = image
            .to_png()
            .ok_or_else(|| io::Error::other("empty media frame"))?;
        bytes.extend((png.len() as u32).to_le_bytes());
        bytes.extend(png);
    }
    Ok(bytes)
}

fn line(img: &mut Image, a: (i64, i64), b: (i64, i64), color: Color) {
    img.line(a.0, a.1, b.0, b.1, 1, color, 255);
}

fn fill(img: &mut Image, a: (i64, i64), b: (i64, i64), color: Color) {
    let width = i64::from(img.width);
    let channels = if img.color == ColorType::Gray { 1 } else { 3 };
    let left = a.0.clamp(0, width);
    let right = (b.0 + 1).clamp(left, width);
    for y in a.1.max(0)..(b.1 + 1).min(i64::from(img.height)) {
        let start = (y * width + left) as usize * channels;
        let end = (y * width + right) as usize * channels;
        if channels == 1 {
            img.data[start..end].fill(color[0]);
        } else {
            for pixel in img.data[start..end].chunks_exact_mut(3) {
                pixel.copy_from_slice(&color);
            }
        }
    }
}

fn triangle(img: &mut Image, mut p: [(i64, i64); 3], color: Color) {
    p.sort_unstable_by_key(|v| v.1);
    let [a, b, c] = p;
    let edge =
        |u: (i64, i64), v: (i64, i64), y: i64| u.0 + (v.0 - u.0) * (y - u.1) / (v.1 - u.1).max(1);
    for y in a.1.max(0)..=c.1.min(i64::from(img.height) - 1) {
        let x = edge(a, c, y);
        let z = if y < b.1 {
            edge(a, b, y)
        } else {
            edge(b, c, y)
        };
        fill(img, (x.min(z), y), (x.max(z), y), color);
    }
}

fn sin(turn: f32) -> f32 {
    libm::sinf(turn * std::f32::consts::TAU)
}

fn flight(img: &mut Image, name: &str, t: f32) {
    let night = name == "mode";
    let travel = if night { 8. } else { 4. };
    let bank = sin(t);
    let x0 = 124 + (bank * 14.) as i64;
    let horizon = 98 + (sin(t * 2.) * 2.) as i64;
    let gold = [255, 190, 81];
    let ice = [93, 242, 255];
    let navy = [5, 11, 36];
    let neon = if night { [240, 84, 229] } else { ice };
    for y in 0..180 {
        let k = y.min(horizon) as u8;
        let col = if y > horizon {
            navy
        } else if night {
            [10 + k / 3, 10 + k / 8, 38 + k / 2]
        } else {
            [6 + k / 3, 15 + k / 2, 46 + k]
        };
        fill(img, (0, y), (319, y), col);
    }
    for i in 0..86 {
        let x = (i * 157 + 29) % 320;
        let y = (i * i * 17 + 5 * i) % 82;
        img.blend(x, y, ice, 75 + ((i * 7 + (t * 96.) as i64) % 96) as u8);
    }
    // The rising disc, a bank of clouds, then the silhouetted city.
    let sun = if night { [176, 156, 255] } else { gold };
    img.circle(63, 86, 31, 0, sun, 225);
    for y in (78..109).step_by(5) {
        line(img, (30, y), (97, y), [39, 38, 86]);
    }
    for row in 0..2 {
        for i in 0..30 {
            let x = i * 12 - 12 + (bank * (3 + row * 5) as f32) as i64;
            let top = horizon - (i * i * 7 + i * 3 + row * 11) % 29 - 3;
            let c = if row == 0 {
                [50, 51, 111]
            } else {
                [17, 23, 66]
            };
            fill(img, (x, top), (x + 11, horizon + 2), c);
            line(img, (x, top), (x + 8, top), [108, 109, 169]);
            for j in (top + 2..horizon).step_by(4) {
                for k in [2, 5, 8] {
                    if (j + k * i) % 7 < 3 {
                        img.blend(x + k, j, if i % 5 == 0 { gold } else { ice }, 159);
                    }
                }
            }
        }
    }
    // Perspective runway. Repeating stripes and lights move forward
    // at constant world speed, accelerating only in screen space.
    triangle(
        img,
        [(x0, horizon - 2), (-30, 180), (282, 180)],
        [18, 31, 68],
    );
    for side in [-1, 1] {
        for k in [36, 72, 133, 243] {
            line(
                img,
                (x0 + side * 4, horizon),
                (x0 + side * k, 180),
                [51, 72, 128],
            );
        }
        for i in 0..18 {
            let z = (i as f32 - travel * t).rem_euclid(18.);
            let perspective = 1. / (1. + z * 0.34);
            let x = x0 + side * (156. * perspective) as i64;
            let y = horizon + (84. * perspective) as i64;
            img.circle(
                x,
                y,
                (2.8 * perspective) as i64,
                0,
                if i % 2 == 0 { neon } else { gold },
                255,
            );
            if side == 1 && i % 2 == 0 {
                let d = (2.6 * perspective) as i64;
                fill(
                    img,
                    (x0 - d, y),
                    (x0 + d, y + (11. * perspective * perspective) as i64),
                    [143, 170, 218],
                );
            }
        }
    }

    // A jet viewed from a trailing camera. Roll each vertex in the
    // transverse plane, then project the long axis away from the lens.
    let roll = bank * 0.39;
    let (s, c) = (libm::sinf(roll), libm::cosf(roll));
    let center = 99. + bank * 34.;
    let dy = 95. + sin(2. * t) * 6.;
    let project = |x: f32, y: f32, z: f32| {
        let f = 180. / (180. + z);
        (
            (center + (x * c - y * s) * f) as i64,
            (dy + (x * s + y * c - z * 0.51) * f) as i64,
        )
    };
    let hull = [185, 210, 241];
    let shade = [72, 107, 170];
    let white = [243, 253, 255];
    let nose = project(0., -6., 90.);
    for side in [-1., 1.] {
        let wing = project(78. * side, 0., -3.);
        let wing_back = project(60. * side, 0., -12.);
        let root = project(8. * side, 0., 47.);
        let tail = project(11. * side, 2., -16.);
        triangle(img, [root, wing, tail], hull);
        triangle(img, [wing, wing_back, tail], shade);
        line(img, root, wing, white);
        line(img, project(18. * side, 0., 15.), wing_back, [240, 105, 67]);
        img.circle(
            wing.0,
            wing.1,
            2,
            0,
            if side > 0. { ice } else { [255, 88, 111] },
            255,
        );
        let fin = project(20. * side, -26., -2.);
        triangle(img, [project(7. * side, 0., 18.), fin, tail], shade);
        line(img, fin, tail, neon);
        triangle(
            img,
            [tail, nose, project(0., -12., -6.)],
            if side > 0. { hull } else { white },
        );
        triangle(
            img,
            [tail, project(0., -12., -6.), project(0., 5., -20.)],
            shade,
        );
        let (x, y) = project(6. * side, 1., -18.);
        let length = if night { 45 } else { 23 } + (sin(7. * t) * 3.) as i64;
        triangle(img, [(x - 4, y), (x + 4, y), (x, y + length)], neon);
        img.circle(x, y, 6, 0, navy, 255);
        img.circle(x, y, 4, 0, if night { ice } else { gold }, 255);
        img.circle(x, y, 2, 0, white, 255);
    }
    triangle(
        img,
        [
            project(-5., -10., 26.),
            project(5., -10., 26.),
            project(0., -14., 60.),
        ],
        [19, 57, 115],
    );
    // Dark instrument panel for the live title/score and mode objective.
    for y in 0..180 {
        let split = 174 + (180 - y) / 8;
        fill(img, (split, y), (319, y), navy);
        img.blend(split, y, neon, 224);
    }
    for i in 0..12 {
        let x = 206 + i * 8;
        line(
            img,
            (x, 19),
            (x + 3, 13),
            if i < (6. + 5. * bank) as i64 {
                neon
            } else {
                shade
            },
        );
    }
    line(img, (194, 156), (309, 156), shade);
    line(img, (194, 156), (194 + (114. * t) as i64, 156), neon);
}

fn race(img: &mut Image, name: &str, t: f32) {
    let apex = 20 + (sin(t) * 7.) as i64;
    let n = (t * 64.) as i64;
    for y in 0..32 {
        for x in 0..128 {
            let flag = ((x + y / 2 + n / 2) / 5 + y / 5) % 2 == 0;
            if flag && (x > 108 || !(4..=27).contains(&y)) {
                img.blend(x, y, [if x > 115 { 99 } else { 50 }; 3], 255);
            }
        }
    }
    for side in [-1, 1] {
        for i in 0..9 {
            let k = (i * 8 + n) % 72;
            let d = k * k / 210;
            let p = apex + side * (1 + d);
            line(
                img,
                (p, 8 + d),
                (p + side * (1 + d / 3), 9 + d + d / 3),
                [143; 3],
            );
        }
    }
    let x = 21 + (sin(t * 2.) * 4.) as i64;
    let y = 18 + (sin(t * 3.) * 1.4) as i64;
    // GT tail, slatted rear glass, rotating brake rotors and diffuser.
    fill(img, (x - 11, y - 3), (x + 11, y + 5), [222; 3]);
    fill(img, (x - 8, y - 7), (x + 8, y - 3), [172; 3]);
    fill(img, (x - 6, y - 6), (x + 6, y - 4), [20; 3]);
    for side in [-1, 1] {
        let u = x + side * 10;
        fill(img, (u - 2, y + 1), (u + 2, y + 7), [24; 3]);
        line(img, (u + side * 2, y + 1), (u + side * 2, y + 6), [200; 3]);
        line(img, (u, y - 4), (u, y - 9), [129; 3]);
        fill(
            img,
            (u - 2, y - 1),
            (u + 2, y + 1),
            [if n % 9 < 6 { 255 } else { 70 }; 3],
        );
        let fire = x + side * 5;
        line(
            img,
            (fire, y + 5),
            (fire, y + 6 + (n * side).rem_euclid(5)),
            [255; 3],
        );
    }
    line(img, (x - 13, y - 9), (x + 13, y - 9), [255; 3]);
    fill(img, (x - 7, y - 1), (x + 7, y + 3), [10; 3]);
    line(img, (x - 4, y + 1), (x + 4, y + 1), [125; 3]);
    for i in 0..5 {
        let on = name != "intro" || t * 7. > i as f32;
        img.circle(8 + i * 6, 3, 2, 0, [if on { 255 } else { 48 }; 3], 255);
    }
}

fn robot(img: &mut Image, name: &str, t: f32) {
    let x = 20;
    let y = 16 + (2. * sin(t * 2.)) as i64;
    for i in 0..3 {
        img.circle(x, y, ((t * 24.) as i64 + i * 8) % 24, 1, [65; 3], 255);
    }
    line(img, (x, 1), (x, y - 5), [170; 3]);
    img.circle(x, y - 11, 2, 0, [255; 3], 255);
    fill(img, (x - 13, y - 4), (x + 13, y + 4), [132; 3]);
    fill(img, (x - 10, y - 7), (x + 10, y + 7), [224; 3]);
    fill(img, (x - 8, y - 5), (x + 8, y + 3), [8; 3]);
    for side in [-1, 1] {
        let u = x + side * 4 + (sin(t) * 2.) as i64;
        let blink = if (0.4..0.46).contains(&t) { 0 } else { 2 };
        fill(
            img,
            (u - 1, y - 1 - blink),
            (u + 1, y - 1 + blink),
            [255; 3],
        );
        line(
            img,
            (x + side * 7, y + 9),
            (x + side * 14, y + 14),
            [200; 3],
        );
    }
    for i in -2..=2 {
        img.blend(x + i * 2, y + 5, [30; 3], 255);
    }
    for u in 41..128 {
        let k = if name == "mode" { 6. } else { 3. };
        let z = sin(t * k + u as f32 / 19.);
        img.blend(u, 3 + (z * 1.7) as i64, [106; 3], 255);
        img.blend(u, 29 - (z * 1.7) as i64, [106; 3], 255);
    }
}

// Searchlight traversing a parallax reef. The sonar beam and fish wrap on
// exact periods, so the persistent score glass has a seamless orbit.
fn dive(img: &mut Image, name: &str, t: f32) {
    let gold = [255, 202, 94];
    let sea = [45, 232, 219];
    let ink = [5, 15, 43];
    let red = [255, 92, 48];
    let accent = match name {
        "mode" => red,
        "award" => gold,
        _ => sea,
    };
    for y in 0..180 {
        let f = ((180 - y) * 88 / 180) as u8;
        fill(img, (0, y), (187, y), [3, 15 + f, 44 + f]);
    }
    for i in 0..11 {
        let x = i * 21 + (14. * sin(t + i as f32 * 0.02)) as i64;
        triangle(img, [(x, 0), (x + 3, 0), (x - 33, 121)], [5, 64, 93]);
    }
    for i in 0..19 {
        let x = (i * 71 + (230. * t) as i64) % 230 - 20;
        let y = 22 + i * 19 % 108 + (4. * sin(2. * t + i as f32)) as i64;
        triangle(
            img,
            [(x - 9, y - 3), (x + 3, y), (x - 9, y + 3)],
            [4, 30, 60],
        );
        triangle(img, [(x - 5, y), (x, y - 3), (x + 7, y)], [35, 126, 138]);
    }
    let x = 82 + (22. * sin(t)) as i64;
    let y = 88 + (17. * sin(2. * t)) as i64;
    let aim = (y as f32 + 38. * sin(t + 0.21)) as i64;
    triangle(
        img,
        [(x + 28, y), (188, aim - 19), (188, aim + 18)],
        [71, 142, 140],
    );
    for i in 0..26 {
        let u = (t * 2. + i as f32 / 26.).fract();
        let px = x - 35 - (62. * u) as i64;
        let py = y - (75. * u * u) as i64 + i % 6;
        img.circle(px, py, 1 + i % 4, 1, sea, 180);
    }
    for i in 0..3 {
        let r = 15 + ((3. * t + i as f32).rem_euclid(3.) * 26.) as i64;
        img.circle(x + 24, y, r, 1, accent, 130);
    }
    fill(img, (x - 9, y - 27), (x + 4, y - 15), ink);
    fill(img, (x - 5, y - 32), (x - 3, y - 26), gold);
    fill(img, (x - 5, y - 33), (x + 3, y - 31), accent);
    triangle(img, [(x - 43, y - 18), (x - 14, y), (x - 43, y + 18)], ink);
    for (r, c) in [(20, ink), (17, red), (14, gold)] {
        for i in -14..15 {
            img.circle(x + i, y, r, 0, c, 255);
        }
    }
    fill(img, (x - 27, y + 7), (x + 27, y + 12), red);
    for h in [-14, 0, 14] {
        img.circle(x + h, y, 7, 0, ink, 255);
        img.circle(x + h, y, 4, 0, sea, 255);
        img.circle(x + h + 1, y - 2, 2, 0, [255; 3], 255);
    }
    for i in 0..22 {
        let px = (i * 49 - (t * 220.) as i64).rem_euclid(220) - 14;
        let py = 146 + i * 11 % 32;
        triangle(img, [(px - 19, 180), (px, py), (px + 26, 180)], ink);
        line(img, (px - 8, py + 12), (px, py), accent);
    }
    fill(img, (185, 0), (319, 179), ink);
    for x in [4, 182, 188, 316] {
        line(img, (x, 4), (x, 175), accent);
    }
    for y in [4, 175] {
        line(img, (4, y), (182, y), accent);
        line(img, (188, y), (316, y), accent);
    }
}
