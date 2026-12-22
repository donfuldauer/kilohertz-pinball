//! The backbox half of the `pin_tablegen` command line.
//!
//! * `pin_tablegen <layout.toml> --table <table.toml> --out <dir>
//!   --backbox <backbox_layout.toml>` adds the backbox to the playfield
//!   bundle: [`generate_backbox`] on the merged manifest, the VUK eject
//!   ([`aim_backbox_vuk`]) and one merged `table.toml`
//!   ([`backbox_table_toml`]), written together with `playfield.glb`,
//!   `backbox.glb` and `backbox_colliders.glb` by
//!   [`write_bundle_with_backbox`].
//! * `pin_tablegen build <src_dir> --out <out_dir>` ([`run_build_cli`],
//!   [`build_from`]) builds a whole table bundle from a source folder
//!   holding `layout.toml`, `table.toml` and `backbox_layout.toml`: the
//!   above, the copied sources ([`COPIED`] and `display/*.toml`) and the
//!   `pin_assetgen` placeholder kit. `tables/feature_lab/build.sh` runs it.
//!
//! The float math here ([`vuk_eject`]) uses `libm` only; the crate's
//! `clippy.toml` bans std transcendentals and std `min`/`max`.

use super::{
    BACKBOX_COLLIDERS_FILE, BACKBOX_LAYOUT_FILE, BACKBOX_PREFIX, BACKBOX_SCENE_FILE, BackboxFrame,
    GeneratedBackbox, generate_backbox, parse_backbox_layout,
};
use crate::layout::{
    CliError, GENERATED_HEADER, GENERATED_PREFIX, GeneratedTable, LOCK_FILE, PLAYFIELD_FILE,
    TABLE_FILE, generate_from_dir, parse_layout,
};
use pin_assetgen::{TableMeta, generate_kit_for_layout};
use pin_assets::validate::MAX_MANIFEST_BYTES;
use pin_core::schema::table::TableManifest;
use std::path::{Path, PathBuf};

/// Usage text of `pin_tablegen build`.
pub const BUILD_USAGE: &str =
    "usage: pin_tablegen build <src_dir> --out <out_dir> [--print-density high]";

/// Largest source file read, bytes (the same limit as the layout command
/// line's inputs, the loader's manifest limit).
pub const MAX_SOURCE_BYTES: u64 = 4 << 20;

/// Speed (m/s) across the backbox (+x, towards the bat) the VUK gives the
/// ball.
pub const VUK_LATERAL_M_S: f32 = 0.35;
/// Speed (m/s) up the backbox plane the VUK gives the ball: from the
/// generated exit just above the entry hole it rises about 225 mm, clear
/// over the entry channel's right wall, and comes down on the bat.
pub const VUK_RISE_M_S: f32 = 2.1;

/// Source files [`build_from`] copies unchanged into the bundle besides the
/// display scenes (`pin_sim` reads `wall_height` from `layout.toml` and the
/// glass underside from `glass.toml`).
pub const COPIED: [&str; 4] = ["rules.lua", "backglass.toml", "layout.toml", "glass.toml"];

