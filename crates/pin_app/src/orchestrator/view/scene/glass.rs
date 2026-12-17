//! The generated cover glass sees the lit face of the actual backbox.
//! Build the two world-space projections once, after the displays bind.
//! A custom cabinet keeps its own materials, positions and texture slots.

use super::{
    BACKBOX_DISPLAY_EMISSIVE_SCALE, BackboxDisplays, CabinetDraw, PbrRenderer, TableVisuals,
    VisualMesh, transform_point, wgpu,
};
use pin_render::pbr::ReflectedPanel;

pub(super) const COVER: &str = "cabinet.glass";

/// The cover may arrive without UVs. The textured vertex layout is
/// needed to bind the displays. Their coordinates come from reflection.
pub(super) fn prepare(m: &mut VisualMesh) {
    if m.uvs.is_empty() {
        m.uvs = m.positions.iter().map(|p| [p[0], p[1]]).collect();
    }
}

fn panel<'a>(
    visuals: &TableVisuals,
    draw: &CabinetDraw,
    image: &'a wgpu::TextureView,
) -> Option<ReflectedPanel<'a>> {
    let mesh = visuals
        .cabinet_meshes
        .iter()
        .find(|m| m.name == draw.name)?;
    // A translite has thickness. Choose the nearest copy of each UV
    // corner on its front face (the camera is at negative Y).
    let corner = |u: f32, v: f32| {
        mesh.positions
            .iter()
            .zip(&mesh.uvs)
            .filter(|(_, uv)| (uv[0] - u).abs() < 1e-4 && (uv[1] - v).abs() < 1e-4)
            .map(|(&p, _)| transform_point(&draw.draw.model, p))
            .min_by(|a, b| a[1].total_cmp(&b[1]))
    };
    Some(ReflectedPanel {
        image,
        corners: [corner(0., 0.)?, corner(1., 0.)?, corner(0., 1.)?],
    })
}

pub(super) fn bind(
    pbr: &mut PbrRenderer,
    visuals: &TableVisuals,
    draws: &mut [CabinetDraw],
    displays: &BackboxDisplays,
) {
    let art = displays
        .translite
        .as_ref()
        .and_then(|q| panel(visuals, &draws[q.draw], q.texture.sampled_view()));
    let score = displays
        .score
        .as_ref()
        .and_then(|q| panel(visuals, &draws[q.draw], q.texture.sampled_view()));
    if (art.is_some() || score.is_some())
        && let Some(cover) = draws
            .iter_mut()
            .find(|d| d.name == COVER && d.uv && d.draw.transparent && d.texture.is_none())
    {
        match pbr.create_material_textures_glass([art, score], BACKBOX_DISPLAY_EMISSIVE_SCALE) {
            Ok(material) => cover.texture = Some(material),
            Err(e) => eprintln!("pin_app: cabinet glass: {e}"),
        }
    }
}
