//! Room-space satin walnut and woven wall felt. A single floor draw carries
//! tiling wood and a separate, clamped ambient-visibility map. Neither is
//! updated during play. Direct shadows still come from the live key map.
use super::*;
use pin_render::pbr::MaterialTextureSet;

const LENGTH: f32 = 4.8;
const WIDTH: f32 = 6.4;
const SIDE: u32 = 512;
const BOARD: u32 = 8; // 64 strips of 100 mm walnut flooring.

fn noise(mut v: u32) -> f32 {
    v = (v ^ (v >> 16)).wrapping_mul(0x7feb352d);
    v = (v ^ (v >> 15)).wrapping_mul(0x846ca68b);
    ((v ^ (v >> 16)) & 0xffff) as f32 / 65535.
}

/// Three lengths per course, from 1.2 m to 1.99 m. Stagger joints in
/// both dimensions without a repeating staircase. Each cut has its own
/// grain origin. The thin V-groove covers only part of an edge texel.
fn walnut(x: u32, y: u32) -> ([u8; 4], u8) {
    let course = x / BOARD;
    let first = 130 + (noise(course + 81) * 54.) as u32;
    let second = first + 170;
    let t = (y + (noise(course + 713) * SIDE as f32) as u32) % SIDE;
    let (cut, start, end) = if t < first {
        (0, 0, first)
    } else if t < second {
        (1, first, second)
    } else {
        (2, second, SIDE)
    };
    let id = 3 * course + cut;
    let u = x % BOARD;
    let h = noise(id + 209);
    let along = (t - start) as f32 / (end - start) as f32 - noise(id + 109);
    // Flat-sawn cathedral arcs and narrower, darker latewood. Fine pores
    // run with the fibres, breaking up locally over ~75 mm.
    let across = u as f32 - 8. * h;
    let ring = (across * across * 0.18 + along * along * 174. + 0.9).sqrt();
    let phase = (ring * (0.71 + h * 0.31)).fract();
    let pore = noise(x * SIDE + t / 8);
    let fibre = noise(x + id * SIDE);
    let tone = noise(id + 31);
    let groove = if u == 0 || t == start { 1. } else { 0. };
    let value = 166. + 23. * tone + 9. * fibre + 5. * pore - 12. * phase * phase - 22. * groove;
    let roughness = 178. + 42. * h + 14. * fibre + 18. * groove;
    (
        [
            value as u8,
            (value + 5. * h) as u8,
            (value + 7. * tone) as u8,
            255,
        ],
        roughness as u8,
    )
}

struct Contacts {
    wall: f32,
    centre: f32,
    feet: Vec<[f32; 2]>,
}

impl Contacts {
    fn new(visuals: &TableVisuals, room: &RoomGeometry) -> Self {
        let feet = if visuals.parts.generated_cabinet
            && let Some(g) = &visuals.cabinet_geometry
        {
            Self::levelers(&visuals.cabinet_meshes, g)
        } else {
            Vec::new()
        };
        Self {
            wall: room.wall.positions[0][1] - 0.085,
            centre: (room.wall.positions[0][0] + room.wall.positions[1][0]) * 0.5,
            feet,
        }
    }

    fn levelers(meshes: &[VisualMesh], g: &CabinetGeometry) -> Vec<[f32; 2]> {
        let model = cabinet::room_from_cabinet(g);
        let mut feet = Vec::new();
        // Use the dressed levelers where fitted. The four authored
        // contact patches otherwise follow the transformed stock GLB.
        for m in meshes
            .iter()
            .filter(|m| m.name.ends_with(".leveler"))
            .take(4)
        {
            let fitted = legs::finish(m, g);
            let mesh = fitted.as_ref().unwrap_or(m);
            let transform = mul(&model, &mesh.model);
            let mut lo = [f32::INFINITY; 2];
            let mut hi = [f32::NEG_INFINITY; 2];
            for p in &mesh.positions {
                let [x, y, z] = transform_point(&transform, *p);
                if z.abs() < 0.012 {
                    lo = [lo[0].min(x), lo[1].min(y)];
                    hi = [hi[0].max(x), hi[1].max(y)];
                }
            }
            if lo[0].is_finite() {
                feet.push([(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5]);
            }
        }
        feet
    }

    // Projected solid-angle approximations for the nearest edges of
    // skirting and seat bases and the rounded metal foot of each leg.
    // These affect diffuse sky and specular IBL, never the key or lamps.
    fn visibility(&self, x: f32, y: f32) -> f32 {
        let gap = self.wall - y;
        let dx = ((x - self.centre).abs() - BENCH).abs() - 0.275;
        let dy = (gap + 0.085 - 1.60).abs() - 1.4;
        let seat = dx.max(0.).powi(2) + dy.max(0.).powi(2);
        let mut v = (1. - 0.52 / (1. + gap.max(0.) * 9.)) * (1. - 0.66 / (1. + seat / 0.018));
        for [fx, fy] in &self.feet {
            let d2 = (fx - x).powi(2) + (fy - y).powi(2);
            v *= 1. - 0.93 / (1. + d2 / 0.0011);
        }
        v
    }
}

fn image(width: u32, pixels: &[u8], wrap: TextureWrap) -> TextureImage<'_> {
    TextureImage {
        width,
        height: width,
        rgba8: pixels,
        wrap,
    }
}