/// Reads at most `limit` bytes from `path`; errors start with `label`.
///
/// One bounded read from one handle: the metadata size can be stale or
/// meaningless (a growing file, a pipe, a device), so the limit is enforced
/// on the bytes actually read.
pub(crate) fn read_capped(path: &Path, label: &str, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let fail = |e: std::io::Error| format!("{label}: {e}");
    let file = std::fs::File::open(path).map_err(fail)?;
    let size = file.metadata().map_err(fail)?.len();
    if size > limit {
        return Err(format!("{label}: file is {size} bytes (max {limit})"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(fail)?;
    if bytes.len() as u64 > limit {
        return Err(format!("{label}: file is larger than {limit} bytes"));
    }
    Ok(bytes)
}

/// Reads `src/name` as UTF-8 text, bounded; errors start with `name`.
fn read_source(src: &Path, name: &str) -> Result<String, String> {
    let bytes = read_capped(&src.join(name), name, MAX_SOURCE_BYTES)?;
    String::from_utf8(bytes).map_err(|e| format!("{name}: not valid UTF-8 text: {e}"))
}

/// `#rrggbb` to bytes.
///
/// # Errors
/// When `c` is not `#rrggbb` (the `#` optional).
pub fn parse_hex(c: &str) -> Result<[u8; 3], String> {
    let h = c.trim_start_matches('#');
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("palette colour {c:?} is not #rrggbb"));
    }
    let b = |i: usize| {
        u8::from_str_radix(&h[i..i + 2], 16).map_err(|e| format!("palette colour {c:?}: {e}"))
    };
    Ok([b(0)?, b(2)?, b(4)?])
}

/// The VUK's `(eject_speed_m_s, angle_deg, kick_speed_m_s)` for a backbox
/// of `frame`: the velocity `z * eject + (cos a, sin a, 0) * kick` is
/// [`VUK_RISE_M_S`] along the backbox's up axis plus [`VUK_LATERAL_M_S`]
/// along `x`, so it lies in the backbox plane.
#[must_use]
pub fn vuk_eject(frame: &BackboxFrame) -> (f32, f32, f32) {
    let up = frame.up();
    let vel = [
        VUK_LATERAL_M_S + VUK_RISE_M_S * up.x,
        VUK_RISE_M_S * up.y,
        VUK_RISE_M_S * up.z,
    ];
    let angle = libm::atan2f(vel[1], vel[0]).to_degrees();
    let kick = libm::hypot(f64::from(vel[0]), f64::from(vel[1])) as f32;
    (vel[2], angle, kick)
}

/// Sets the eject of the generated backbox VUK (`tablegen:backbox.vuk`) of
/// `table`; its generated exit (`exit_layer` = the backbox layer,
/// `exit_offset` just above the middle of the entry hole, against the back
/// panel) and the generated transitions are kept.
///
/// The generator leaves the eject unset, and the physics defaults (1.2 m/s
/// along table `z`, 0.3 m/s along `x`) would not lift the ball over the
/// entry channel's wall: it would fall back through the entry hole. The
/// eject velocity is [`VUK_RISE_M_S`] up the backbox plane plus
/// [`VUK_LATERAL_M_S`] across it ([`vuk_eject`]). (note 2026-11-19) and "#136
/// KP-055 — VUK aim is CLI logic".
///
/// # Errors
/// When `table` has no generated VUK.
pub fn aim_backbox_vuk(table: &mut TableManifest, frame: &BackboxFrame) -> Result<(), String> {
    let id = format!("{BACKBOX_PREFIX}vuk");
    let vuk = table
        .mechs
        .iter_mut()
        .find(|m| m.id == id)
        .ok_or_else(|| format!("no generated mech {id}"))?;
    let (eject, angle_deg, kick) = vuk_eject(frame);
    vuk.eject_speed_m_s = Some(eject);
    vuk.angle_deg = Some(angle_deg);
    vuk.kick_speed_m_s = Some(kick);
    Ok(())
}

/// The merged `table.toml` text of a playfield-and-backbox bundle: the
/// generated header, the backbox comment lines and `table`.
///
/// The comment text is kept exactly as the retired Feature Lab build wrote
/// it, so the bundle stays byte-identical.
///
/// # Errors
/// When `table` cannot be serialised (`table.toml: ...`).
pub fn backbox_table_toml(table: &TableManifest) -> Result<String, String> {
    let body = table
        .to_toml_string()
        .map_err(|e| format!("{TABLE_FILE}: {e}"))?;
    Ok(format!(
        "{GENERATED_HEADER}# Backbox from {BACKBOX_LAYOUT_FILE} (build_feature_lab example).\n\
         # Entries whose id starts with \"{GENERATED_PREFIX}\" are replaced on every run.\n\n{body}"
    ))
}

/// Layout generation refreshes all tablegen transitions. Append the
/// backbox transitions once, after the playfield has consumed its entrance
/// mech. Match the historical layout-then-backbox manifest order.
pub(crate) fn merged_table_toml(
    playfield: &GeneratedTable,
    backbox: &GeneratedBackbox,
) -> Result<String, String> {
    let mut table = playfield.table.clone();
    table
        .layer_transitions
        .extend(backbox.layer_transitions.iter().cloned());
    aim_backbox_vuk(&mut table, &backbox.frame)?;
    let text = backbox_table_toml(&table)?;
    // The layout stage checked its own table.toml. The backbox entries come
    // on top of that.
    if text.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "{TABLE_FILE}: the generated table.toml with the backbox would be {} bytes, more \
             than the {MAX_MANIFEST_BYTES} the loader reads; use a smaller base table.toml or \
             fewer layout elements",
            text.len()
        ));
    }
    TableManifest::from_toml_str(&text).map_err(|e| format!("table.toml: {e}"))?;
    Ok(text)
}

