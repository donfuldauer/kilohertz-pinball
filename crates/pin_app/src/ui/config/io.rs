//! Loading and saving `config.toml`: the size cap, the atomic durable
//! write, symlink write-through and the shortest round-trip `f32` text.

use super::*;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Conventional file name of the settings file.
pub const CONFIG_FILE: &str = "config.toml";

/// Largest `config.toml` [`AppConfig::load`] reads; a larger file is treated
/// as corrupt (defaults + warning).
pub const MAX_CONFIG_BYTES: u64 = 1 << 20;

/// Most symbolic links [`AppConfig::save`] follows from the given path to the
/// file it writes (the usual OS limit); more, or a loop, is an error.
pub const MAX_SYMLINK_HOPS: u32 = 40;

impl AppConfig {
    /// Loads `path`. Never fails; see the module docs for the fallback rules.
    ///
    /// When the file exists but some of its content could not be used (it
    /// is corrupt or too large, or a value was dropped or reset), the
    /// original is first copied to `<name>.bak` next to it (overwriting an
    /// older backup), so the next [`save`](Self::save) cannot lose it. A
    /// failed copy is ignored (the load result is unchanged).
    pub fn load(path: &Path) -> ConfigLoad {
        let l = Self::load_inner(path);
        let lost = l.warnings.iter().any(|w| {
            matches!(
                w,
                ConfigWarning::Corrupt(_)
                    | ConfigWarning::TooLarge(_)
                    | ConfigWarning::InvalidValue { .. }
            )
        });
        // Back up once: an existing `.bak` (the oldest known-bad original)
        // is kept, and an oversized file is never copied (its warning says
        // so), so the backup is bounded by `MAX_CONFIG_BYTES`.
        let too_large = l
            .warnings
            .iter()
            .any(|w| matches!(w, ConfigWarning::TooLarge(_)));
        if lost
            && !too_large
            && let Some(bak) = Self::recovery_path(path)
            && !bak.exists()
        {
            let _ = std::fs::copy(path, bak);
        }
        l
    }

