//! Geometry subset for interchange with 3D tools. Require triangulation at
//! export so that concave faces never acquire unintended collision surfaces.
use super::{BTreeMap, Mesh, identifier};
use glam::Vec3;
use std::str::SplitAsciiWhitespace;

type Result<T> = std::result::Result<T, &'static str>;
pub(super) type Groups = BTreeMap<String, Group>;

#[derive(Default)]
pub(super) struct Group {
    pub mesh: Mesh,
    pub uv_bytes: Vec<u8>,
}

struct Placement {
    origin: Vec3,
    scale: Vec3,
    sin: [f32; 3],
    cos: [f32; 3],
}

impl Placement {
    fn rotate(&self, v: Vec3) -> Vec3 {
        let [sx, sy, sz] = self.sin;
        let [cx, cy, cz] = self.cos;
        let y = cx * v.y - sx * v.z;
        let z = sx * v.y + cx * v.z;
        let x = cy * v.x + sy * z;
        Vec3::new(cz * x - sz * y, sz * x + cz * y, cy * z - sy * v.x)
    }

    fn point(&self, v: Vec3) -> Result<Vec3> {
        let p = self.origin + self.rotate(v * self.scale);
        if !p.is_finite() || p.abs().cmpgt(Vec3::splat(10.)).any() {
            return Err("vertex outside ±10 m");
        }
        Ok(p)
    }
}

fn unit(v: Vec3) -> Result<Vec3> {
    let len = libm::sqrtf(v.length_squared());
    if !len.is_finite() || len <= 0.0 {
        return Err("zero or invalid normal or collapsed triangle");
    }
    Ok(v / len)
}

fn triangle(mesh: &mut Mesh, p: [Vec3; 3], n: [Option<Vec3>; 3]) -> Result<()> {
    let face = unit((p[1] - p[0]).cross(p[2] - p[0]))?;
    for i in 0..3 {
        let index = mesh.vertex(p[i].to_array(), n[i].unwrap_or(face).to_array());
        mesh.indices.push(index);
    }
    Ok(())
}

fn number(field: Option<&str>) -> Result<f32> {
    field
        .and_then(|x| x.parse::<f32>().ok())
        .filter(|x| x.is_finite())
        .ok_or("invalid number")
}

fn vector(mut fields: SplitAsciiWhitespace<'_>) -> Result<Vec3> {
    let v = Vec3::new(
        number(fields.next())?,
        number(fields.next())?,
        number(fields.next())?,
    );
    if fields.next().is_some() {
        return Err("expected three coordinates");
    }
    Ok(v)
}

fn index(field: &str, count: usize) -> Result<usize> {
    let i = field.parse::<i32>().map_err(|_| "invalid OBJ index")?;
    let offset = if i < 0 {
        count.checked_sub(i.unsigned_abs() as usize)
    } else {
        (i as usize).checked_sub(1)
    };
    offset
        .filter(|&k| k < count)
        .ok_or("OBJ index out of range")
}

