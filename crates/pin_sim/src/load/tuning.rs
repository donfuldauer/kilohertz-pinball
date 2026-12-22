//! Optional bundle-local adjustments. Resolve once, before the first tick.

use super::{SimError, TiltBobParams, Vfs, build_err};
use serde::Deserialize;

const FILE: &str = "tuning.toml";

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tuning {
    schema_version: u32,
    #[serde(default)]
    pub(super) tilt_bob: BobSettings,
    #[serde(default)]
    surfaces: Vec<Surface>,
    #[serde(default)]
    material_pairs: Vec<pin_core::MaterialPair>,
    #[serde(default)]
    splines: Vec<Spline>,
    #[serde(default)]
    flippers: Vec<Flipper>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Flipper {
    id: String,
    hit_switch: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spline {
    id: String,
    material: Option<super::Material>,
    restitution: Option<f32>,
    hit_switch: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Surface {
    mech: String,
    material: Option<super::Material>,
    restitution: Option<f32>,
}

impl Tuning {
    /// Replace unordered pairs once before constructing either contact solver.
    pub(super) fn apply_pairs(
        &self,
        defaults: &mut pin_core::PhysicsDefaults,
    ) -> Result<(), SimError> {
        for (i, pair) in self.material_pairs.iter().enumerate() {
            let [a, b] = pair.materials;
            let fail = |msg| build_err(format!("{FILE}: material_pairs[{i}]: {msg}"));
            if !a.is_ball() && !b.is_ball() {
                return Err(fail("at least one material must be a ball material"));
            }
            if !(0.0..=1.0).contains(&pair.restitution) || !(0.0..=2.0).contains(&pair.friction) {
                return Err(fail("expected restitution in 0..=1 and friction in 0..=2"));
            }
            if self.material_pairs[..i].iter().any(|p| p.matches(a, b)) {
                return Err(fail("duplicate material pair"));
            }
            if let Some(p) = defaults.material_pairs.iter_mut().find(|p| p.matches(a, b)) {
                *p = *pair;
            } else {
                defaults.material_pairs.push(*pair);
            }
        }
        Ok(())
    }

    pub(super) fn uses_switch(&self, name: &str) -> bool {
        self.splines
            .iter()
            .any(|s| s.hit_switch.as_deref() == Some(name))
            || self.flippers.iter().any(|f| f.hit_switch == name)
    }

    pub(super) fn apply_flippers(
        &self,
        table: &super::LoadedTable,
        flippers: &mut super::FlipperSet,
        targets: &std::collections::BTreeMap<&str, (super::SwitchId, u8)>,
    ) -> Result<(), SimError> {
        for f in &self.flippers {
            let fail = |msg: &str| build_err(format!("{FILE}: flipper {:?}: {msg}", f.id));
            let config = table
                .manifest
                .flippers
                .iter()
                .zip(&table.flippers)
                .find_map(|(def, cfg)| (def.id == f.id).then_some(cfg))
                .ok_or_else(|| fail("unknown flipper"))?;
            let &(switch, _) = targets
                .get(f.hit_switch.as_str())
                .filter(|(_, mask)| *mask == super::layers::layer_bit(config.collision_layer))
                .ok_or_else(|| {
                    fail("hit_switch requires a dedicated target switch on the same layer")
                })?;
            if !flippers.bind_hit_switch(config.id, switch) {
                return Err(fail("duplicate or invalid flipper binding"));
            }
        }
        Ok(())
    }

    pub(super) fn apply_splines(
        &self,
        table: &super::LoadedTable,
        solver: &mut super::BallSolver,
        targets: &std::collections::BTreeMap<&str, (super::SwitchId, u8)>,
    ) -> Result<(), SimError> {
        use super::{ImpactTarget, SplineKind, layers};
        if self.splines.is_empty() {
            return Ok(());
        }
        // Geometry stores the two kinds in separate arrays in manifest order.
        let mut guides = 0;
        let mut wires = 0;
        let mut by_name = std::collections::BTreeMap::new();
        for s in &table.splines {
            let target = match s.kind {
                SplineKind::Guide => {
                    guides += 1;
                    ImpactTarget::Guide(guides - 1)
                }
                SplineKind::Wireform => {
                    wires += 1;
                    ImpactTarget::Wireform(wires - 1)
                }
            };
            by_name.insert(s.name.as_str(), (target, layers::layer_bit(s.layer)));
        }
        for s in &self.splines {
            let fail = |msg: &str| build_err(format!("{FILE}: spline {:?}: {msg}", s.id));
            let (target, mask) = by_name
                .remove(s.id.as_str())
                .ok_or_else(|| fail("unknown or duplicate spline"))?;
            if s.material.is_none() && s.restitution.is_none() && s.hit_switch.is_none() {
                return Err(fail("specify material, restitution or hit_switch"));
            }
            let switch = s
                .hit_switch
                .as_deref()
                .map(|name| {
                    targets
                        .get(name)
                        .filter(|(_, layer)| *layer == mask)
                        .map(|(id, _)| *id)
                        .ok_or_else(|| {
                            fail("hit_switch requires a dedicated target switch on the same layer")
                        })
                })
                .transpose()?;
            if !solver.set_surface_response(target, switch, s.restitution) {
                return Err(fail("restitution must be in 0..=1"));
            }
            if let Some(material) = s.material {
                match target {
                    ImpactTarget::Guide(i) => solver.set_guide_material(i, material),
                    ImpactTarget::Wireform(i) => solver.set_wireform_material(i, material),
                    _ => unreachable!(),
                }
            }
        }
        Ok(())
    }

    pub(super) fn apply_surfaces(
        &self,
        table: &super::LoadedTable,
        mechs: &mut super::MechSet,
    ) -> Result<(), SimError> {
        let mut seen = vec![false; mechs.len()];
        for (i, surface) in self.surfaces.iter().enumerate() {
            let fail =
                |msg: &str| build_err(format!("{FILE}: surfaces[{i}] {:?}: {msg}", surface.mech));
            let index = table
                .mechs
                .iter()
                .position(|m| m.name == surface.mech)
                .ok_or_else(|| fail("unknown mech"))?;
            if std::mem::replace(&mut seen[index], true) {
                return Err(fail("duplicate surface"));
            }
            if surface.material.is_none() && surface.restitution.is_none() {
                return Err(fail("specify material or restitution"));
            }
            mechs
                .set_contact_surface(index, surface.material, surface.restitution)
                .map_err(|e| fail(&e.to_string()))?;
        }
        Ok(())
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BobSettings {
    length: Option<f32>,
    gap: Option<f32>,
    damping: Option<f32>,
    restitution: Option<f32>,
}

impl BobSettings {
    pub(super) fn apply(&self, base: TiltBobParams) -> Result<TiltBobParams, SimError> {
        let params = TiltBobParams {
            length: self.length.unwrap_or(base.length),
            gap: self.gap.unwrap_or(base.gap),
            damping: self.damping.unwrap_or(base.damping),
            restitution: self.restitution.unwrap_or(base.restitution),
            gravity: base.gravity,
        };
        // SI. Keep the pendulum cabinet-sized, and the minimum clearance
        // well above f32 projection noise even with the longest rod.
        for (key, value, min, max) in [
            ("length", params.length, 0.03, 0.5),
            ("gap", params.gap, 0.0001, 0.05),
            ("damping", params.damping, 0.0, 20.0),
            ("restitution", params.restitution, 0.0, 1.0),
        ] {
            if !(min..=max).contains(&value) {
                return Err(build_err(format!(
                    "{FILE}: tilt_bob.{key} must be in {min}..={max}"
                )));
            }
        }
        if params.gap >= params.length {
            return Err(build_err(format!(
                "{FILE}: tilt_bob.gap must be less than length"
            )));
        }
        Ok(params)
    }
}

fn parse(bytes: &[u8]) -> Result<Tuning, SimError> {
    if bytes.len() > 64 * 1024 {
        return Err(build_err(format!("{FILE}: exceeds 64 KiB")));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| build_err(format!("{FILE}: {e}")))?;
    let tuning: Tuning = toml::from_str(text).map_err(|e| build_err(format!("{FILE}: {e}")))?;
    if tuning.schema_version != 1 {
        return Err(build_err(format!("{FILE}: expected schema_version = 1")));
    }
    Ok(tuning)
}

pub(super) fn load(vfs: &Vfs) -> Result<Tuning, SimError> {
    if !vfs.exists(FILE) {
        return Ok(Tuning::default());
    }
    parse(&vfs.read_prefix(FILE, 64 * 1024 + 1)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn reject_unknown_keys_versions_and_oversize_files() {
        for bad in [
            "",
            "schema_version = 2",
            "schema_version = 1\n[tilt_bob]\ngpa = 0.001",
        ] {
            assert!(parse(bad.as_bytes()).is_err());
        }
        let oversized = format!("schema_version = 1\n{}", " ".repeat(65_536));
        assert!(parse(oversized.as_bytes()).is_err());
    }

    proptest! {
        #[test]
        fn bounded_untrusted_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let _ = parse(&bytes);
            let _ = parse(String::from_utf8_lossy(&bytes).as_bytes());
        }
    }
}