    fn load_inner(path: &Path) -> ConfigLoad {
        let defaults = |w: ConfigWarning| ConfigLoad {
            config: AppConfig::default(),
            warnings: vec![w],
        };
        let file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return ConfigLoad {
                    config: AppConfig::default(),
                    warnings: Vec::new(),
                };
            }
            Err(e) => return defaults(ConfigWarning::Unreadable(e.to_string())),
        };
        let mut bytes = Vec::new();
        // Read one byte past the cap so an oversized file is detected without
        // reading all of it.
        use std::io::Read;
        if let Err(e) = file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes) {
            return defaults(ConfigWarning::Unreadable(e.to_string()));
        }
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            let size = std::fs::metadata(path)
                .map(|m| m.len())
                .unwrap_or(bytes.len() as u64);
            return defaults(ConfigWarning::TooLarge(size));
        }
        AppConfig::from_toml_bytes(&bytes)
    }

    /// Parses `config.toml` bytes (the same rules as [`load`](Self::load)
    /// after the file was read). Never panics.
    pub fn from_toml_bytes(bytes: &[u8]) -> ConfigLoad {
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return ConfigLoad {
                config: AppConfig::default(),
                warnings: vec![ConfigWarning::TooLarge(bytes.len() as u64)],
            };
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => AppConfig::from_toml_str(text),
            Err(e) => ConfigLoad {
                config: AppConfig::default(),
                warnings: vec![ConfigWarning::Corrupt(format!("not valid UTF-8: {e}"))],
            },
        }
    }

    /// Parses `config.toml` text. Never panics.
    pub fn from_toml_str(text: &str) -> ConfigLoad {
        let mut warnings = Vec::new();
        let raw = match toml::from_str::<toml::Table>(text) {
            Ok(raw) => raw,
            Err(e) => {
                return ConfigLoad {
                    config: AppConfig::default(),
                    warnings: vec![ConfigWarning::Corrupt(truncate_message(e.to_string()))],
                };
            }
        };
        // Values the ruling says fall back individually even when they do not
        // parse (`audio.decoded_budget_mib`), instead of making the whole
        // file corrupt.
        let mut typed = raw.clone();
        lenient_audio(&mut typed, &mut warnings);
        // Per-table camera overrides are checked entry by entry (a bad one
        // is dropped alone), outside the typed pass.
        let overrides = take_camera_overrides(&mut typed, &mut warnings);
        // Any other known value of the wrong type (or an unknown enum
        // variant) is dropped alone: that setting takes its default, the
        // rest of the file is kept (4.4 review N1).
        let typed = drop_bad_values(typed, &mut warnings);
        let chose_camera = typed.contains_key("camera_preset");
        let mut config = match toml::Value::Table(typed).try_into::<AppConfig>() {
            Ok(mut c) => {
                if !chose_camera && c.display_mode == DisplayMode::Multi {
                    c.camera_preset = CameraPreset::Cabinet;
                }
                c.camera_overrides = overrides;
                c.sanitize(&mut warnings);
                c
            }
            Err(e) => {
                // Not expected after `drop_bad_values`; kept as a safety net.
                return ConfigLoad {
                    config: AppConfig::default(),
                    warnings: vec![ConfigWarning::Corrupt(truncate_message(e.to_string()))],
                };
            }
        };
        // Unknown keys: every top-level extra, plus the nested tables'
        // unknown keys (serde ignores those; report them, and keep them by
        // re-reading the raw table).
        collect_unknown(&raw, &mut config, &mut warnings);
        config.adopt_m3_extras();
        ConfigLoad { config, warnings }
    }

    /// The TOML text [`save`](Self::save) writes.
    ///
    /// Preserved unknown keys ([`extra`](Self::extra)) are merged in where
    /// they do not clash with a known setting, exactly as they were read
    /// (datetimes stay datetimes). Every `f32` setting is written as its
    /// shortest round-trip decimal. A `tables_dir` / `last_table` that is not
    /// valid UTF-8 is left out. No error is expected; the `Result` is the
    /// TOML serialiser's.
    pub fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        let mut known = self.clone();
        let extra = std::mem::take(&mut known.extra);
        let mut doc = toml::Table::try_from(&known)?;
        for path in F32_KEYS
            .iter()
            .chain(M3_F32_KEYS.iter().flat_map(|k| k.iter()))
        {
            shorten_f32(&mut doc, path);
        }
        merge_missing(&mut doc, &extra);
        for (name, table) in known.m3_extras() {
            if !table.is_empty() {
                let wrapped = wrap(&[name], toml::Value::Table(std::mem::take(table)));
                merge_missing(&mut doc, &wrapped);
            }
        }
        toml::to_string(&doc)
    }

    /// The recovery copy [`load`](Self::load) makes of a configuration file
    /// at `path` whose content could not all be used: `<name>.bak` next to
    /// it. `None` when `path` has no file name.
    pub fn recovery_path(path: &Path) -> Option<PathBuf> {
        let mut bak = path.file_name()?.to_os_string();
        bak.push(".bak");
        Some(path.with_file_name(bak))
    }

    /// The temporary file [`save`](Self::save) writes a configuration file
    /// at `path` through before renaming it over `path`: `.<name>.tmp` next
    /// to it. `None` when `path` has no file name.
    pub fn save_scratch_path(path: &Path) -> Option<PathBuf> {
        let mut tmp = std::ffi::OsString::from(".");
        tmp.push(path.file_name()?);
        tmp.push(".tmp");
        Some(path.with_file_name(tmp))
    }

    /// Writes the settings to `path` atomically and durably: a temporary
    /// file (`.<name>.tmp`) next to the file finally written, `sync_all`, a
    /// rename over that file, then (Unix) a sync of its directory.
    ///
    /// * `path` may be a symlink (chained, relative or absolute, or
    ///   dangling): the link's final target is written and the link stays
    ///   a link. More than [`MAX_SYMLINK_HOPS`] links (or a loop) is an
    ///   error and nothing is written.
    /// * Unix: the temporary file is created with mode `0600` and given the
    ///   existing target's permissions before the rename, so the file mode
    ///   is kept (a new file is `0600`) and never widened, even transiently.
    /// * On error before the rename the previous file is untouched; the
    ///   temporary file is removed in every case. A failure to sync the
    ///   directory after the rename is reported (the new settings are in
    ///   place but may not survive a power cut), except where the platform
    ///   or file system refuses directory syncs (ignored).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = self
            .to_toml_string()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        let target = resolve_symlinks(path)?;
        // The scratch file sits next to the file finally written (the
        // resolved target); `save_scratch_path` is its one computation.
        let tmp = Self::save_scratch_path(&target).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "config path has no file name",
            )
        })?;
        let write = || -> std::io::Result<()> {
            let mut f = create_temp(&tmp)?;
            f.write_all(text.as_bytes())?;
            keep_mode(&f, &target)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &target)
        };
        let result = write();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result?;
        sync_parent_dir(&target)
    }
}

