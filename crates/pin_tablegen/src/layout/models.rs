//! Source-only model imports. Bake transforms once into the triangles used
//! by both the renderer and solver. No external resources at runtime.
use super::{
    Builder, Extras, FlatMaterial, GenError, Material, Mesh, PartLibrary, Path, SwitchKind,
};
use pin_assets::validate::{Mount, MountNode, mount_owner, validate_mount_nodes};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

mod geometry;
mod sweep;

#[derive(Deserialize)]
#[serde(untagged)]
enum Scale {
    Uniform(f32),
    Axis([f32; 3]),
}

fn rotation(yaw: Option<f32>, xyz: Option<[f32; 3]>) -> Result<[f32; 3], GenError> {
    match (yaw, xyz) {
        (Some(_), Some(_)) => Err(error("specify either rotation_deg or yaw_deg")),
        (_, Some(r)) => Ok(r),
        (y, None) => Ok([0., 0., y.unwrap_or_default()]),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    #[serde(default)]
    finishes: Vec<Finish>,
    #[serde(default)]
    models: Vec<Model>,
    #[serde(default)]
    overrides: Vec<Override>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Finish {
    id: String,
    base_color: [f32; 4],
    base_color_texture: Option<String>,
    metallic: f32,
    roughness: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    id: String,
    file: String,
    position_mm: [f32; 3],
    scale_mm: Scale,
    #[serde(default)]
    yaw_deg: Option<f32>,
    rotation_deg: Option<[f32; 3]>,
    #[serde(default)]
    layer: u8,
    collider: Option<bool>,
    material: Option<Material>,
    restitution: Option<f32>,
    hit_switch: Option<String>,
    mount: Option<Mount>,
    lamp: Option<String>,
    look: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    node: String,
    material: Option<Material>,
    restitution: Option<f32>,
    hit_switch: Option<String>,
    mount: Option<Mount>,
    lamp: Option<String>,
    look: Option<String>,
    file: Option<String>,
    scale_mm: Option<Scale>,
    position_mm: Option<[f32; 3]>,
    yaw_deg: Option<f32>,
    rotation_deg: Option<[f32; 3]>,
}

fn error(message: impl Into<String>) -> GenError {
    GenError::new("models.toml", message)
}

fn identifier(name: &str) -> bool {
    (1..=96).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

/// Only sibling regular files. Never follow mtllib, symlinks or subdirectories.
fn read(src: &Path, file: &str, limit: u64) -> Result<Vec<u8>, GenError> {
    let path = src.join(file);
    if !identifier(file) || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(error(format!("expected a regular sibling file: {file}")));
    }
    crate::backbox::cli::read_capped(&path, file, limit).map_err(error)
}

fn bind_lamp(
    builder: &Builder<'_>,
    extras: &mut Extras,
    lamp: Option<String>,
) -> Result<(), GenError> {
    if let Some(id) = lamp {
        if id.is_empty() || id.len() > 256 || !builder.base.lamps.iter().any(|l| l.id == id) {
            return Err(error(format!("unknown lamp {id:?}")));
        }
        extras.lamp = Some(id);
    }
    Ok(())
}

fn contact(
    builder: &Builder<'_>,
    extras: &mut Extras,
    material: Option<Material>,
    restitution: Option<f32>,
    hit: Option<&str>,
) -> Result<(), GenError> {
    if !extras.collider && (material.is_some() || restitution.is_some() || hit.is_some()) {
        return Err(error("only colliders accept contact settings"));
    }
    if let Some(m) = material {
        extras.strings.retain(|(k, _)| *k != "material");
        extras.strings.push(("material", m.name().to_owned()));
    }
    if let Some(e) = restitution {
        if !(0.0..=1.0).contains(&e) {
            return Err(error("restitution outside 0..=1"));
        }
        extras.strings.push(("restitution", e.to_string()));
    }
    if let Some(id) = hit {
        if id.is_empty()
            || id.len() > 256
            || !builder.base.switches.iter().any(|s| {
                s.id == id
                    && s.kind == SwitchKind::Target
                    && s.position.is_none()
                    && s.radius.is_none()
                    && s.layer == extras.collision_layer
            })
        {
            return Err(error(format!(
                "hit_switch {id:?} requires an unpositioned target on layer {}",
                extras.collision_layer
            )));
        }
        extras.strings.push(("hit_switch", id.to_owned()));
    }
    Ok(())
}

struct Source<'a> {
    dir: &'a Path,
    remaining: u64,
    library: PartLibrary,
    finishes: BTreeMap<String, usize>,
}

impl Source<'_> {
    fn material(&self, b: &mut Builder<'_>, look: &str) -> Result<usize, GenError> {
        if let Some(index) = self.finishes.get(look) {
            return Ok(*index);
        }
        if self.library.material(look).is_none() {
            return Err(error(format!("unknown finish {look:?}")));
        }
        Ok(b.library_material(&self.library, look))
    }

    fn load(
        &mut self,
        file: &str,
        position: [f32; 3],
        scale: Scale,
        angles: [f32; 3],
    ) -> Result<geometry::Groups, GenError> {
        let bytes = read(self.dir, file, self.remaining)?;
        self.remaining -= bytes.len() as u64;
        let scale = match scale {
            Scale::Uniform(k) => [k; 3],
            Scale::Axis(v) => v,
        };
        geometry::parse(&bytes, file, position, scale, angles)
            .map_err(|msg| error(format!("{file}: {msg}")))
    }

    fn texture(
        &mut self,
        b: &mut Builder<'_>,
        material: usize,
        file: &str,
        decoded: &mut u64,
    ) -> Result<(), GenError> {
        let bytes = read(self.dir, file, self.remaining)?;
        self.remaining -= bytes.len() as u64;
        // Decode at build time within a fixed budget. Embedding the original
        // PNG preserves byte identity and avoids an external image URI.
        let mut reader =
            image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(192 << 20);
        reader.limits(limits);
        let image = reader
            .decode()
            .map_err(|e| error(format!("{file}: invalid PNG: {e}")))?;
        *decoded += 4 * u64::from(image.width()) * u64::from(image.height());
        b.bin_bytes += bytes.len().next_multiple_of(4) as u64;
        if *decoded > 128 << 20 || b.bin_bytes > b.limits.max_buffer_bytes {
            return Err(error("texture budget exceeded"));
        }
        b.materials.textures.images.insert(material, bytes);
        Ok(())
    }

    fn replace(&mut self, b: &mut Builder<'_>, o: Override) -> Result<(), GenError> {
        let index = b
            .nodes
            .iter()
            .position(|n| n.name == o.node)
            .ok_or_else(|| error(format!("unknown node {}", o.node)))?;
        let mut extras = b.nodes[index].extras.clone();
        contact(
            b,
            &mut extras,
            o.material,
            o.restitution,
            o.hit_switch.as_deref(),
        )?;
        bind_lamp(b, &mut extras, o.lamp)?;
        b.nodes[index].extras = extras;
        if let Some(look) = o.look {
            b.nodes[index].material = self.material(b, &look)?;
        }
        if let Some(file) = o.file {
            if b.nodes[index].extras.collider {
                return Err(error("use the layout to reshape colliders, or add a model"));
            }
            let meshes = self.load(
                &file,
                o.position_mm.unwrap_or_default(),
                o.scale_mm.unwrap_or(Scale::Uniform(1.0)),
                rotation(o.yaw_deg, o.rotation_deg)?,
            )?;
            if meshes.len() != 1 {
                return Err(error("visual replacements require a single finish"));
            }
            for (look, group) in meshes {
                if !look.is_empty() {
                    b.nodes[index].material = self.material(b, &look)?;
                }
                // Account the replacement through the same mesh and buffer limits.
                let old = b.nodes.remove(index);
                let v = old.mesh.positions.len() as u64;
                let i = old.mesh.indices.len() as u64;
                b.vertices -= v;
                b.indices -= i;
                b.bin_bytes -= 24 * v + 4 * i;
                let mesh = bind_uvs(b, &old.name, group)?;
                b.push(old.name, mesh, old.material, old.extras)?;
                b.nodes[index..].rotate_right(1);
            }
        } else if o.position_mm.is_some()
            || o.scale_mm.is_some()
            || o.yaw_deg.is_some()
            || o.rotation_deg.is_some()
        {
            return Err(error("override transforms require a model file"));
        }
        Ok(())
    }
}