fn floor_maps(
    pbr: &mut PbrRenderer,
    contacts: Contacts,
    cx: f32,
    cy: f32,
) -> Result<MaterialTexturesId, GpuError> {
    let count = (SIDE * SIDE) as usize;
    let mut wood = Vec::with_capacity(count * 4);
    let mut satin = Vec::with_capacity(count);
    let mut ao = Vec::with_capacity(count * 4);
    let offset = |i| ((i as f32 + 0.5) / SIDE as f32 - 0.5);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (rgb, r) = walnut(x, y);
            wood.extend_from_slice(&rgb);
            if (x | y) & 1 == 0 {
                satin.extend_from_slice(&[255, r, 255, 255]);
            }
            let v = contacts.visibility(cx + offset(x) * WIDTH, cy + offset(y) * LENGTH);
            ao.extend_from_slice(&[(255. * v) as u8, 255, 255, 255]);
        }
    }
    pbr.create_material_textures_pbr(&MaterialTextureSet {
        base_color: Some(image(SIDE, &wood, TextureWrap::Repeat)),
        metallic_roughness: Some(image(SIDE / 2, &satin, TextureWrap::Repeat)),
        occlusion: Some(image(SIDE, &ao, TextureWrap::Clamp)),
        ..Default::default()
    })
}

pub(in super::super) fn finish(
    pbr: &mut PbrRenderer,
    visuals: &TableVisuals,
    room: &RoomGeometry,
    floor: bool,
) -> Result<(MeshId, MaterialTexturesId, MaterialParams), GpuError> {
    let mut material = room_material();
    let g = if floor { &room.floor } else { &room.wall };
    let cx = (g.positions[0][0] + g.positions[2][0]) * 0.5;
    let cy = (g.positions[0][1] + g.positions[2][1]) * 0.5;
    let id = if floor {
        material.base_color = [0.103, 0.064, 0.051, 1.];
        material.roughness = 0.68;
        material.specular = 0.65;
        floor_maps(pbr, Contacts::new(visuals, room), cx, cy)?
    } else {
        material.base_color = [0.034, 0.048, 0.072, 1.];
        material.roughness = 0.88;
        let mut felt = Vec::with_capacity(128 * 128 * 4);
        for i in 0..128 * 128 {
            let v = (168. + 25. * noise(i)) as u8;
            felt.extend_from_slice(&[v, v, v, 255]);
        }
        pbr.create_material_textures(Some(image(128, &felt, TextureWrap::Repeat)), None, 1.)?
    };
    let uv: Vec<_> = g
        .positions
        .iter()
        .map(|p| {
            if floor {
                [(p[0] - cx) / WIDTH + 0.5, (p[1] - cy) / LENGTH + 0.5]
            } else {
                [p[0] * 2., p[2] * 2.]
            }
        })
        .collect();
    Ok((
        pbr.upload_mesh_data_uv(&g.positions, &g.normals, &uv, &g.indices)?,
        id,
        material,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::table::load_glb_bytes;
    use pin_core::schema::cabinet::preset_ids;

    #[test]
    fn req_vis_004_ambient_contact_follows_each_fitted_leveler() {
        for id in preset_ids() {
            let g = CabinetGeometry::preset(id).unwrap();
            let glb = pin_tablegen::cabinet::generate_cabinet(&g).unwrap().glb;
            let scene = load_glb_bytes("cabinet.glb", &glb).unwrap();
            let meshes = cabinet::cabinet_meshes(
                &scene,
                &g,
                &|_| Err("no art".into()),
                &mut Vec::new(),
                &mut Vec::new(),
            );
            let contacts = Contacts {
                wall: 2.7,
                centre: 0.,
                feet: Contacts::levelers(&meshes, &g),
            };
            assert_eq!(contacts.feet.len(), 4, "{id}");
            for &[x, y] in &contacts.feet {
                assert!(x.abs() > 0.15 && x.abs() < 0.5);
                let falloff = [0., 0.02, 0.05, 0.10, 0.22].map(|d| contacts.visibility(x + d, y));
                assert!(falloff[0] < 0.15 && falloff[4] > 0.85, "{id} {falloff:?}");
                assert!(falloff.windows(2).all(|v| v[1] > v[0]));
            }
            assert!(contacts.visibility(BENCH - 0.32, 1.) < contacts.visibility(BENCH - 0.42, 1.));
            assert!(contacts.visibility(1., 2.69) < contacts.visibility(1., 2.43));
        }
    }

    #[test]
    fn req_vis_005_floor_is_directional_tileable_and_fits_low() {
        for quality in RenderQuality::ALL {
            assert!(SIDE <= quality.settings().texture_cap);
        }
        let mut along = 0u64;
        let mut across = 0u64;
        let mut seam = 0u64;
        let mut r = [255, 0];
        for x in 0..SIDE {
            for y in 0..SIDE {
                let (pixel, rough) = walnut(x, y);
                let dx = pixel[0].abs_diff(walnut((x + 1) % SIDE, y).0[0]);
                let dy = pixel[0].abs_diff(walnut(x, (y + 1) % SIDE).0[0]);
                along += u64::from(dy);
                across += u64::from(dx);
                if y + 1 == SIDE {
                    seam += u64::from(dy);
                }
                r = [r[0].min(rough), r[1].max(rough)];
            }
        }
        assert!(r[0] >= 160 && r[1] - r[0] >= 32);
        assert!(along * 3 < across && along > 0);
        assert!(
            seam * u64::from(SIDE) < 2 * along,
            "horizontal tile edge visible"
        );
    }
}