/// Writes `playfield.glb`, `backbox.glb`, `backbox_colliders.glb` and
/// `table.toml` (`table_toml`, written once) into `dir` (created if
/// needed).
///
/// Like [`crate::write_bundle`]: every file is staged under a temporary
/// name before any output is replaced, an existing output is moved aside
/// and restored if a later replacement fails, and the whole write holds an
/// exclusive lock on [`LOCK_FILE`] inside `dir`.
///
/// # Errors
/// Any I/O error; the previous outputs are then left in place.
pub fn write_bundle_with_backbox(
    playfield: &GeneratedTable,
    backbox: &GeneratedBackbox,
    table_toml: &str,
    dir: &Path,
) -> std::io::Result<()> {
    // The file guard releases the lock on return.
    let _lock = lock_bundle(dir)?;
    let files = generated_files(playfield, backbox, table_toml);
    write_staged(&files, playfield.tuning.as_deref(), dir)
}

/// Creates `dir` if needed and takes the exclusive lock on its [`LOCK_FILE`],
/// held until the returned file is dropped.
fn lock_bundle(dir: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))?;
    lock.lock()?;
    Ok(lock)
}

/// The generated files of a playfield-and-backbox bundle.
fn generated_files<'a>(
    playfield: &'a GeneratedTable,
    backbox: &'a GeneratedBackbox,
    table_toml: &'a str,
) -> [(&'static str, &'a [u8]); 4] {
    [
        (PLAYFIELD_FILE, playfield.glb.as_slice()),
        (BACKBOX_SCENE_FILE, backbox.scene_glb.as_slice()),
        (BACKBOX_COLLIDERS_FILE, backbox.colliders_glb.as_slice()),
        (TABLE_FILE, table_toml.as_bytes()),
    ]
}

/// The caller holds the directory lock. Commit settings together with
/// geometry so a failed update never leaves stale contact bindings. Names
/// may hold `/`; missing parent folders are created before any output is
/// replaced. Errors name the file.
pub(crate) fn write_staged(
    files: &[(&str, &[u8])],
    tuning: Option<&[u8]>,
    dir: &Path,
) -> std::io::Result<()> {
    use std::io::Write;
    let mut entries = files.to_vec();
    if let Some(bytes) = tuning {
        entries.push(("tuning.toml", bytes));
    } else if dir.join("tuning.toml").try_exists()? {
        return Err(std::io::Error::other(
            "output contains tuning.toml absent from source, use a clean output directory",
        ));
    }
    let files = entries.as_slice();
    // Beside the output, so that every replacement is a plain rename.
    let beside = |name: &str, suffix: &str| match name.rsplit_once('/') {
        Some((parent, file)) => dir.join(parent).join(format!(".{file}.{suffix}")),
        None => dir.join(format!(".{name}.{suffix}")),
    };
    let tmp = |name: &str| beside(name, "tablegen-tmp");
    let bak = |name: &str| beside(name, "tablegen-bak");
    let named =
        |name: &str, e: std::io::Error| std::io::Error::new(e.kind(), format!("{name}: {e}"));
    let cleanup = |n| {
        for (name, _) in &files[..n] {
            let _ = std::fs::remove_file(tmp(name));
        }
    };
    for (i, (name, bytes)) in files.iter().enumerate() {
        let staged = tmp(name);
        let mut f = staged
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::File::create_new(&staged))
            .map_err(|e| {
                cleanup(i);
                named(name, e)
            })?;
        if let Err(e) = f.write_all(bytes) {
            drop(f);
            cleanup(i + 1);
            return Err(named(name, e));
        }
    }
    let mut committed: Vec<(&str, bool)> = Vec::new();
    let mut result = Ok(());
    for (name, _) in files {
        let dest = dir.join(name);
        let had_old = std::fs::symlink_metadata(&dest).is_ok_and(|m| !m.is_dir());
        if had_old && let Err(e) = std::fs::rename(&dest, bak(name)) {
            result = Err(named(name, e));
            break;
        }
        if let Err(e) = std::fs::rename(tmp(name), &dest) {
            if had_old {
                let _ = std::fs::rename(bak(name), &dest);
            }
            result = Err(named(name, e));
            break;
        }
        committed.push((name, had_old));
    }
    for &(name, had_old) in committed.iter().rev() {
        if result.is_ok() {
            if had_old {
                let _ = std::fs::remove_file(bak(name));
            }
        } else if had_old {
            let _ = std::fs::rename(bak(name), dir.join(name));
        } else {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
    cleanup(files.len());
    result
}

/// The display scene files of `src/display` (`display/<name>.toml`),
/// sorted. Only plain names of regular files read from the directory are
/// taken (no symlinks, no subdirectories, nothing outside `src`).
fn scene_files(src: &Path) -> Result<Vec<String>, String> {
    let dir = src.join("display");
    let mut files = Vec::new();
    for e in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        let is_file = e.file_type().map_err(|e| e.to_string())?.is_file();
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        if is_file && is_plain_name(name) && name.ends_with(".toml") {
            files.push(format!("display/{name}"));
        }
    }
    files.sort();
    Ok(files)
}

