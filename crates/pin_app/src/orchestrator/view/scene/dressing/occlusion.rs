//! Soft occlusion from fixed fittings only. Baked into the renderer's copy
//! of the printed wood once, before mip generation. Moving assemblies and
//! light-dependent shadows remain entirely in the dynamic lighting pass.
use super::super::ImageData;
use super::{IDENTITY, TableManifest, VisualMesh};

struct Mask {
    width: usize,
    pixels: Vec<u8>,
    stamps: usize,
}

impl Mask {
    // All measurements in mm; generated reference art is 1 px/mm.
    // Composite by maximum so corners and tessellation never darken twice.
    fn line(&mut self, a: [f32; 2], b: [f32; 2], radius: f32, strength: f32) {
        let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
        let count = (4. * dx.hypot(dy) / radius).ceil() as usize;
        if count > 1024 || self.stamps < count + 1 {
            return;
        }
        self.stamps -= count + 1;
        for step in 0..=count {
            let t = step as f32 / count.max(1) as f32;
            let x = a[0] + dx * t;
            let y = 1070. - (a[1] + dy * t);
            for j in (y - radius) as usize..((y + radius).ceil() as usize).min(1070) {
                for i in (x - radius) as usize..((x + radius).ceil() as usize).min(self.width) {
                    let d = (i as f32 + 0.5 - x).powi(2) + (j as f32 + 0.5 - y).powi(2);
                    let v = (1. - d / (radius * radius)).max(0.);
                    let p = &mut self.pixels[j * self.width + i];
                    *p = (*p).max((strength * v * v) as u8);
                }
            }
        }
    }
}

pub(in super::super) fn contact_shade(
    table: &TableManifest,
    meshes: &[VisualMesh],
    images: &mut [ImageData],
) {
    // Require the authored scenery opt-in and a dedicated, stock-size
    // floor print. Never touch shared images or a material override.
    if !meshes.iter().any(|m| m.name == "scenery_0")
        || table.materials.iter().any(|m| m.id == "playfield_art")
    {
        return;
    }
    let Some(floor) = meshes
        .iter()
        .find(|m| m.name == "floor" && m.model == IDENTITY && m.positions.len() == 4)
    else {
        return;
    };
    let Some(index) = floor.base_color_image else {
        return;
    };
    let Some(image) = images.get_mut(index) else {
        return;
    };
    let width = match table.meta.id.as_str() {
        "sky_deck" | "apex_circuit" => 514,
        "feature_lab" => 584,
        _ => return,
    };
    if image.width as usize != width
        || image.height != 1070
        || image.rgba8.len() != width * 1070 * 4
        || meshes.iter().any(|m| {
            m.emissive_image == Some(index)
                || m.base_color_image == Some(index) && !std::ptr::eq(m, floor)
        })
    {
        return;
    }
    let mut mask = Mask {
        width,
        pixels: vec![0; width * 1070],
        stamps: 5500,
    };
    if table.meta.id == "sky_deck" {
        // Wide suspended members cast a broader, fainter penumbra than
        // the ground-level rail channel. Leave the bridge window open.
        for x in [155., 195.] {
            mask.line([x + 6., 535.], [x + 13., 907.], 24., 72.);
        }
        mask.line([255., 760.], [460., 760.], 33., 77.);
        mask.line([257., 778.], [257., 1000.], 26., 57.);
        mask.line([321., 785.], [321., 1010.], 58., 46.);
        mask.line([41., 875.], [129., 875.], 44., 52.);
    }
    for m in meshes
        .iter()
        .filter(|m| m.name.starts_with("walls[") || m.name.starts_with("tablegen:lanes["))
    {
        for quad in m.positions.chunks_exact(4) {
            if mask.stamps == 0 {
                break;
            }
            let [a, b] = [quad[0], quad[1]];
            if a[2] != 0. || b[2] != 0. {
                continue;
            }
            let offset = |p: [f32; 3], x: f32, y: f32| [p[0] * 1000. + x, p[1] * 1000. + y];
            mask.line(offset(a, 6., -4.), offset(b, 6., -4.), 16., 75.);
            mask.line(offset(a, 0., 0.), offset(b, 0., 0.), 9., 143.);
        }
    }
    for (rgba, v) in image.rgba8.chunks_exact_mut(4).zip(mask.pixels) {
        if v != 0 {
            for c in &mut rgba[..3] {
                *c = ((u16::from(*c) * (255 - u16::from(v)) + 127) / 255) as u8;
            }
        }
    }
}
