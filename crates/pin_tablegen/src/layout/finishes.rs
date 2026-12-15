//! Apply table-authored style defaults before either the GLB or the merged
//! manifest is emitted. The built-in style sizes are design references.
//! They must never silently replace the solver's calibrated defaults.

use super::{GenError, LayoutManifest, PartKind, PartLibrary, ResolvedPart, TableManifest};
use pin_core::schema::parts::{MAX_STYLE_DEPTH, PartDef, StyleFields, parse_layout_bind};
use pin_core::schema::table::{LampKind, MechDef, MechKind, SplineKind};

fn authored(base: &TableManifest, p: &ResolvedPart) -> StyleFields {
    let mut id = p.style.as_str();
    let mut chain = Vec::new();
    // Already checked by all_parts. Only include *table* layers, so e.g.
    // restyling a bumper cap does not also resize its collision cylinder.
    for _ in 0..MAX_STYLE_DEPTH {
        let style = base.part_styles.iter().find(|s| s.id == id);
        if let Some(s) = style {
            chain.push(s);
        }
        if id == p.kind.name() {
            break;
        }
        id = style
            .and_then(|s| s.base.as_deref())
            .unwrap_or(p.kind.name());
    }
    let mut fields = StyleFields::default();
    for s in chain.into_iter().rev() {
        fields.overlay(&s.fields());
    }
    if let Some(part) = base.parts.iter().find(|def| def.id == p.name) {
        fields.overlay(&part.instance_fields());
    }
    fields
}

fn mech_style(kind: MechKind) -> PartKind {
    match kind {
        MechKind::Bumper => PartKind::PopBumper,
        MechKind::Sling => PartKind::Slingshot,
        MechKind::DropTarget => PartKind::DropTarget,
        MechKind::StandupTarget => PartKind::StandupTarget,
        MechKind::Gate => PartKind::Gate,
        MechKind::Spinner => PartKind::Spinner,
        _ => PartKind::Decoration,
    }
}

fn dimensions(m: &mut MechDef, f: &StyleFields) {
    match m.kind {
        MechKind::Bumper | MechKind::Vuk => m.radius = m.radius.or(f.diameter.map(|d| d * 0.5)),
        MechKind::Sling
        | MechKind::Kickback
        | MechKind::Plunger
        | MechKind::DropTarget
        | MechKind::StandupTarget
        | MechKind::Spinner => {
            m.length = m.length.or(f.width).or(f.length);
            m.thickness = m.thickness.or(f.thickness);
        }
        MechKind::Gate | MechKind::Diverter | MechKind::NewtonBall => {
            m.length = m.length.or(f.width).or(f.length);
        }
    }
    match m.kind {
        // The spinner's pivot height is an independent mech parameter.
        MechKind::Spinner => m.radius = m.radius.or(f.height),
        MechKind::Bumper
        | MechKind::Sling
        | MechKind::Kickback
        | MechKind::Plunger
        | MechKind::DropTarget
        | MechKind::StandupTarget => m.height = m.height.or(f.height),
        _ => {}
    }
}

/// A table may override a kind default without binding every instance.
/// These implicit bindings exist only while building the scene.
pub(crate) fn defaults(
    layout: Option<&LayoutManifest>,
    base: &TableManifest,
    parts: &mut Vec<ResolvedPart>,
    lib: &PartLibrary,
) -> Result<(), GenError> {
    let mut bind = |kind: PartKind, section: &str, id: &str| -> Result<(), GenError> {
        if !base.part_styles.iter().any(|s| s.id == kind.name()) {
            return Ok(());
        }
        let target = format!("{section}:{id}");
        if parts
            .iter()
            .any(|p| p.kind == kind && p.bind.as_deref().is_some_and(|b| b == id || b == target))
        {
            return Ok(());
        }
        let def = PartDef {
            id: target.clone(),
            kind,
            bind: Some(target.clone()),
            style: None,
            position: None,
            rotation_deg: [0.0; 3],
            material: None,
            overrides: None,
        };
        parts.push(
            lib.resolve(&def, [0.; 3], &target)
                .map_err(|e| GenError::new(target, e.to_string()))?,
        );
        Ok(())
    };
    for m in &base.mechs {
        let kind = mech_style(m.kind);
        // Generic decorations apply only when explicitly bound to a toy.
        if kind != PartKind::Decoration {
            bind(kind, "mechs", &m.id)?;
        }
    }
    for f in &base.flippers {
        bind(PartKind::FlipperBat, "flippers", &f.id)?;
        bind(PartKind::FlipperRubber, "flippers", &f.id)?;
    }
    for l in &base.lamps {
        match l.kind {
            LampKind::Gi => bind(PartKind::GiBulb, "lamps", &l.id)?,
            LampKind::Flasher => bind(PartKind::FlasherDome, "lamps", &l.id)?,
            // A bare lamp is not itself an insert mesh.
            LampKind::Insert => {}
        }
    }
    for s in &base.splines {
        let bound_ramp = base
            .parts
            .iter()
            .filter(|p| p.kind == PartKind::Wireform)
            .filter_map(|p| p.bind.as_deref().and_then(parse_layout_bind))
            .any(|(name, i)| {
                name == "ramps"
                    && layout
                        .and_then(|l| l.ramps.get(i))
                        .is_some_and(|r| r.spline == s.id)
            });
        if s.kind == SplineKind::Wireform && !bound_ramp {
            bind(PartKind::Wireform, "splines", &s.id)?;
        }
    }
    Ok(())
}

