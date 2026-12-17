//! The layout generator and part library can both supply the same ramp.
use pin_assets::gltf::{GltfScene, MeshData, NodeExtras, PbrMaterial};
use pin_core::{Material, TableManifest};

/// Resolve once before filtering primitives. Keep the layout rail if
/// the replacement is missing, moving independently or translucent.
pub(super) fn replacement<'a>(table: &TableManifest, scene: &'a GltfScene) -> Option<&'a MeshData> {
    if table
        .materials
        .iter()
        .any(|m| matches!(m.id.as_str(), "steel" | "chrome"))
    {
        return None;
    }
    let kit = scene.meshes.iter().find(|m| m.name == "visual:ramp_wire")?;
    let g = scene.materials.get(kit.material?)?;
    (g.name == "chrome"
        && g.base_color[3] == 1.
        && kit.extras
            == (NodeExtras {
                collision_layer: kit.extras.collision_layer,
                ..Default::default()
            }))
    .then_some(kit)
}

/// The reference layouts pair a generated ramp with the part kit's
/// independent model of the same rails. A 1.5 mm layout tube can hide
/// the chosen 1.25 mm finish or fight an equal-radius tube for depth.
/// Only hide an untextured copy with matching topology, normals and
/// centres. A different rail, or an authored sleeve, stays visible.
pub(super) fn duplicate(sleeve: &MeshData, g: &PbrMaterial, kit: &MeshData) -> bool {
    // Only the generated physics material (pin_tablegen layout::materials).
    // Preserve authored UVs, textures, overrides and independent mounts.
    if g.name != "steel"
        || g.base_color != [0.62, 0.62, 0.64, 1.]
        || g.metallic != 1.
        || g.roughness != 0.25
        || g.emissive != [0.; 3]
        || !g.double_sided
        || g.base_color_image.is_some()
        || g.emissive_image.is_some()
        || g.metallic_roughness_image.is_some()
        || g.normal_image.is_some()
        || !sleeve.uvs.is_empty()
        || sleeve.extras
            != (NodeExtras {
                collision_layer: kit.extras.collision_layer,
                material: Some(Material::Steel),
                ..Default::default()
            })
        || sleeve.transform != kit.transform
        || sleeve.positions.len() != kit.positions.len()
        || sleeve.normals.len() != sleeve.positions.len()
        || kit.normals.len() != kit.positions.len()
        || sleeve.indices != kit.indices
    {
        return false;
    }
    // Layout and kit build their frames independently in f32 and f64.
    // Require a uniform radial offset to within one micrometre.
    let Some((&a, &b)) = sleeve.positions.first().zip(kit.positions.first()) else {
        return false;
    };
    let offset: [f32; 3] = std::array::from_fn(|i| a[i] - b[i]);
    let radius = offset.iter().map(|v| v * v).sum::<f32>().sqrt();
    radius <= 0.000251
        && sleeve.positions.iter().enumerate().all(|(i, p)| {
            (0..3).all(|j| {
                let n = sleeve.normals[i][j];
                (n - kit.normals[i][j]).abs() < 1e-5
                    && (p[j] - kit.positions[i][j] - radius * n).abs() <= 1e-6
            })
        })
}
