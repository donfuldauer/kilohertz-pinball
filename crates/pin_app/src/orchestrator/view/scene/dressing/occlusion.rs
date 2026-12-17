//! Soft occlusion from fixed fittings only. Baked into the renderer's copy
//! of the printed wood once, before mip generation. Moving assemblies and
//! light-dependent shadows remain entirely in the dynamic lighting pass.
use super::super::{ImageData, finishes::period};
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
    let era = period::Era::of(
        &table.meta.id,
        table.theme.as_ref().and_then(|t| t.motif.as_deref()),
    );
    if (era.is_none() && !meshes.iter().any(|m| m.name == "scenery_0"))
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
        _ if era.is_some() => 514,
        _ => return,
    };
    let (w, h) = (image.width as usize, image.height as usize);
    let stock = (w, h) == (width, 1070) || (w, h) == (if width == 514 { 984 } else { 1118 }, 2048);
    if !stock
        || image.rgba8.len() != w * h * 4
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
    // Derive this footprint from the fixed cylinder at deck level.
    for [x, y, radius] in meshes
        .iter()
        .filter(|m| m.name.starts_with("posts[") && m.name.ends_with(']'))
        .filter_map(period::cylinder)
        .take(64)
    {
        if (0.003..=0.012).contains(&radius) {
            let q = [x * 1000., y * 1000.];
            mask.line(q, q, radius * 1000. + 9., 156.);
        }
    }
    // Only the fixed bands and hinge bushings cast a stationary
    // footprint. Neither the moving kickers nor the bats do.
    for mech in table
        .mechs
        .iter()
        .filter(|m| matches!(m.id.as_str(), "sling_left" | "sling_right"))
        .take(2)
    {
        if let (Some([x, y, 0.]), Some(angle)) = (mech.position, mech.angle_deg) {
            let (s, c) = angle.to_radians().sin_cos();
            let point = |u: f32| [x + u * s - 13. * c + 4., y - u * c - 13. * s - 4.];
            mask.line(point(-42.), point(42.), 30., 102.);
        }
    }
    for m in meshes
        .iter()
        .filter(|m| {
            m.name.starts_with("visual:flipper:")
                && m.name.ends_with("#shaft")
                && m.model == IDENTITY
        })
        .take(4)
    {
        if let Some(p) = m.positions.first()
            && p[2].abs() < 0.04
        {
            let q = [p[0] * 1000., p[1] * 1000. - 3.];
            mask.line(q, q, 21., 115.);
        }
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
    // Printed insert keylines are part of the light fixture. Preserve
    // their ink and feather out over the surrounding wood, even when a
    // lane divider runs very close to a rollover.
    for m in meshes
        .iter()
        .filter(|m| {
            m.name.starts_with("inserts[")
                && m.model == IDENTITY
                && !m.positions.is_empty()
                && m.positions.len() <= 128
        })
        .take(64)
    {
        let extent = |axis: usize| {
            m.positions
                .iter()
                .map(|p| p[axis] * 1000.)
                .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)))
        };
        let (x0, x1) = extent(0);
        let (y0, y1) = extent(1);
        if x1 - x0 > 60. || y1 - y0 > 60. {
            continue;
        }
        for y in (y0 - 11.) as usize..((y1 + 11.).ceil() as usize).min(1070) {
            for x in (x0 - 11.) as usize..((x1 + 11.).ceil() as usize).min(width) {
                let dx = (x0 - x as f32 - 0.5).max(x as f32 + 0.5 - x1);
                let dy = (y0 - y as f32 - 0.5).max(y as f32 + 0.5 - y1);
                let p = &mut mask.pixels[(1069 - y) * width + x];
                *p = (*p as f32 * ((dx.max(dy) - 5.) / 6.).clamp(0., 1.)) as u8;
            }
        }
    }
    // Apply to either print resolution with the same 1 mm scratch
    // mask. No additional full-size image or per-frame work.
    let columns: Vec<_> = (0..w).map(|x| (2 * x + 1) * width / (2 * w)).collect();
    for (j, row) in image.rgba8.chunks_exact_mut(4 * w).enumerate() {
        let offset = (2 * j + 1) * 1070 / (2 * h) * width;
        for (rgba, &i) in row.chunks_exact_mut(4).zip(&columns) {
            let v = mask.pixels[offset + i];
            if v != 0 {
                for c in &mut rgba[..3] {
                    *c = ((u16::from(*c) * (255 - u16::from(v)) + 127) / 255) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_footprint_leaves_keylines_and_shared_images_alone() {
        let t = TableManifest::from_toml_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tables/apex_circuit/table.toml"
        )))
        .unwrap();
        let mut m = super::super::Kit::new([1.; 3]).parts;
        m[1].name = "floor".into();
        m[1].positions = vec![[0.; 3]; 4];
        m[1].base_color_image = Some(0);
        m[2].name = "walls[0]".into();
        m[2].positions = vec![
            [0.260, 0.90, 0.],
            [0.260, 0.98, 0.],
            [0.260, 0.98, 0.035],
            [0.260, 0.90, 0.035],
        ];
        m[3].name = "inserts[0]".into();
        m[3].positions = vec![[0.273, 0.938, 0.0001], [0.287, 0.952, 0.0001]];
        for (width, height) in [(514, 1070), (984, 2048)] {
            let mut img = [ImageData {
                width,
                height,
                rgba8: vec![255; (width * height * 4) as usize],
            }];
            let sample = |x: u32| (((125 * height / 1070) * width + x * width / 514) * 4) as usize;
            m[4].base_color_image = Some(0);
            contact_shade(&t, &m, &mut img);
            assert!(img[0].rgba8.iter().all(|v| *v == 255));
            m[4].base_color_image = None;
            contact_shade(&t, &m, &mut img);
            assert!(img[0].rgba8[sample(260)] < 150);
            assert_eq!(img[0].rgba8[sample(260) + 3], 255);
            assert_eq!(img[0].rgba8[sample(270)], 255);
            assert_eq!(img[0].rgba8[sample(290)], 255);
        }
    }
}