/// The `f32` `x` as the TOML float whose shortest decimal form reads back as
/// exactly `x`: the shortest round-trip decimal of `x` as an `f32` (Rust's
/// `Display`), parsed as `f64`. If that `f64` would not narrow back to the
/// same bits (never observed; kept as a guard), `x` widened exactly is used.
pub(super) fn f32_value(x: f32) -> f64 {
    if !x.is_finite() {
        return f64::from(x);
    }
    match x.to_string().parse::<f64>() {
        Ok(d) if (d as f32).to_bits() == x.to_bits() => d,
        _ => f64::from(x),
    }
}

/// Rewrites the float at the dotted `path` of `doc` (an `f32` setting
/// widened to `f64` by the serialiser) as its shortest round-trip decimal.
pub(super) fn shorten_f32(doc: &mut toml::Table, path: &[&str]) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut t = doc;
    for key in parents {
        match t.get_mut(*key) {
            Some(toml::Value::Table(next)) => t = next,
            _ => return,
        }
    }
    if let Some(toml::Value::Float(v)) = t.get_mut(*last) {
        *v = f32_value(*v as f32);
    }
}

/// The file `path` names after following symbolic links (at most
/// [`MAX_SYMLINK_HOPS`]): `path` itself when it is not a link, else the final
/// target (which may not exist yet: a dangling link). Relative link targets
/// are resolved against the link's directory.
pub(super) fn resolve_symlinks(path: &Path) -> std::io::Result<PathBuf> {
    let mut p = path.to_path_buf();
    let mut hops = 0;
    loop {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => {
                if hops == MAX_SYMLINK_HOPS {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!(
                            "{}: more than {MAX_SYMLINK_HOPS} symbolic links (a loop?)",
                            path.display()
                        ),
                    ));
                }
                hops += 1;
                let link = std::fs::read_link(&p)?;
                p = match p.parent() {
                    Some(dir) if !link.is_absolute() => dir.join(link),
                    _ => link,
                };
            }
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(p),
            Err(e) => return Err(e),
        }
    }
}

/// Creates the temporary file of a save. Unix: a left-over temporary file is
/// removed first and the new one is created exclusively with mode `0600`, so
/// its content is never readable by others, whatever the umask.
#[cfg(unix)]
pub(super) fn create_temp(tmp: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(tmp);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)
}

/// Creates the temporary file of a save.
#[cfg(not(unix))]
pub(super) fn create_temp(tmp: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create(tmp)
}

/// Gives the temporary file `f` the permission bits of the existing regular
/// file `target` (Unix; nothing when `target` does not exist yet).
#[cfg(unix)]
pub(super) fn keep_mode(f: &std::fs::File, target: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(target) {
        Ok(m) if m.is_file() => f.set_permissions(std::fs::Permissions::from_mode(
            m.permissions().mode() & 0o7777,
        )),
        _ => Ok(()),
    }
}

/// Keeps the file mode (Unix only; nothing to do elsewhere).
#[cfg(not(unix))]
pub(super) fn keep_mode(_f: &std::fs::File, _target: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Syncs the directory holding `target` so a rename into it is durable
/// (Unix). A directory that cannot be opened for reading (permission) or a
/// file system that refuses directory syncs (`EINVAL`, unsupported) is
/// ignored; other errors are returned.
#[cfg(unix)]
pub(super) fn sync_parent_dir(target: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind;
    let dir = match target.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let d = match std::fs::File::open(dir) {
        Ok(d) => d,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => return Ok(()),
        Err(e) => return Err(e),
    };
    match d.sync_all() {
        Err(e) if matches!(e.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported) => Ok(()),
        r => r,
    }
}

/// Directory sync is a Unix step; elsewhere the rename is the last step.
#[cfg(not(unix))]
pub(super) fn sync_parent_dir(_target: &Path) -> std::io::Result<()> {
    Ok(())
}