/// Whether `name` is one path component (no separator, not `.`/`..`).
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
}

/// Reads the source file `src/name` to copy. Only regular files are taken (a
/// symlink could point out of `src`).
fn read_copied(src: &Path, name: &str) -> Result<Vec<u8>, String> {
    let from = src.join(name);
    let regular = std::fs::symlink_metadata(&from)
        .map_err(|e| format!("copy {name}: {e}"))?
        .is_file();
    if !regular {
        return Err(format!("copy {name}: not a regular file"));
    }
    std::fs::read(&from).map_err(|e| format!("copy {name}: {e}"))
}

/// Refuses an output folder holding a `cabinet.toml` or display scene that
/// is not among the `copied` sources: the new bundle would keep using it.
fn reject_stale(copied: &[String], out_dir: &Path) -> Result<(), String> {
    let mut present = Vec::new();
    let cabinet = out_dir.join("cabinet.toml");
    if cabinet
        .try_exists()
        .map_err(|e| format!("cabinet.toml: {e}"))?
    {
        present.push("cabinet.toml".to_owned());
    }
    if out_dir
        .join("display")
        .try_exists()
        .map_err(|e| format!("display: {e}"))?
    {
        present.extend(scene_files(out_dir)?);
    }
    match present.iter().find(|f| !copied.contains(f)) {
        Some(f) => Err(format!(
            "output contains {f} absent from source, use a clean output directory"
        )),
        None => Ok(()),
    }
}

/// Folder inside the output the asset kit is rendered into before the
/// bundle is replaced; removed again by the same build.
const KIT_STAGE: &str = ".tablegen-kit";

/// Every file below `dir` as (`/`-separated name relative to `dir`, bytes).
fn read_tree(dir: &Path, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| std::io::Error::other("file name is not UTF-8"))?;
        let name = format!("{prefix}{name}");
        if e.file_type()?.is_dir() {
            read_tree(&e.path(), &format!("{name}/"), files)?;
        } else {
            files.push((name, std::fs::read(e.path())?));
        }
    }
    Ok(())
}

/// Builds the bundle from the sources in `src` (`layout.toml`,
/// `table.toml`, `backbox_layout.toml`, [`COPIED`], `display/*.toml`) into
/// `out_dir` (created if needed). Returns the generator's non-fatal
/// warnings, sorted.
///
/// The placeholder kit's title is the base table's `meta.name`, its
/// palette the table's `meta.palette`, its seed 0. The playfield glb maps
/// the playfield art ([`crate::layout::generate_with_art`]) and the kit draws
/// that art from the layout (`pin_assetgen::generate_kit_for_layout`).
///
/// Every file is generated or read, then staged, before the first output is
/// replaced, and a failed replacement restores the previous files. Only a
/// process killed during the final renames can leave a mix.
///
/// # Errors
/// A message naming the step and the file or element that failed; the
/// previous bundle is then left in place. A `cabinet.toml`, `tuning.toml` or
/// display scene in `out_dir` that `src` no longer has is an error. Also
/// when `out_dir` is `src` itself (compared canonically, so a symlink alias
/// or an unnormalised path is caught), checked before anything is written.
pub fn build_from(src: &Path, out_dir: &Path) -> Result<Vec<String>, String> {
    build_with_density(src, out_dir, false)
}

/// Build a table with high-density illustrated playfield art and stock
/// apron cards. All other processing, including validation, follows [`build_from`].
///
/// # Errors
/// See [`build_from`].
pub fn build_from_hd(src: &Path, out_dir: &Path) -> Result<Vec<String>, String> {
    build_with_density(src, out_dir, true)
}