fn obj(bytes: &[u8], placement: &Placement) -> Result<Groups> {
    let text = std::str::from_utf8(bytes).map_err(|_| "invalid OBJ text")?;
    let mut points = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut groups = Groups::new();
    let mut look = "";
    let mut count = 0;
    for line in text.lines() {
        let mut fields = line
            .split('#')
            .next()
            .unwrap_or_default()
            .split_ascii_whitespace();
        match fields.next() {
            None | Some("o" | "g" | "s" | "mtllib") => (),
            Some("v") => points.push(placement.point(vector(fields)?)?),
            Some("vn") => normals.push(unit(placement.rotate(vector(fields)? / placement.scale))?),
            Some("vt") => {
                let u = number(fields.next())?;
                let v = number(fields.next())?;
                if let Some(w) = fields.next() {
                    number(Some(w))?;
                }
                if fields.next().is_some() {
                    return Err("too many texture coordinates");
                }
                uvs.push([u, 1.0 - v]);
            }
            Some("usemtl") => {
                look = fields.next().ok_or("missing material name")?;
                if !identifier(look) || fields.next().is_some() {
                    return Err("invalid material name");
                }
            }
            Some("f") => {
                let mut p = [Vec3::ZERO; 3];
                let mut n = [None; 3];
                let mut tex = [None; 3];
                for i in 0..3 {
                    let mut parts = fields
                        .next()
                        .ok_or("face requires three corners")?
                        .split('/');
                    p[i] = points[index(parts.next().unwrap_or_default(), points.len())?];
                    if let Some(uv) = parts.next() {
                        if !uv.is_empty() {
                            tex[i] = Some(uvs[index(uv, uvs.len())?]);
                        }
                        if let Some(normal) = parts.next() {
                            n[i] = Some(normals[index(normal, normals.len())?]);
                        } else if uv.is_empty() {
                            return Err("missing texture index");
                        }
                    }
                    if parts.next().is_some() {
                        return Err("invalid face corner");
                    }
                }
                if fields.next().is_some() {
                    return Err("triangulate OBJ before export");
                }
                count += 1;
                if count > 500_000 || groups.len() >= 256 && !groups.contains_key(look) {
                    return Err("OBJ exceeds 500000 triangles or 256 finishes");
                }
                let group = groups.entry(look.to_owned()).or_default();
                triangle(&mut group.mesh, p, n)?;
                for coord in tex.into_iter().flatten().flatten() {
                    group.uv_bytes.extend_from_slice(&coord.to_le_bytes());
                }
            }
            Some(_) => return Err("unsupported OBJ statement"),
        }
        if points.len() + normals.len() + uvs.len() > 2_000_000 {
            return Err("too many OBJ vertices or normals");
        }
    }
    if groups.is_empty() {
        return Err("OBJ has no faces");
    }
    Ok(groups)
}

fn stl(bytes: &[u8], placement: &Placement) -> Result<Groups> {
    let header = bytes.get(80..84).ok_or("short STL")?;
    let count = u32::from_le_bytes(header.try_into().map_err(|_| "short STL")?) as usize;
    if !(1..=500_000).contains(&count) || bytes.len() != 84 + count * 50 {
        return Err("invalid binary STL triangle count");
    }
    let mut mesh = Mesh::default();
    for record in bytes[84..].chunks_exact(50) {
        // Recompute normals from winding. Many CAD exporters write zeros.
        let mut p = [Vec3::ZERO; 3];
        for (v, xyz) in p.iter_mut().zip(record[12..48].chunks_exact(12)) {
            let mut coords = [0.; 3];
            for (out, field) in coords.iter_mut().zip(xyz.chunks_exact(4)) {
                *out = f32::from_le_bytes(field.try_into().map_err(|_| "short STL coordinate")?);
            }
            *v = placement.point(Vec3::from_array(coords))?;
        }
        triangle(&mut mesh, p, [None; 3])?;
    }
    Ok(Groups::from([(
        String::new(),
        Group {
            mesh,
            ..Default::default()
        },
    )]))
}

pub(super) fn parse(
    bytes: &[u8],
    file: &str,
    position: [f32; 3],
    scale: [f32; 3],
    angles: [f32; 3],
) -> Result<Groups> {
    let scale = Vec3::from_array(scale) * 0.001;
    if !scale.is_finite()
        || scale.cmple(Vec3::ZERO).any()
        || !angles.into_iter().all(f32::is_finite)
        || !position.into_iter().all(f32::is_finite)
    {
        return Err("invalid placement");
    }
    let angles = angles.map(f32::to_radians);
    let placement = Placement {
        origin: Vec3::from_array(position) * 0.001,
        scale,
        sin: angles.map(libm::sinf),
        cos: angles.map(libm::cosf),
    };
    match file.to_ascii_lowercase().rsplit('.').next() {
        Some("obj") => obj(bytes, &placement),
        Some("stl") => stl(bytes, &placement),
        _ => Err("expected .obj or binary .stl"),
    }
}