pub(super) fn prepare(
    layout: &LayoutManifest,
    base: &TableManifest,
    parts: &mut Vec<ResolvedPart>,
) -> Result<TableManifest, GenError> {
    let mut table = base.clone();
    switch_bindings(base, parts)?;
    if !base.part_styles.is_empty() {
        let lib = base
            .part_library()
            .map_err(|e| GenError::new("parts", e.to_string()))?;
        defaults(Some(layout), base, parts, &lib)?;
    }
    for p in parts {
        // '#' cannot occur in a library id. Keep trim and collider material
        // identities independent, even when both use the same library id.
        if let (Some(m), Some(color)) = (&mut p.material, &p.fields.color) {
            m.def.id.push_str(color);
            m.def.base_color.clone_from(color);
        }
        let Some(bind) = p.bind.as_deref() else {
            continue;
        };
        let id = bind.strip_prefix("mechs:").unwrap_or(bind);
        if let Some(m) = table
            .mechs
            .iter_mut()
            .find(|m| m.id == id && mech_style(m.kind) == p.kind)
        {
            let f = authored(base, p);
            dimensions(m, &f);
            if let Some(part) = table.parts.iter_mut().find(|d| d.id == p.name) {
                if part.bind == p.bind {
                    m.position = m.position.or(part.position.take());
                }
                let [rx, ry, rz] = part.rotation_deg;
                if rx != 0. || ry != 0. {
                    return Err(GenError::new(
                        &part.id,
                        "a mechanism rotates only around the playfield z axis",
                    ));
                }
                if rz != 0. {
                    m.angle_deg = m.angle_deg.or(Some(rz));
                }
            }
        }
        let id = bind.strip_prefix("lamps:").unwrap_or(bind);
        if matches!(
            p.kind,
            PartKind::Insert | PartKind::GiBulb | PartKind::FlasherDome
        ) && let Some(lamp) = table.lamps.iter_mut().find(|l| l.id == id)
            && let Some(part) = table.parts.iter_mut().find(|d| d.id == p.name)
        {
            lamp.position = lamp.position.or(part.position.take());
        }
    }
    Ok(table)
}

/// A sensor is not a solid. A switch can style a mechanism only when a
/// unique matching mechanism owns its contact geometry. Keep the source
/// switch binding intact in the output manifest.
fn switch_bindings(base: &TableManifest, parts: &mut [ResolvedPart]) -> Result<(), GenError> {
    for i in 0..parts.len() {
        let p = &parts[i];
        let Some(bind) = p.bind.as_deref() else {
            continue;
        };
        let switch = bind.strip_prefix("switches:").unwrap_or(bind);
        if !base.switches.iter().any(|s| s.id == switch) {
            continue;
        }
        let mut candidates = base
            .mechs
            .iter()
            .filter(|m| m.switch.as_deref() == Some(switch) && mech_style(m.kind) == p.kind);
        let Some(m) = candidates.next() else { continue };
        let target = format!("mechs:{}", m.id);
        if candidates.next().is_some()
            || parts
                .iter()
                .any(|q| q.bind.as_deref().is_some_and(|b| b == m.id || b == target))
        {
            return Err(GenError::new(
                &p.name,
                "ambiguous switch styling: bind one part directly to each mechanism",
            ));
        }
        parts[i].bind = Some(target);
    }
    Ok(())
}

impl super::Builder<'_> {
    /// Free-standing solids use the very same triangles for rendering and
    /// collision. This also lets models.toml target them by `part:<id>`.
    pub(super) fn solids(&mut self) -> Result<(), GenError> {
        use super::{Mesh, collider};
        use pin_core::schema::parts::Shape;
        for def in &self.base.parts {
            if def.bind.is_some()
                || !matches!(
                    def.kind,
                    PartKind::Post | PartKind::StarPost | PartKind::RubberRing
                )
            {
                continue;
            }
            let Some(mut part) = self.part(&def.id).cloned() else {
                continue;
            };
            let mesh = if def.kind == PartKind::RubberRing {
                let section = f64::from(part.fields.section.unwrap_or(0.)) * 0.001;
                let outside =
                    f64::from(part.fields.inner_diameter.unwrap_or(0.)) * 0.0005 + section;
                let mut ring = super::kit::post_ring([0.; 2], outside, section, 0.5 * section);
                let rot = part.placement.rotation_matrix();
                for (pos, normal) in ring.positions.iter_mut().zip(&mut ring.normals) {
                    *pos = part
                        .placement
                        .to_playfield(pos.map(|x| f64::from(x) * 1000.))
                        .map(|x| (x * 0.001) as f32);
                    let [x, y, z] = normal.map(f64::from);
                    *normal = rot.map(|[a, b, c]| (a * x + b * y + c * z) as f32);
                }
                ring
            } else {
                part.fields.thickness = part.fields.height;
                if def.kind == PartKind::StarPost {
                    part.fields.shape = Some(Shape::Star);
                }
                let node = crate::parts::plastic_visual(&part)
                    .map_err(|e| GenError::new(&def.id, e.to_string()))?;
                Mesh {
                    positions: node.mesh.positions,
                    normals: node.mesh.normals,
                    indices: node.mesh.indices,
                }
            };
            let (Some(physical), Some(material)) = (part.physical(), part.material.as_ref()) else {
                return Err(GenError::new(&def.id, "missing contact material"));
            };
            let mat = self
                .materials
                .index(super::kit::flat_material(&material.def));
            self.push(format!("part:{}", def.id), mesh, mat, collider(0, physical))?;
        }
        Ok(())
    }
}
