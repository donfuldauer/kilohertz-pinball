//! Optional rotating mechanisms (SPEC A.3b, CR-021 and CR-022).

use super::{Manifest, SchemaError, manifest_io};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Bundle-relative path.
pub const MOTORS_FILE: &str = "motors.toml";
/// Bound the number of extra moving bodies per collision pass.
pub const MAX_MOTORS: usize = 8;

/// Snapshot slots follow ordinary mechs, then discs, then indexed targets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotorManifest {
    /// Must be 1.
    pub schema_version: u32,
    /// Horizontal rotating plates.
    #[serde(default)]
    pub discs: Vec<Disc>,
    /// Four-faced stepping targets.
    #[serde(default)]
    pub indexed_targets: Vec<IndexedTarget>,
}

/// A driven disc lies flush with the board at its centre.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disc {
    /// Unique motor name.
    pub id: String,
    /// Drive coil.
    pub coil: String,
    /// Playing surface centre, mm.
    pub position: [f32; 3],
    /// Collision layer.
    #[serde(default)]
    pub layer: u8,
    /// Plate radius, mm.
    pub radius: f32,
    /// Signed revolutions per minute around +Z.
    pub rpm: f32,
    /// Time from rest to full speed, also used for run-down.
    pub spin_up_ms: u16,
}

/// Square bank rotating about +Z, with one live face per detent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedTarget {
    /// Unique motor name.
    pub id: String,
    /// Each rising edge at rest indexes once.
    pub coil: String,
    /// Centre of the base, mm.
    pub position: [f32; 3],
    /// Collision layer.
    #[serde(default)]
    pub layer: u8,
    /// Side length in plan, mm.
    pub width: f32,
    /// Height above the base, mm.
    pub height: f32,
    /// Active outward normal, counter-clockwise from +X, degrees.
    pub angle_deg: f32,
    /// Quarter-turn time, ms.
    pub step_ms: u16,
    /// Switch names in activation order, starting at local +X.
    pub switches: [String; 4],
}

impl Manifest for MotorManifest {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }

    fn validate(&self) -> Result<(), SchemaError> {
        if self.discs.len() + self.indexed_targets.len() > MAX_MOTORS {
            return Err(SchemaError::Invalid(format!(
                "more than {MAX_MOTORS} motors"
            )));
        }
        let valid_name = |s: &str| !s.trim().is_empty() && s.len() <= 128;
        let mut names = BTreeSet::new();
        let mut switches = BTreeSet::new();
        let mut common = |id: &str, coil: &str, layer: u8, position: [f32; 3]| {
            valid_name(id)
                && names.insert(id.to_owned())
                && valid_name(coil)
                && layer < 8
                && position.iter().all(|p| p.abs() <= 5000.)
        };
        for (i, d) in self.discs.iter().enumerate() {
            if !common(&d.id, &d.coil, d.layer, d.position)
                || !(10.0..=125.).contains(&d.radius)
                || !(1.0..=360.).contains(&d.rpm.abs())
                || !(10..=10000).contains(&d.spin_up_ms)
            {
                return Err(SchemaError::Invalid(format!(
                    "invalid discs[{i}] name, pose or drive"
                )));
            }
        }
        for (i, t) in self.indexed_targets.iter().enumerate() {
            if !common(&t.id, &t.coil, t.layer, t.position)
                || !(12.0..=150.).contains(&t.width)
                || !(10.0..=200.).contains(&t.height)
                || t.angle_deg.abs() > 360.
                || !(80..=5000).contains(&t.step_ms)
                || !t
                    .switches
                    .iter()
                    .all(|s| valid_name(s) && switches.insert(s))
            {
                return Err(SchemaError::Invalid(format!(
                    "invalid indexed_targets[{i}] name, pose, drive or switches"
                )));
            }
        }
        Ok(())
    }
}

manifest_io!(MotorManifest);

impl MotorManifest {
    /// Check a programmatically constructed mechanism assembly.
    pub fn check(&self) -> Result<(), SchemaError> {
        super::check(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
schema_version = 1
[[discs]]
id = "current"
coil = "disk_on"
position = [147.0,905.0,0.0]
radius = 45.0
rpm = -120.0
spin_up_ms = 350
[[indexed_targets]]
id = "tower"
coil = "advance"
position = [346.0,905.0,0.0]
width = 55.0
height = 45.0
angle_deg = -90.0
step_ms = 300
switches = ["one", "two", "three", "four"]
"#;

    #[test]
    fn optional_motors_round_trip() {
        let m = MotorManifest::from_toml_str(SAMPLE).unwrap();
        assert_eq!(
            m,
            MotorManifest::from_toml_str(&m.to_toml_string().unwrap()).unwrap()
        );
        assert_eq!(m.discs[0].layer, 0);
        assert!(
            MotorManifest::from_toml_str("schema_version=1")
                .unwrap()
                .discs
                .is_empty()
        );
    }

    #[test]
    fn rejects_invalid_motor_controls_geometry_and_duplicates() {
        for (a, b) in [
            ("-120.0", "nan"),
            ("-120.0", "0.0"),
            ("350", "0"),
            ("300", "79"),
            ("current", "tower"),
            ("one", "four"),
            ("55.0", "0.0"),
            ("radius", "radius2"),
            ("schema_version = 1", "schema_version = 2"),
        ] {
            assert!(
                MotorManifest::from_toml_str(&SAMPLE.replace(a, b)).is_err(),
                "{a}"
            );
        }
        let mut m = MotorManifest::from_toml_str(SAMPLE).unwrap();
        m.discs[0].layer = 8;
        assert!(m.validate().is_err());
        m.discs[0].layer = 0;
        for i in 0..MAX_MOTORS {
            m.discs.push(Disc {
                id: i.to_string(),
                ..m.discs[0].clone()
            });
        }
        assert!(m.validate().is_err());
    }
}
