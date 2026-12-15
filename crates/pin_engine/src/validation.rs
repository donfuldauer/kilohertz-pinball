use crate::BundleSnapshot;
#[cfg(feature = "native-backends")]
use crate::{SimConfig, Simulation};
use pin_assets::{GltfScene, LoadedTable, load_gltf, load_table};
use pin_tablegen::clearance::{
    ClearanceError, load_backbox_colliders, validate_clearance_with_backbox,
};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

/// A bundle that passed [`validate_snapshot`].
pub struct ValidatedTable {
    /// The validated manifests (SI).
    pub table: LoadedTable,
    /// Optional stock action button appearance and resolved lamp.
    pub action: Option<crate::ActionCap>,
    /// The playfield glTF.
    pub scene: GltfScene,
    /// Non-fatal findings: manifest warnings (`file: path: message`), then
    /// clearance warnings (feature, name, profile and the finding).
    pub warnings: Vec<String>,
    /// Build the simulation from these validated bytes. Reopening a path can
    /// pick up files that changed after validation.
    pub snapshot: BundleSnapshot,
}

fn clearance_line(e: &ClearanceError) -> String {
    format!(
        "{} {} ({} ball): {}",
        e.feature.label(),
        e.name,
        e.profile,
        e.to_validation_error()
    )
}

/// Copies `bundle` (folder, `.zip` or `.pinbundle`) into an immutable
/// in-memory [`BundleSnapshot`] (each file read once) and validates that
/// copy with [`validate_snapshot`].
///
/// # Errors
/// A message naming the bundle and every problem: manifest errors as
/// `file: path: message`, clearance errors as `<feature> <name> (<profile>
/// ball): <file>: <path>: <message>`.
#[cfg(not(target_arch = "wasm32"))]
pub fn validate_table(bundle: &Path) -> Result<ValidatedTable, String> {
    let name = bundle.display().to_string();
    let snapshot = BundleSnapshot::capture(bundle).map_err(|e| format!("table {name}: {e}"))?;
    validate_snapshot(&name, snapshot)
}

/// Validates `snapshot` (named `name` in messages): its manifests
/// (`pin_assets::load_table`), the playfield glTF and the 2.8 clearance
/// validator (`pin_tablegen::clearance`) for every declared ball profile.
/// Everything is read from the snapshot.
///
/// # Errors
/// Manifest, mesh or clearance errors with the supplied bundle name.
pub fn validate_snapshot(name: &str, snapshot: BundleSnapshot) -> Result<ValidatedTable, String> {
    let vfs = snapshot.vfs();
    let table = load_table(vfs).map_err(|e| format!("table {name}: {e}"))?;
    let action = crate::action::load(vfs, &table.ids).map_err(|e| format!("table {name}: {e}"))?;
    let scene = load_gltf(vfs, &table.manifest.meta.playfield_mesh)
        .map_err(|e| format!("table {name}: {e}"))?;
    // A generated backbox's colliders (layer 4) carry the VUK exit surface.
    let backbox = load_backbox_colliders(vfs).map_err(|e| format!("table {name}: {e}"))?;
    let report = validate_clearance_with_backbox(&table, &scene, backbox.as_ref());
    if !report.is_ok() {
        let lines: Vec<String> = report.errors.iter().map(clearance_line).collect();
        return Err(format!(
            "table {name}: clearance check failed:\n  {}",
            lines.join("\n  ")
        ));
    }
    let mut warnings: Vec<String> = table.warnings.iter().map(ToString::to_string).collect();
    warnings.extend(report.warnings.iter().map(clearance_line));
    Ok(ValidatedTable {
        table,
        action,
        scene,
        warnings,
        snapshot,
    })
}

/// Builds the [`Simulation`] from the snapshot `checked` was validated on
/// ([`Simulation::load_snapshot`]); the bundle path is not touched again.
///
/// # Errors
/// The [`pin_sim::SimError`] text.
#[cfg(feature = "native-backends")]
pub fn load_checked(checked: &ValidatedTable, cfg: SimConfig) -> Result<Simulation, String> {
    Simulation::load_snapshot(&checked.snapshot, cfg)
        .map_err(|e| format!("table {:?}: {e}", checked.table.manifest.meta.name.as_str()))
}
