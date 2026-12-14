//! Bundle and circuit checks for driven mechanisms (SPEC A.3b).
use super::{LoadedTable, SwitchKind};
use crate::Vfs;
use pin_core::schema::motors::{MOTORS_FILE, MotorManifest};
use pin_core::snapshot::MAX_DYNAMIC_MESHES;

/// Read the optional motor assembly in snapshot order. Both the renderer
/// and simulation bind it through the same table and schema checks.
pub fn load_motors(vfs: &Vfs, table: &LoadedTable) -> Result<Option<MotorManifest>, String> {
    if !vfs.exists(MOTORS_FILE) {
        return Ok(None);
    }
    const LIMIT: u64 = 65536;
    let bytes = vfs
        .read_prefix(MOTORS_FILE, LIMIT + 1)
        .map_err(|e| e.to_string())?;
    if bytes.len() > LIMIT as usize {
        return Err("motors.toml exceeds 64 KiB".into());
    }
    let spec =
        MotorManifest::from_toml_str(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let mechs = &table.manifest.mechs;
    let n = spec.discs.len() + spec.indexed_targets.len();
    if n > 0 && mechs.len() + n > MAX_DYNAMIC_MESHES {
        return Err("motor assembly exceeds snapshot capacity".into());
    }
    let mut mounts: Vec<(u8, [f32; 3], f32)> = Vec::with_capacity(n);
    let mut mount = |id: &str, coil: &str, pos: [f32; 3], layer: u8, radius: f32| {
        if table.ids.coil(coil).is_none() || mechs.iter().any(|m| m.id == id) {
            return Err(format!(
                "motor {id} has duplicate name or unknown coil {coil}"
            ));
        }
        for &(other, [x, y, _], r) in &mounts {
            if other == layer && (pos[0] - x).powi(2) + (pos[1] - y).powi(2) < (radius + r).powi(2)
            {
                return Err(format!("motor {id} overlaps another rotating assembly"));
            }
        }
        mounts.push((layer, pos, radius));
        Ok(())
    };
    for d in &spec.discs {
        mount(&d.id, &d.coil, d.position, d.layer, d.radius)?;
    }
    for t in &spec.indexed_targets {
        mount(
            &t.id,
            &t.coil,
            t.position,
            t.layer,
            t.width * core::f32::consts::FRAC_1_SQRT_2,
        )?;
        for name in &t.switches {
            let switch = table.manifest.switches.iter().find(|s| s.id == *name);
            if !switch.is_some_and(|s| {
                s.kind == SwitchKind::Target
                    && s.layer == t.layer
                    && s.position.is_none()
                    && s.radius.is_none()
            }) || mechs.iter().any(|m| m.switch.as_ref() == Some(name))
            {
                return Err(format!(
                    "{} requires a dedicated target switch {name} on layer {}",
                    t.id, t.layer
                ));
            }
        }
    }
    Ok(Some(spec))
}