fn build_with_density(src: &Path, out_dir: &Path, high: bool) -> Result<Vec<String>, String> {
    let src_canon = src
        .canonicalize()
        .map_err(|e| format!("{}: {e}", src.display()))?;
    // Creating a missing output directory cannot touch `src`; an existing
    // one (`src` included) is left as it is.
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let out_canon = out_dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", out_dir.display()))?;
    if out_canon == src_canon {
        return Err(format!(
            "output directory {} is the source directory {}: the build would overwrite \
             its own inputs (table.toml); choose another output directory",
            out_dir.display(),
            src.display()
        ));
    }
    let layout =
        parse_layout(&read_source(src, "layout.toml")?).map_err(|e| format!("layout.toml: {e}"))?;
    let base = TableManifest::from_toml_str(&read_source(src, TABLE_FILE)?)
        .map_err(|e| format!("table.toml: {e}"))?;
    // Resolve the entrance before building the playfield. The VUK on
    // layer zero shares its exact mech definition with the simulator.
    let bb = parse_backbox_layout(&read_source(src, BACKBOX_LAYOUT_FILE)?)
        .map_err(|e| format!("{BACKBOX_LAYOUT_FILE}: {e}"))?;
    let backbox = generate_backbox(&bb.backbox, &base).map_err(|e| format!("backbox: {e}"))?;
    let playfield = generate_from_dir(&layout, &backbox.table, src, true)
        .map_err(|e| format!("pin_tablegen: {e}"))?;
    let mut warnings: Vec<String> = playfield.warnings.iter().map(|w| w.to_string()).collect();
    let text = merged_table_toml(&playfield, &backbox)?;
    let palette = base
        .meta
        .palette
        .iter()
        .map(|c| parse_hex(c))
        .collect::<Result<Vec<_>, _>>()?;
    let mut copied: Vec<String> = COPIED.iter().map(|s| (*s).to_owned()).collect();
    // Older bundles without a cabinet use the engine default. Keep the
    // regular-file check below for an explicitly supplied preset.
    if src
        .join("cabinet.toml")
        .try_exists()
        .map_err(|e| format!("cabinet.toml: {e}"))?
    {
        copied.push("cabinet.toml".to_owned());
    }
    copied.extend(scene_files(src)?);

    let mut extra = Vec::with_capacity(copied.len());
    for f in &copied {
        extra.push((f.clone(), read_copied(src, f)?));
    }

    let meta = TableMeta {
        title: base.meta.name.clone(),
        palette,
        seed: 0,
    };
    let write = if high {
        pin_assetgen::generate_kit_for_layout_hd
    } else {
        generate_kit_for_layout
    };
    // Held until the bundle is replaced; it also guards the kit folder.
    let _lock = lock_bundle(out_dir).map_err(|e| format!("write bundle: {e}"))?;
    reject_stale(&copied, out_dir)?;
    let stage = out_dir.join(KIT_STAGE);
    // Left by a killed build.
    if stage
        .try_exists()
        .map_err(|e| format!("{KIT_STAGE}: {e}"))?
    {
        std::fs::remove_dir_all(&stage).map_err(|e| format!("{KIT_STAGE}: {e}"))?;
    }
    let kit = write(&meta, &layout, &base, &stage)
        .and_then(|_| read_tree(&stage, "", &mut extra))
        .map_err(|e| format!("pin_assetgen: {e}"));
    let removed = std::fs::remove_dir_all(&stage).map_err(|e| format!("{KIT_STAGE}: {e}"));
    kit?;
    removed?;
    let mut files = generated_files(&playfield, &backbox, &text).to_vec();
    files.extend(extra.iter().map(|(n, b)| (n.as_str(), b.as_slice())));
    write_staged(&files, playfield.tuning.as_deref(), out_dir)
        .map_err(|e| format!("write bundle: {e}"))?;
    warnings.sort();
    Ok(warnings)
}

fn usage(m: &str) -> CliError {
    CliError::Usage(format!("{m}\n{BUILD_USAGE}"))
}