fn bind_uvs(b: &mut Builder<'_>, name: &str, group: geometry::Group) -> Result<Mesh, GenError> {
    if !group.uv_bytes.is_empty() {
        if group.uv_bytes.len() != group.mesh.positions.len() * 8 {
            return Err(error(format!("{name}: incomplete OBJ texture coordinates")));
        }
        b.bin_bytes += group.uv_bytes.len() as u64;
        b.materials
            .textures
            .uvs
            .insert(name.to_owned(), group.uv_bytes);
    }
    Ok(group.mesh)
}

pub(super) fn apply(b: &mut Builder<'_>, src: &Path) -> Result<(), GenError> {
    let file = "models.toml";
    match src.join(file).symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(error(e.to_string())),
        Ok(_) => {}
    }
    let bytes = read(src, file, 256 << 10)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| error("invalid UTF-8"))?;
    let manifest: Manifest = toml::from_str(text).map_err(|e| error(e.to_string()))?;
    if manifest.schema_version != 1
        || manifest.models.len() + manifest.overrides.len() > 512
        || manifest.finishes.len() > 256
    {
        return Err(error(
            "expected schema_version 1, at most 512 entries and 256 finishes",
        ));
    }
    let mut source = Source {
        dir: src,
        remaining: 32 << 20,
        library: b.base.part_library().map_err(|e| error(e.to_string()))?,
        finishes: BTreeMap::new(),
    };
    let mut decoded = 0;
    for f in manifest.finishes {
        if !identifier(&f.id)
            || f.id == super::glb::ART_MATERIAL
            || source.library.material(&f.id).is_some()
            || b.materials.list.iter().any(|m| m.name == f.id)
            || !f
                .base_color
                .into_iter()
                .chain([f.metallic, f.roughness])
                .all(|v| (0.0..=1.0).contains(&v))
        {
            return Err(error(format!("invalid or duplicate finish {}", f.id)));
        }
        let index = b.materials.index(FlatMaterial {
            name: f.id.clone(),
            base_color: f.base_color,
            metallic: f.metallic,
            roughness: f.roughness,
        });
        if let Some(file) = f.base_color_texture {
            source.texture(b, index, &file, &mut decoded)?;
        }
        source.finishes.insert(f.id, index);
    }
    let mut attachments = BTreeMap::new();
    let mut nodes = BTreeSet::new();
    for o in manifest.overrides {
        if !nodes.insert(o.node.clone()) {
            return Err(error(format!("duplicate override {}", o.node)));
        }
        if let Some(mount) = o.mount {
            let owner = mount_owner(&o.node)
                .ok_or_else(|| error(format!("{}: unsupported mount attachment", o.node)))?;
            if let Some(previous) = attachments.insert(owner.to_owned(), mount)
                && previous != mount
            {
                return Err(error(format!("{owner}: conflicting mount definitions")));
            }
        }
        source.replace(b, o)?;
    }
    let mut ids = BTreeSet::new();
    for m in manifest.models {
        if !identifier(&m.id) || !ids.insert(m.id.clone()) || m.layer > 7 {
            return Err(error(format!("invalid model id or layer: {}", m.id)));
        }
        if let Some(mount) = m.mount {
            attachments.insert(format!("model:{}", m.id), mount);
        }
        let mut extras = Extras {
            collider: m.collider.unwrap_or(true),
            collision_layer: m.layer,
            ..Default::default()
        };
        if extras.collider && m.material.is_none() {
            return Err(error(format!("{} requires a contact material", m.id)));
        }
        contact(
            b,
            &mut extras,
            m.material,
            m.restitution,
            m.hit_switch.as_deref(),
        )?;
        bind_lamp(b, &mut extras, m.lamp)?;
        let default = source.material(b, &m.look)?;
        for (i, (look, group)) in source
            .load(
                &m.file,
                m.position_mm,
                m.scale_mm,
                rotation(m.yaw_deg, m.rotation_deg)?,
            )?
            .into_iter()
            .enumerate()
        {
            let material = if look.is_empty() {
                default
            } else {
                source.material(b, &look)?
            };
            let name = format!("model:{}#{i}", m.id);
            let mesh = bind_uvs(b, &name, group)?;
            b.push(name, mesh, material, extras.clone())?;
        }
    }
    if !attachments.is_empty() {
        for node in &mut b.nodes {
            if let Some(owner) = mount_owner(&node.name)
                && let Some(&mount) = attachments.get(owner)
            {
                if node.extras.collider && crate::parts::is_mech_bound(&b.base.mechs, &node.name) {
                    return Err(error(format!(
                        "{}: mount conflicts with a gate or diverter",
                        node.name
                    )));
                }
                node.extras.mount = Some((owner.to_owned(), mount));
            }
        }
        let mounts = validate_mount_nodes(b.nodes.iter().map(|n| {
            MountNode {
                name: &n.name,
                layer: n.extras.collision_layer,
                triangles: n.extras.collider.then_some(n.mesh.indices.len() / 3),
                mount: n
                    .extras
                    .mount
                    .as_ref()
                    .map(|(owner, m)| (owner.as_str(), *m)),
            }
        }))
        .map_err(error)?;
        b.sweep_warnings = sweep::warnings(b, &mounts);
    }
    for node in &b.nodes {
        let textures = &b.materials.textures;
        if textures.images.contains_key(&node.material) && !textures.uvs.contains_key(&node.name) {
            return Err(error(format!(
                "{}: texture requires OBJ vt on every face corner",
                node.name
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