/// Runs `pin_tablegen build` with `args` (after `build`): `<src_dir> --out
/// <out_dir>` (or `--out=<out_dir>`). On success, returns a one-line
/// summary followed by one `warning: ...` line per generator warning.
///
/// # Errors
/// [`CliError::Usage`] for bad arguments (exit code 2), [`CliError::Failed`]
/// with [`build_from`]'s message otherwise (exit code 1).
pub fn run_build_cli(args: &[String]) -> Result<String, CliError> {
    let mut high = None;
    let mut src: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (key, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k, Some(v.to_owned())),
            _ => (a.as_str(), None),
        };
        match key {
            "--print-density" => {
                let flag = inline.as_deref().or_else(|| it.next().map(String::as_str));
                let setting = match flag {
                    Some("standard") => false,
                    Some("high") => true,
                    _ => return Err(usage("expected --print-density high or standard")),
                };
                if high.replace(setting).is_some() {
                    return Err(usage("--print-density given twice"));
                }
            }
            "--out" => {
                let value = match inline {
                    Some(v) => v,
                    None => it
                        .next()
                        .cloned()
                        .ok_or_else(|| usage("--out needs a value"))?,
                };
                if out.replace(PathBuf::from(value)).is_some() {
                    return Err(usage("--out given twice"));
                }
            }
            "-h" | "--help" => return Err(usage("help requested")),
            k if k.starts_with('-') && k.len() > 1 => {
                return Err(usage(&format!("unknown option {k:?}")));
            }
            _ => {
                if src.replace(PathBuf::from(a)).is_some() {
                    return Err(usage(&format!("unexpected argument {a:?}")));
                }
            }
        }
    }
    let src = src.ok_or_else(|| usage("missing <src_dir>"))?;
    let out = out.ok_or_else(|| usage("missing --out <out_dir>"))?;
    let warnings =
        build_with_density(&src, &out, high.unwrap_or_default()).map_err(CliError::Failed)?;
    let mut summary = format!("built bundle {} from {}", out.display(), src.display());
    for w in &warnings {
        summary.push_str("\nwarning: ");
        summary.push_str(w);
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn build_argument_errors_are_usage() {
        for bad in [
            &[][..],
            &["src"],
            &["--out", "o"],
            &["src", "--out"],
            &["src", "--out", "o", "--out", "p"],
            &["src", "other", "--out", "o"],
            &["src", "--bogus", "--out", "o"],
            &["src", "--print-density=ultra", "--out", "o"],
            &[
                "src",
                "--print-density=high",
                "--print-density=standard",
                "--out",
                "o",
            ],
            &["-h"],
            &["--help"],
        ] {
            let e = run_build_cli(&s(bad)).unwrap_err();
            assert_eq!(e.exit_code(), 2, "{bad:?}");
            assert!(e.to_string().contains(BUILD_USAGE), "{bad:?}: {e}");
        }
    }

    #[test]
    fn plain_names_only() {
        assert!(is_plain_name("scene.toml"));
        for bad in ["", ".", "..", "a/b.toml", "a\\b.toml"] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn failed_tuning_update_preserves_previous_geometry_and_settings() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("tuning-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = b"schema_version = 1";
        let new = b"schema_version = 1\n[tilt_bob]\ngap = 0.01";
        write_staged(&[("table.toml", b"old")], Some(old), &dir).unwrap();
        let files = [("table.toml", b"new".as_slice())];
        let tmp = dir.join(".tuning.toml.tablegen-tmp");
        fs::write(&tmp, b"occupied").unwrap();
        assert!(write_staged(&files, Some(new), &dir).is_err());
        assert_eq!(fs::read(&tmp).unwrap(), b"occupied");
        fs::remove_file(&tmp).unwrap();
        assert!(write_staged(&files, None, &dir).is_err());
        let bak = dir.join(".tuning.toml.tablegen-bak");
        fs::create_dir(&bak).unwrap();
        assert!(write_staged(&files, Some(new), &dir).is_err());
        assert_eq!(fs::read(dir.join("table.toml")).unwrap(), b"old");
        assert_eq!(fs::read(dir.join("tuning.toml")).unwrap(), old);
        fs::remove_dir(bak).unwrap();
        write_staged(&files, Some(new), &dir).unwrap();
        assert_eq!(fs::read(dir.join("tuning.toml")).unwrap(), new);
        assert_eq!(fs::read(dir.join("table.toml")).unwrap(), b"new");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn capped_reads() {
        let dir = std::env::temp_dir().join(format!("pin_tablegen_capped_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let over = dir.join("over");
        std::fs::write(&over, vec![b'#'; MAX_SOURCE_BYTES as usize + 1]).unwrap();
        let e = read_capped(&over, "over", MAX_SOURCE_BYTES).unwrap_err();
        assert!(e.starts_with("over: ") && e.contains("max"), "{e}");
        std::fs::write(dir.join("bad.toml"), [0xff, 0xfe]).unwrap();
        let e = read_source(&dir, "bad.toml").unwrap_err();
        assert!(e.contains("not valid UTF-8"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            let e = read_capped(Path::new("/dev/zero"), "zero", MAX_SOURCE_BYTES).unwrap_err();
            assert!(e.contains("larger than"), "{e}");
        }
    }
}
